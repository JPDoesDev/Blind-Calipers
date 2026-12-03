//! Local control API between the GUI (which owns the caliper) and the MCP
//! server process. Unix socket, one JSON request line → one JSON response line
//! per connection.

use crate::state::{self, Shared, saved_json};
use eframe::egui;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

pub fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join("blind-calipers.sock")
}

/// True if another GUI instance is already serving the socket.
pub fn already_running() -> bool {
    UnixStream::connect(socket_path()).is_ok()
}

/// Start the control server on a background thread.
pub fn serve(shared: Shared, ctx: egui::Context) {
    let path = socket_path();
    let _ = std::fs::remove_file(&path); // stale socket from a crashed instance
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("control socket {}: {e}", path.display());
            return;
        }
    };
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let shared = shared.clone();
            let ctx = ctx.clone();
            thread::spawn(move || handle_conn(conn, shared, ctx));
        }
    });
}

fn handle_conn(conn: UnixStream, shared: Shared, ctx: egui::Context) {
    let mut line = String::new();
    if BufReader::new(&conn).read_line(&mut line).is_err() {
        return;
    }
    let resp = match serde_json::from_str::<Value>(&line) {
        Ok(req) => match handle(&req, &shared, &ctx) {
            Ok(v) => json!({ "ok": true, "result": v }),
            Err(e) => json!({ "ok": false, "error": e }),
        },
        Err(e) => json!({ "ok": false, "error": format!("bad request: {e}") }),
    };
    ctx.request_repaint();
    let mut conn = conn;
    let _ = writeln!(conn, "{resp}");
}

fn str_arg<'a>(req: &'a Value, key: &str) -> Option<&'a str> {
    req.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn handle(req: &Value, shared: &Shared, ctx: &egui::Context) -> Result<Value, String> {
    let cmd = req.get("cmd").and_then(Value::as_str).unwrap_or("");
    match cmd {
        "get_reading" => {
            let s = shared.lock().unwrap();
            Ok(json!({
                "reading": s.reading,
                "value": s.reading.as_deref().and_then(state::parse_value),
                "age_seconds": s.at.map(|t| t.elapsed().as_secs()),
                "taken_at": s.reading_wall,
                "connected": s.connected,
                "status": s.status,
                "averaging": s.averaging,
            }))
        }
        "request_measurement" => request_measurement(req, shared, ctx),
        "cancel_request" => {
            if let Some(r) = shared.lock().unwrap().request.as_mut() {
                r.cancelled = true;
            }
            Ok(json!({ "cancelled": true }))
        }
        "get_session" => Ok(shared.lock().unwrap().session_json()),
        "set_averaging" => {
            let on = req
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("missing 'enabled'")?;
            let mut s = shared.lock().unwrap();
            s.averaging = on;
            Ok(s.session_json())
        }
        "clear_session" => {
            let mut s = shared.lock().unwrap();
            s.history.clear();
            s.editing = None;
            Ok(s.session_json())
        }
        "save_session" => {
            let name = str_arg(req, "name").ok_or("missing 'name'")?;
            let mut s = shared.lock().unwrap();
            if !s.save_current(name) {
                return Err("the active session has no readings to save".into());
            }
            s.editing = Some(name.trim().to_string());
            s.set_notice(format!("Saved \"{}\"", name.trim()));
            let saved = s.saved.iter().find(|x| x.name == name.trim()).unwrap();
            Ok(saved_json(saved))
        }
        "restore_saved" => {
            let name = str_arg(req, "name").ok_or("missing 'name'")?;
            let mut s = shared.lock().unwrap();
            if !s.restore(name) {
                return Err(format!("no saved average named \"{name}\""));
            }
            Ok(s.session_json())
        }
        "list_saved" => {
            let s = shared.lock().unwrap();
            let full = req
                .get("include_readings")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let items: Vec<Value> = s
                .saved
                .iter()
                .map(|x| {
                    let mut v = saved_json(x);
                    if !full {
                        v.as_object_mut().unwrap().remove("readings");
                    }
                    v
                })
                .collect();
            Ok(json!({ "count": items.len(), "saved": items }))
        }
        "get_saved" => {
            let name = str_arg(req, "name").ok_or("missing 'name'")?;
            let s = shared.lock().unwrap();
            // Exact match first, then case-insensitive.
            let found = s
                .saved
                .iter()
                .find(|x| x.name == name)
                .or_else(|| s.saved.iter().find(|x| x.name.eq_ignore_ascii_case(name)));
            match found {
                Some(x) => Ok(saved_json(x)),
                None => Err(format!(
                    "no saved average named \"{name}\"; available: {:?}",
                    s.saved.iter().map(|x| &x.name).collect::<Vec<_>>()
                )),
            }
        }
        "export_saved" => {
            let path = str_arg(req, "path")
                .map(state::expand_path)
                .unwrap_or_else(state::default_export_path);
            let mut s = shared.lock().unwrap();
            let written = state::export_saved(&s.saved, &path)?;
            s.set_notice(format!("Exported to {}", written.display()));
            Ok(json!({ "path": written, "count": s.saved.len() }))
        }
        "" => Err("missing 'cmd'".into()),
        other => Err(format!("unknown command '{other}'")),
    }
}

/// Show a prompt in the GUI and block until the user takes `count` readings,
/// cancels, or the timeout expires.
fn request_measurement(req: &Value, shared: &Shared, ctx: &egui::Context) -> Result<Value, String> {
    let prompt = str_arg(req, "prompt")
        .unwrap_or("Take a measurement")
        .to_string();
    let count = req
        .get("count")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .clamp(1, 100) as usize;
    let timeout = req
        .get("timeout_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(300)
        .clamp(5, 3600);
    let save_as = str_arg(req, "save_as").map(str::to_string);

    let id = {
        let mut s = shared.lock().unwrap();
        if let Some(r) = &s.request
            && !r.cancelled
        {
            return Err(format!(
                "another measurement request is already active: \"{}\"",
                r.prompt
            ));
        }
        s.next_request_id += 1;
        let id = s.next_request_id;
        s.request = Some(state::AiRequest {
            id,
            prompt: prompt.clone(),
            count,
            collected: vec![],
            cancelled: false,
        });
        id
    };
    ctx.request_repaint();

    let deadline = Instant::now() + Duration::from_secs(timeout);
    let (readings, outcome) = loop {
        thread::sleep(Duration::from_millis(50));
        let mut s = shared.lock().unwrap();
        let Some(r) = s.request.as_ref().filter(|r| r.id == id) else {
            break (vec![], "cancelled");
        };
        let outcome = if r.collected.len() >= r.count {
            Some("complete")
        } else if r.cancelled {
            Some("cancelled")
        } else if Instant::now() >= deadline {
            Some("timeout")
        } else {
            None
        };
        if let Some(o) = outcome {
            let r = s.request.take().unwrap();
            break (r.collected, o);
        }
    };
    ctx.request_repaint();

    let mut out = state::stats_json(&readings);
    out["prompt"] = json!(prompt);
    out["requested_count"] = json!(count);
    out["outcome"] = json!(outcome);
    if outcome == "complete"
        && let Some(name) = save_as
    {
        let mut s = shared.lock().unwrap();
        s.save_readings(&name, readings);
        s.set_notice(format!("Saved \"{name}\""));
        out["saved_as"] = json!(name);
    }
    Ok(out)
}

// ---------------------------------------------------------------- client side

/// Send one request to the GUI, launching it first if it isn't running.
pub fn call(req: &Value) -> Result<Value, String> {
    let conn = match UnixStream::connect(socket_path()) {
        Ok(c) => c,
        Err(_) => {
            launch_gui()?;
            let start = Instant::now();
            loop {
                if let Ok(c) = UnixStream::connect(socket_path()) {
                    break c;
                }
                if start.elapsed() > Duration::from_secs(10) {
                    return Err("Calipers app did not start (control socket never appeared)".into());
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
    };
    let mut w = &conn;
    writeln!(w, "{req}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(&conn)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let resp: Value =
        serde_json::from_str(&line).map_err(|e| format!("bad response from app: {e}"))?;
    if resp["ok"].as_bool() == Some(true) {
        Ok(resp["result"].clone())
    } else {
        Err(resp["error"]
            .as_str()
            .unwrap_or("unknown error")
            .to_string())
    }
}

fn launch_gui() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0) // detach from the MCP client's process group
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not launch Calipers app: {e}"))
}
