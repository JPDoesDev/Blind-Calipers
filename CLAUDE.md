# Blind Calipers — notes for AI agents

Accessibility GUI and MCP server for Bluetooth HID calipers. See README.md for
user-facing setup, usage and the MCP tool reference.

## Layout

- `src/main.rs`: CLI args, caliper reader thread (evdev, grabs the device,
  decodes keycodes to text, commits on Enter/Tab or 400 ms idle), startup.
  `blind-calipers mcp` branches to `mcp::run()` before any GUI code runs.
- `src/state.rs`: `State` behind `Arc<Mutex<_>>` (the `Shared` type), plus
  `Saved`, persistence (`~/.local/share/blind-calipers/saved.json`, atomic
  write), stats and JSON export. `State::commit_reading` is the one place where
  readings enter the averaging history and any pending AI request.
- `src/ui.rs`: eframe/egui window. Left column shows the reading and the
  MEASURE banner. The right third holds the average box, buttons and history
  (top 2/3) and the saved list (bottom 1/3). Save and Export popups are
  `egui::Modal`.
- `src/ipc.rs`: Unix socket `$XDG_RUNTIME_DIR/blind-calipers.sock`. Each
  connection carries one JSON line `{"cmd": ..., ...args}` and gets back
  `{"ok", "result"|"error"}`. The server side runs in the GUI. The client
  side (`call`) auto-launches the GUI.
  `request_measurement` blocks the connection thread, polling `State.request`.
- `src/mcp.rs`: hand-rolled stdio JSON-RPC MCP server (initialize, tools/list,
  tools/call on a thread per call, notifications/cancelled → `cancel_request`).
  Tool names equal IPC `cmd` names; arguments pass through unchanged.

## Conventions

- eframe/egui **0.37**: `App` implements `fn ui(&mut self, ui, frame)`, not
  `update`. Panels use `.show(ui, ..)`. Use `Id::unique` (`Id::new` is
  deprecated).
- Accessibility first: white on black, large text that scales with the window,
  thick outlines. Keep new UI consistent (`big_button`, `txt`, `text_prompt`).
- Never print to stdout in `mcp` mode except JSON-RPC messages.
- Adding an MCP tool means a schema in `mcp::tools()` plus a `cmd` arm in
  `ipc::handle`, and a row in the README tool table.

## Build / install / test

```bash
cargo build --release
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test   # what CI runs
./install.sh                       # build, install ~/.local/bin, register MCP, Omarchy menu
blind-calipers --debug             # watch raw key events from the caliper
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_reading","arguments":{}}}' \
  | blind-calipers mcp             # smoke-test MCP (launches the GUI if needed)
```

Rust is pinned with `mise.toml` (`rust = "stable"`).
