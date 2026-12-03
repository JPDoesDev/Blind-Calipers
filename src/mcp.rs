//! Minimal MCP server over stdio (`blind-calipers mcp`). Each tool call is
//! forwarded to the running GUI via the control socket (see `ipc`).

use crate::ipc;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::thread;

const INSTRUCTIONS: &str = "\
Blind Calipers connects you to the user's Bluetooth digital calipers through a \
large-text desktop display (the user may have low vision). Use it to get real, \
physical measurements, e.g. when reverse-engineering a part alongside a 3D scan \
or CAD model.\n\
- To get a new measurement, call request_measurement with a short, specific \
prompt saying exactly what to measure (feature, direction, where on the part). \
The prompt appears in large text in the Calipers window and the call blocks until \
the user presses the caliper's send button. Ask for count 3-5 on critical \
dimensions; the result includes average, stdev, min and max.\n\
- When the user refers to a measurement by name (\"use the bore diameter\"), look \
it up with list_saved / get_saved.\n\
- Readings carry no units. The caliper is usually in inches but confirm with the \
user before relying on it, and say which units you assumed.";

fn tools() -> Value {
    json!([
        {
            "name": "get_reading",
            "description": "Get the most recent caliper reading (text and numeric value), how many seconds old it is, and whether the caliper is connected. Does not wait for a new reading.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "request_measurement",
            "description": "Ask the user to take a measurement. Shows the prompt in large text in the Calipers window and waits until the user sends `count` readings from the caliper (or skips, or the timeout expires). Returns every reading plus average, stdev, min, max and spread, and `outcome` (complete | cancelled | timeout). Optionally saves the result as a named average.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "What to measure, short and specific, e.g. 'Outer diameter of the shaft at the bearing seat'." },
                    "count": { "type": "integer", "minimum": 1, "maximum": 100, "default": 1, "description": "Number of readings to collect and average." },
                    "timeout_seconds": { "type": "integer", "minimum": 5, "maximum": 3600, "default": 300 },
                    "save_as": { "type": "string", "description": "If given, save the completed readings as a named average in the app (replaces an existing entry with the same name)." }
                },
                "required": ["prompt"]
            }
        },
        {
            "name": "get_session",
            "description": "Get the user's active averaging session in the app: whether averaging (Avg.) is on, every reading in the history, and the live average/stdev/min/max.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "set_averaging",
            "description": "Turn the app's averaging mode (the Avg. button) on or off. While on, every caliper reading is added to the session history.",
            "inputSchema": {
                "type": "object",
                "properties": { "enabled": { "type": "boolean" } },
                "required": ["enabled"]
            }
        },
        {
            "name": "clear_session",
            "description": "Clear the active averaging session's history (the Clear button). Does not affect saved averages.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "save_session",
            "description": "Save the active averaging session as a named average (the Save button). Replaces an existing entry with the same name.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string" } },
                "required": ["name"]
            }
        },
        {
            "name": "restore_saved",
            "description": "Load a saved average back into the active session and turn averaging on, so further readings extend it (same as right-click → Edit).",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string" } },
                "required": ["name"]
            }
        },
        {
            "name": "list_saved",
            "description": "List the user's saved averages with name, average, count, stdev, min, max and when saved.",
            "inputSchema": {
                "type": "object",
                "properties": { "include_readings": { "type": "boolean", "default": false, "description": "Also return every individual reading." } }
            }
        },
        {
            "name": "get_saved",
            "description": "Get one saved average by name (case-insensitive fallback), including all of its individual readings and statistics.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string" } },
                "required": ["name"]
            }
        },
        {
            "name": "export_saved",
            "description": "Export all saved averages and their readings to a JSON file. Returns the path written.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string", "description": "Destination file (~ allowed). Defaults to ~/Documents/calipers-export-<timestamp>.json." } }
            }
        }
    ])
}

type Out = Arc<Mutex<std::io::Stdout>>;

fn send(out: &Out, msg: Value) {
    let mut o = out.lock().unwrap();
    let _ = writeln!(o, "{msg}");
    let _ = o.flush();
}

fn call_tool(name: &str, args: &Value) -> Value {
    let mut req = if args.is_object() {
        args.clone()
    } else {
        json!({})
    };
    req["cmd"] = json!(name);
    let known = tools()
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == name);
    let result = if known {
        ipc::call(&req)
    } else {
        Err(format!("unknown tool '{name}'"))
    };
    match result {
        Ok(v) => json!({
            "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap() }],
            "isError": false
        }),
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    }
}

pub fn run() {
    let out: Out = Arc::new(Mutex::new(std::io::stdout()));
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            send(
                &out,
                json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } }),
            );
            continue;
        };
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("").to_string();
        let params = msg.get("params").cloned().unwrap_or(json!({}));

        match method.as_str() {
            "initialize" => {
                let version = params["protocolVersion"].as_str().unwrap_or("2025-06-18");
                send(
                    &out,
                    json!({ "jsonrpc": "2.0", "id": id, "result": {
                        "protocolVersion": version,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "blind-calipers", "version": env!("CARGO_PKG_VERSION") },
                        "instructions": INSTRUCTIONS,
                    }}),
                );
            }
            "ping" => send(&out, json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
            "tools/list" => send(
                &out,
                json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools() } }),
            ),
            "tools/call" => {
                // Run on a thread: request_measurement can block for minutes.
                let out = out.clone();
                thread::spawn(move || {
                    let name = params["name"].as_str().unwrap_or("");
                    let result = call_tool(name, &params["arguments"]);
                    send(
                        &out,
                        json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                    );
                });
            }
            "notifications/cancelled" => {
                // The client gave up on a call; drop any pending measurement prompt.
                if ipc::already_running() {
                    let _ = ipc::call(&json!({ "cmd": "cancel_request" }));
                }
            }
            m if m.starts_with("notifications/") => {}
            _ => {
                if id.is_some() {
                    send(
                        &out,
                        json!({ "jsonrpc": "2.0", "id": id,
                        "error": { "code": -32601, "message": format!("method not found: {method}") } }),
                    );
                }
            }
        }
    }
}
