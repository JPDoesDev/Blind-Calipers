//! Blind Calipers: big white-on-black display of the last reading sent by a
//! Bluetooth caliper that presents itself as a HID keyboard.
//!
//! The caliper "types" a reading (e.g. `12.34` + Enter). We read its input
//! device directly via evdev (user must be in the `input` group), grab it so
//! the keystrokes don't leak into other windows, and show the value plus a
//! whole-second age counter.
//!
//! Options:
//!   --device <name-or-mac>   match on device name or Bluetooth MAC (default: "Bluetooth Keyboard")
//!   --no-grab                let keystrokes also reach the focused window
//!   --debug                  print every key event to stderr
//!
//! `blind-calipers mcp` runs an MCP server on stdio instead of the GUI. It
//! talks to the running GUI over a Unix socket (launching it if needed).

mod ipc;
mod mcp;
mod state;
mod ui;

use eframe::egui;
use evdev::{Device, EventSummary, KeyCode};
use state::Shared;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_MATCH: &str = "Bluetooth Keyboard";
/// If the caliper sends no terminator, commit the buffer after this idle gap.
const IDLE_COMMIT: Duration = Duration::from_millis(400);

#[derive(Clone)]
struct Config {
    matcher: String,
    grab: bool,
    debug: bool,
}

fn parse_args() -> Config {
    let mut cfg = Config {
        matcher: DEFAULT_MATCH.into(),
        grab: true,
        debug: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--device" => cfg.matcher = args.next().unwrap_or_else(|| DEFAULT_MATCH.into()),
            "--no-grab" => cfg.grab = false,
            "--debug" => cfg.debug = true,
            "-h" | "--help" => {
                println!(
                    "blind-calipers [--device <name-or-mac>] [--no-grab] [--debug]\nblind-calipers mcp     run the MCP server on stdio"
                );
                std::process::exit(0);
            }
            other => eprintln!("ignoring unknown argument {other}"),
        }
    }
    cfg
}

fn find_device(matcher: &str) -> Option<Device> {
    let m = matcher.to_lowercase();
    evdev::enumerate().map(|(_, d)| d).find(|d| {
        let name = d.name().unwrap_or("").to_lowercase();
        let uniq = d.unique_name().unwrap_or("").to_lowercase();
        (name == m || uniq == m)
            && d.supported_keys()
                .is_some_and(|k| k.contains(KeyCode::KEY_ENTER))
    })
}

fn key_char(key: KeyCode, shift: bool) -> Option<char> {
    use KeyCode as K;
    let c = match key {
        K::KEY_0 | K::KEY_KP0 => '0',
        K::KEY_1 | K::KEY_KP1 => '1',
        K::KEY_2 | K::KEY_KP2 => '2',
        K::KEY_3 | K::KEY_KP3 => '3',
        K::KEY_4 | K::KEY_KP4 => '4',
        K::KEY_5 | K::KEY_KP5 => '5',
        K::KEY_6 | K::KEY_KP6 => '6',
        K::KEY_7 | K::KEY_KP7 => '7',
        K::KEY_8 | K::KEY_KP8 => '8',
        K::KEY_9 | K::KEY_KP9 => '9',
        K::KEY_DOT | K::KEY_KPDOT => '.',
        K::KEY_COMMA | K::KEY_KPCOMMA => ',',
        K::KEY_MINUS | K::KEY_KPMINUS => '-',
        K::KEY_KPPLUS => '+',
        K::KEY_EQUAL if shift => '+',
        K::KEY_SLASH | K::KEY_KPSLASH => '/',
        K::KEY_SPACE => ' ',
        _ => {
            let letters = "abcdefghijklmnopqrstuvwxyz";
            #[rustfmt::skip]
            let codes = [
                K::KEY_A, K::KEY_B, K::KEY_C, K::KEY_D, K::KEY_E, K::KEY_F, K::KEY_G,
                K::KEY_H, K::KEY_I, K::KEY_J, K::KEY_K, K::KEY_L, K::KEY_M, K::KEY_N,
                K::KEY_O, K::KEY_P, K::KEY_Q, K::KEY_R, K::KEY_S, K::KEY_T, K::KEY_U,
                K::KEY_V, K::KEY_W, K::KEY_X, K::KEY_Y, K::KEY_Z,
            ];
            let i = codes.iter().position(|c| *c == key)?;
            let ch = letters.as_bytes()[i] as char;
            return Some(if shift { ch.to_ascii_uppercase() } else { ch });
        }
    };
    Some(c)
}

fn set_status(state: &Shared, ctx: &egui::Context, connected: bool, msg: String) {
    let mut s = state.lock().unwrap();
    s.connected = connected;
    s.status = msg;
    drop(s);
    ctx.request_repaint();
}

fn commit(state: &Shared, ctx: &egui::Context, buf: &mut String, debug: bool) {
    let v = buf.trim().to_string();
    buf.clear();
    if v.is_empty() {
        return;
    }
    if debug {
        eprintln!("reading: {v:?}");
    }
    let mut s = state.lock().unwrap();
    s.commit_reading(v);
    drop(s);
    ctx.request_repaint();
}

fn reader_loop(cfg: Config, state: Shared, ctx: egui::Context) {
    loop {
        let Some(mut dev) = find_device(&cfg.matcher) else {
            set_status(
                &state,
                &ctx,
                false,
                format!("Waiting for caliper \"{}\"…", cfg.matcher),
            );
            thread::sleep(Duration::from_secs(1));
            continue;
        };
        if cfg.grab
            && let Err(e) = dev.grab()
        {
            eprintln!("could not grab device: {e}");
        }
        if cfg.debug {
            eprintln!(
                "opened {:?} ({:?}) at {:?}",
                dev.name(),
                dev.unique_name(),
                dev.physical_path()
            );
        }
        set_status(&state, &ctx, true, "Caliper connected".into());

        // Non-blocking so we can commit on idle when no terminator is sent.
        if let Err(e) = dev.set_nonblocking(true) {
            eprintln!("set_nonblocking failed: {e}");
        }
        let mut buf = String::new();
        let mut shift = false;
        let mut last_key = Instant::now();

        'dev: loop {
            match dev.fetch_events() {
                Ok(events) => {
                    for ev in events {
                        let EventSummary::Key(_, key, value) = ev.destructure() else {
                            continue;
                        };
                        if cfg.debug {
                            eprintln!("key {key:?} value {value}");
                        }
                        if matches!(key, KeyCode::KEY_LEFTSHIFT | KeyCode::KEY_RIGHTSHIFT) {
                            shift = value != 0;
                            continue;
                        }
                        if value != 1 {
                            continue; // only key-down
                        }
                        last_key = Instant::now();
                        match key {
                            KeyCode::KEY_ENTER | KeyCode::KEY_KPENTER | KeyCode::KEY_TAB => {
                                commit(&state, &ctx, &mut buf, cfg.debug)
                            }
                            KeyCode::KEY_BACKSPACE => {
                                buf.pop();
                            }
                            k => {
                                if let Some(c) = key_char(k, shift) {
                                    buf.push(c);
                                }
                            }
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if !buf.is_empty() && last_key.elapsed() >= IDLE_COMMIT {
                        commit(&state, &ctx, &mut buf, cfg.debug);
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    eprintln!("device lost: {e}");
                    set_status(
                        &state,
                        &ctx,
                        false,
                        "Caliper disconnected — reconnecting…".into(),
                    );
                    break 'dev;
                }
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
}

fn main() -> eframe::Result {
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        mcp::run();
        return Ok(());
    }
    let cfg = parse_args();

    // Only one GUI may own the caliper and the control socket.
    if ipc::already_running() {
        eprintln!("Calipers is already running");
        return Ok(());
    }

    let state: Shared = Arc::new(Mutex::new(state::State {
        status: "Starting…".into(),
        saved: state::load_saved(),
        ..Default::default()
    }));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Calipers")
            .with_app_id("blind-calipers")
            .with_inner_size([1200.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Calipers",
        options,
        Box::new(move |cc| {
            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = egui::Color32::BLACK;
            visuals.window_fill = egui::Color32::BLACK;
            visuals.override_text_color = Some(egui::Color32::WHITE);
            cc.egui_ctx.set_visuals(visuals);

            let ctx = cc.egui_ctx.clone();
            ipc::serve(state.clone(), ctx.clone());
            let st = state.clone();
            thread::spawn(move || reader_loop(cfg, st, ctx));
            Ok(Box::new(ui::App::new(state)))
        }),
    )
}
