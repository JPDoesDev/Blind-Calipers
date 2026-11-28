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

use eframe::egui;
use evdev::{Device, EventSummary, KeyCode};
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

#[derive(Default)]
struct State {
    reading: Option<String>,
    at: Option<Instant>,
    connected: bool,
    status: String,
    /// When true, every new numeric reading is appended to `history`.
    averaging: bool,
    history: Vec<(String, f64)>,
}

impl State {
    fn average(&self) -> Option<f64> {
        if self.history.is_empty() {
            return None;
        }
        Some(self.history.iter().map(|(_, v)| v).sum::<f64>() / self.history.len() as f64)
    }
    /// Decimal places to show the average with: the most any reading used.
    fn decimals(&self) -> usize {
        self.history
            .iter()
            .map(|(t, _)| t.split_once('.').map_or(0, |(_, f)| f.chars().take_while(|c| c.is_ascii_digit()).count()))
            .max()
            .unwrap_or(0)
    }
}

fn parse_args() -> Config {
    let mut cfg = Config { matcher: DEFAULT_MATCH.into(), grab: true, debug: false };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--device" => cfg.matcher = args.next().unwrap_or_else(|| DEFAULT_MATCH.into()),
            "--no-grab" => cfg.grab = false,
            "--debug" => cfg.debug = true,
            "-h" | "--help" => {
                println!("blind-calipers [--device <name-or-mac>] [--no-grab] [--debug]");
                std::process::exit(0);
            }
            other => eprintln!("ignoring unknown argument {other}"),
        }
    }
    cfg
}

fn find_device(matcher: &str) -> Option<Device> {
    let m = matcher.to_lowercase();
    evdev::enumerate()
        .map(|(_, d)| d)
        .find(|d| {
            let name = d.name().unwrap_or("").to_lowercase();
            let uniq = d.unique_name().unwrap_or("").to_lowercase();
            (name == m || uniq == m)
                && d.supported_keys().is_some_and(|k| k.contains(KeyCode::KEY_ENTER))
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

fn set_status(state: &Arc<Mutex<State>>, ctx: &egui::Context, connected: bool, msg: String) {
    let mut s = state.lock().unwrap();
    s.connected = connected;
    s.status = msg;
    drop(s);
    ctx.request_repaint();
}

fn commit(state: &Arc<Mutex<State>>, ctx: &egui::Context, buf: &mut String, debug: bool) {
    let v = buf.trim().to_string();
    buf.clear();
    if v.is_empty() {
        return;
    }
    if debug {
        eprintln!("reading: {v:?}");
    }
    let mut s = state.lock().unwrap();
    if s.averaging {
        let num: String = v
            .chars()
            .filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '+'))
            .collect();
        if let Ok(x) = num.replace(',', ".").parse::<f64>() {
            s.history.push((v.clone(), x));
        }
    }
    s.reading = Some(v);
    s.at = Some(Instant::now());
    drop(s);
    ctx.request_repaint();
}

fn reader_loop(cfg: Config, state: Arc<Mutex<State>>, ctx: egui::Context) {
    loop {
        let Some(mut dev) = find_device(&cfg.matcher) else {
            set_status(&state, &ctx, false, format!("Waiting for caliper \"{}\"…", cfg.matcher));
            thread::sleep(Duration::from_secs(1));
            continue;
        };
        if cfg.grab {
            if let Err(e) = dev.grab() {
                eprintln!("could not grab device: {e}");
            }
        }
        if cfg.debug {
            eprintln!("opened {:?} ({:?}) at {:?}", dev.name(), dev.unique_name(), dev.physical_path());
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
                        let EventSummary::Key(_, key, value) = ev.destructure() else { continue };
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
                    set_status(&state, &ctx, false, "Caliper disconnected — reconnecting…".into());
                    break 'dev;
                }
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
}

/// A named, saved average. The individual readings are kept so it can be
/// restored into the active averaging session and extended.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Saved {
    name: String,
    average: f64,
    decimals: usize,
    readings: Vec<(String, f64)>,
}

fn saved_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        });
    base.join("blind-calipers/saved.json")
}

fn load_saved() -> Vec<Saved> {
    std::fs::read(saved_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn store_saved(saved: &[Saved]) {
    let p = saved_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match serde_json::to_vec_pretty(saved) {
        Ok(b) => {
            // Write-then-rename so a crash can't leave a half-written file.
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, b).and_then(|_| std::fs::rename(&tmp, &p)).is_err() {
                eprintln!("failed to save {}", p.display());
            }
        }
        Err(e) => eprintln!("failed to serialize saved averages: {e}"),
    }
}

struct App {
    state: Arc<Mutex<State>>,
    saved: Vec<Saved>,
    /// Some(name being typed) while the Save popup is open.
    save_dialog: Option<String>,
    /// Name of the saved average last restored with Edit, used to pre-fill Save.
    editing: Option<String>,
}

const WHITE: egui::Color32 = egui::Color32::WHITE;
const BLACK: egui::Color32 = egui::Color32::BLACK;

/// High-contrast button: white outline on black, or inverted when `active`.
fn big_button(ui: &mut egui::Ui, text: &str, size: f32, active: bool, enabled: bool, width: f32) -> egui::Response {
    let (fg, bg) = if active { (BLACK, WHITE) } else { (WHITE, BLACK) };
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).size(size).color(fg).strong())
            .fill(bg)
            .stroke(egui::Stroke::new(3.0, WHITE))
            .min_size(egui::vec2(width, size * 1.8)),
    )
}

fn txt(s: impl Into<String>, size: f32) -> egui::RichText {
    egui::RichText::new(s).size(size).color(WHITE)
}

impl App {
    fn save_current(&mut self, name: String) {
        let (readings, average, decimals) = {
            let s = self.state.lock().unwrap();
            (s.history.clone(), s.average(), s.decimals())
        };
        let Some(average) = average else { return };
        let entry = Saved { name: name.clone(), average, decimals, readings };
        // Saving under an existing name replaces that entry (so Edit → Save updates it).
        if let Some(i) = self.saved.iter().position(|s| s.name == name) {
            self.saved[i] = entry;
        } else {
            self.saved.push(entry);
        }
        self.editing = Some(name);
        store_saved(&self.saved);
    }

    fn save_popup(&mut self, ctx: &egui::Context, label: f32) {
        let Some(mut name) = self.save_dialog.take() else { return };
        let mut done: Option<bool> = None; // Some(true)=save, Some(false)=cancel

        let resp = egui::Modal::new(egui::Id::unique("save_dialog"))
            .frame(egui::Frame::NONE.fill(BLACK).stroke(egui::Stroke::new(3.0, WHITE)).inner_margin(24.0))
            .backdrop_color(egui::Color32::from_black_alpha(200))
            .show(ctx, |ui| {
                ui.set_width(label * 18.0);
                ui.label(txt("Save average as:", label));
                ui.add_space(8.0);
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut name)
                        .font(egui::FontId::proportional(label))
                        .text_color(WHITE)
                        .background_color(BLACK)
                        .desired_width(f32::INFINITY),
                );
                if !edit.has_focus() && !edit.lost_focus() {
                    edit.request_focus();
                }
                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    done = Some(true);
                }
                ui.add_space(16.0);
                let bw = (ui.available_width() - 12.0) / 2.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if big_button(ui, "Save", label, false, !name.trim().is_empty(), bw).clicked() {
                        done = Some(true);
                    }
                    if big_button(ui, "Cancel", label, false, true, bw).clicked() {
                        done = Some(false);
                    }
                });
            });
        if resp.should_close() && done.is_none() {
            done = Some(false); // Escape / click outside
        }
        match done {
            Some(true) if !name.trim().is_empty() => self.save_current(name.trim().to_string()),
            Some(_) => {}
            None => self.save_dialog = Some(name),
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let (reading, age, connected, status, averaging, history, avg, decimals) = {
            let s = self.state.lock().unwrap();
            (
                s.reading.clone(),
                s.at.map(|t| t.elapsed().as_secs()),
                s.connected,
                s.status.clone(),
                s.averaging,
                s.history.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>(),
                s.average(),
                s.decimals(),
            )
        };
        let mut label_size = 20.0;

        let frame = egui::Frame::NONE.fill(BLACK).inner_margin(24.0);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let full = ui.available_rect_before_wrap();
            let gap = 24.0;
            let right_w = full.width() / 3.0;
            let left = egui::Rect::from_min_max(full.min, egui::pos2(full.max.x - right_w - gap, full.max.y));
            let right = egui::Rect::from_min_max(egui::pos2(full.max.x - right_w, full.min.y), full.max);
            // Right column: top two thirds = live averaging, bottom third = saved list.
            let split_y = right.min.y + right.height() * 2.0 / 3.0;
            let right_top = egui::Rect::from_min_max(right.min, egui::pos2(right.max.x, split_y - gap / 2.0));
            let right_bot = egui::Rect::from_min_max(egui::pos2(right.min.x, split_y + gap / 2.0), right.max);

            let stroke = egui::Stroke::new(2.0, WHITE);
            let x = full.max.x - right_w - gap / 2.0;
            ui.painter().line_segment([egui::pos2(x, full.min.y), egui::pos2(x, full.max.y)], stroke);
            ui.painter().line_segment([egui::pos2(right.min.x, split_y), egui::pos2(right.max.x, split_y)], stroke);

            // ---- Left: last reading, always ----
            ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
                let big = (left.height() * 0.35).min(left.width() / 4.0).max(24.0);
                let mid = (big * 0.35).max(16.0);
                let small = (big * 0.16).max(14.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.add_space((left.height() * 0.10).max(4.0));
                    let text = reading.unwrap_or_else(|| "--.--".into());
                    ui.label(txt(text, big).strong());
                    ui.add_space(mid * 0.4);
                    let age_text = match age {
                        Some(s) => format!("Reading Age: {s}"),
                        None => "Reading Age: --".to_string(),
                    };
                    ui.label(txt(age_text, mid));
                    ui.add_space(mid * 0.6);
                    let status = if connected { status } else { format!("⚠ {status}") };
                    ui.label(txt(status, small));
                });
            });

            let w = right.width();
            let label = (w / 14.0).clamp(16.0, 36.0);
            label_size = label;
            let avg_size = (w / 6.5).clamp(24.0, 96.0);

            // ---- Right top: average box, controls, history ----
            ui.scope_builder(egui::UiBuilder::new().max_rect(right_top), |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    egui::Frame::NONE
                        .stroke(egui::Stroke::new(3.0, WHITE))
                        .inner_margin(12.0)
                        .show(ui, |ui| {
                            ui.set_width(w - 30.0);
                            ui.label(txt("Current Average", label));
                            let text = avg.map_or("--".to_string(), |a| format!("{a:.decimals$}"));
                            ui.label(txt(text, avg_size).strong());
                            let n = history.len();
                            let state_txt = if averaging { "recording" } else { "stopped" };
                            let editing = self.editing.as_deref().map(|e| format!(" · {e}")).unwrap_or_default();
                            ui.label(txt(
                                format!("{n} reading{} · {state_txt}{editing}", if n == 1 { "" } else { "s" }),
                                label * 0.7,
                            ));
                        });

                    ui.add_space(12.0);
                    let bw = (w - 24.0) / 3.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        if big_button(ui, "Avg.", label, averaging, true, bw).clicked() {
                            let mut s = self.state.lock().unwrap();
                            s.averaging = !s.averaging;
                        }
                        if big_button(ui, "Clear", label, false, true, bw).clicked() {
                            self.state.lock().unwrap().history.clear();
                            self.editing = None;
                        }
                        if big_button(ui, "Save", label, false, !history.is_empty(), bw).clicked() {
                            self.save_dialog = Some(self.editing.clone().unwrap_or_default());
                        }
                    });

                    ui.add_space(12.0);
                    ui.label(txt("History", label));
                    egui::ScrollArea::vertical()
                        .id_salt("history")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (i, t) in history.iter().enumerate().rev() {
                                ui.label(txt(format!("{:>3}.  {t}", i + 1), label).monospace());
                            }
                        });
                });
            });

            // ---- Right bottom: saved averages ----
            ui.scope_builder(egui::UiBuilder::new().max_rect(right_bot), |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.label(txt("Saved Averages", label));
                    if self.saved.is_empty() {
                        ui.label(txt("None yet", label * 0.7));
                    }
                    let mut edit: Option<usize> = None;
                    let mut delete: Option<usize> = None;
                    egui::ScrollArea::vertical()
                        .id_salt("saved")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (i, s) in self.saved.iter().enumerate().rev() {
                                let d = s.decimals;
                                let row = ui.add(
                                    egui::Label::new(txt(
                                        format!("{}:  {:.d$}  ({})", s.name, s.average, s.readings.len()),
                                        label,
                                    ))
                                    .sense(egui::Sense::click()),
                                );
                                row.context_menu(|ui| {
                                    if ui.button(txt("Edit", label)).clicked() {
                                        edit = Some(i);
                                        ui.close();
                                    }
                                    if ui.button(txt("Delete", label)).clicked() {
                                        delete = Some(i);
                                        ui.close();
                                    }
                                });
                            }
                        });
                    if let Some(i) = edit {
                        let s = self.saved[i].clone();
                        let mut st = self.state.lock().unwrap();
                        st.history = s.readings;
                        st.averaging = true;
                        self.editing = Some(s.name);
                    }
                    if let Some(i) = delete {
                        let removed = self.saved.remove(i);
                        if self.editing.as_deref() == Some(removed.name.as_str()) {
                            self.editing = None;
                        }
                        store_saved(&self.saved);
                    }
                });
            });
        });

        self.save_popup(&ctx, label_size);

        // Wake up shortly after the next whole-second boundary of the age.
        let wait = {
            let s = self.state.lock().unwrap();
            match s.at {
                Some(t) => {
                    let ms = t.elapsed().as_millis() as u64 % 1000;
                    Duration::from_millis(1000 - ms + 5)
                }
                None => Duration::from_secs(1),
            }
        };
        ctx.request_repaint_after(wait);
    }
}

fn main() -> eframe::Result {
    let cfg = parse_args();
    let state = Arc::new(Mutex::new(State {
        status: "Starting…".into(),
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
            let st = state.clone();
            thread::spawn(move || reader_loop(cfg, st, ctx));
            Ok(Box::new(App { state, saved: load_saved(), save_dialog: None, editing: None }))
        }),
    )
}
