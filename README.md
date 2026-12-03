# Blind Calipers

[![CI](https://github.com/JPDoesDev/Blind-Calipers/actions/workflows/ci.yml/badge.svg)](https://github.com/JPDoesDev/Blind-Calipers/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

An accessibility tool for Bluetooth digital calipers on Linux. It shows the last
reading in very large white-on-black text with a whole-second "Reading Age"
counter, keeps live averages, saves named averages, and exposes everything to
AI assistants over **MCP** so an AI can ask you for measurements while you work
(e.g. reverse-engineering a part from a 3D scan in a CAD tool).

```
┌──────────────────────────────────────┬──────────────────────┐
│                                      │ ┌ Current Average ─┐ │
│  1.5835                              │ │ 1.5832           │ │
│                                      │ └──────────────────┘ │
│  Reading Age: 12                     │ [Avg.] [Clear] [Save]│
│  Caliper connected                   │ History              │
│                                      │   3.  1.5830 …       │
│  ┌ MEASURE: ───────────────────────┐ ├──────────────────────┤
│  │ Bore diameter, top face  [Skip] │ │ Saved Avgs   [Export]│
│  └─────────────────────────────────┘ │ Bottle cap 1.1664 (4)│
└──────────────────────────────────────┴──────────────────────┘
```

## How it works

Most cheap Bluetooth calipers pair as a **HID keyboard** and "type" each reading
(e.g. ` 1.5835` + Enter) when you press the send/data button. Blind Calipers
reads that input device directly through `evdev` and **grabs** it, so the
keystrokes don't land in whatever window is focused. Readings end on Enter/Tab,
or after 400 ms of silence.

## Requirements

- Linux with Wayland or X11 (developed on Omarchy / Arch + Hyprland)
- Rust (stable) and Cargo
- Your user in the **`input`** group (to read `/dev/input/event*`):
  `sudo usermod -aG input $USER`, then log out and back in
- Calipers paired via Bluetooth (`bluetoothctl`) and connected. By default the
  app looks for an input device named **`Bluetooth Keyboard`** (what these
  calipers usually call themselves). Override with `--device`.

## Install

```bash
./install.sh
```

This builds a release binary, installs it to `~/.local/bin/blind-calipers`,
registers the MCP server with Claude Code (user scope, name `calipers`) if the
`claude` CLI exists, and adds a **Calipers** entry to the Omarchy menu
(`~/.config/omarchy/extensions/omarchy-menu.jsonc`) if that file exists. It is
safe to re-run after code changes.

Manual equivalent:

```bash
cargo build --release
install -Dm755 target/release/blind-calipers ~/.local/bin/blind-calipers
claude mcp add --scope user calipers -- ~/.local/bin/blind-calipers mcp
```

### Finding your caliper device

```bash
bluetoothctl devices Paired                        # is it paired?
grep -B1 -A3 -i bluetooth /proc/bus/input/devices  # its input device name / MAC
blind-calipers --debug                             # prints every key + parsed reading
```

If your caliper has a different name, run `blind-calipers --device "<name or MAC>"`
(and put the same flag in the menu entry).

## Usage

| Flag | Meaning |
|---|---|
| `--device <name-or-mac>` | Input device to read (default `Bluetooth Keyboard`) |
| `--no-grab` | Don't grab the device; readings are also typed into the focused window |
| `--debug` | Print key events and readings to stderr |
| `mcp` (subcommand) | Run the MCP server on stdio instead of the GUI |

- **Left side:** the last reading, always, plus `Reading Age: <seconds>`.
- **Avg.:** toggles recording. While it's on, every reading goes into the
  history and the live average.
- **Clear:** empties the history.
- **Save:** saves the history as a named average. Saving under an existing name
  replaces that entry.
- **Saved Averages:** right-click an entry to **Edit** it (loads its readings
  back into the history and turns Avg. on) or **Delete** it.
- **Export:** writes every saved average and its readings to a JSON file. The
  default is `~/Documents/calipers-export-<timestamp>.json`.

Only one instance runs at a time. Launching a second copy exits immediately.

### Data files

| Path | Contents |
|---|---|
| `~/.local/share/blind-calipers/saved.json` | Saved averages (`$XDG_DATA_HOME` respected) |
| `$XDG_RUNTIME_DIR/blind-calipers.sock` | Control socket used by the MCP server |

## MCP server (for AI assistants)

`blind-calipers mcp` is a stdio MCP server. It forwards every tool call to the
running GUI over the control socket and **launches the GUI automatically** if
it isn't running. The GUI must be able to open a window, so the MCP client has
to run inside your desktop session.

### Registering with a client

Claude Code:

```bash
claude mcp add --scope user calipers -- ~/.local/bin/blind-calipers mcp
claude mcp list   # should show: calipers ... ✓ Connected
```

Restart any running Claude Code session to pick it up. Tools then appear as
`mcp__calipers__<tool>`.

Generic MCP client config (Claude Desktop, Cursor, etc.):

```json
{
  "mcpServers": {
    "calipers": {
      "command": "/home/<you>/.local/bin/blind-calipers",
      "args": ["mcp"]
    }
  }
}
```

### Tools

| Tool | Arguments | What it does |
|---|---|---|
| `request_measurement` | `prompt` (required), `count`=1, `timeout_seconds`=300, `save_as` | Shows a black-on-white **MEASURE:** box with the prompt. Blocks until the user sends `count` readings, presses **Skip**, or the timeout expires. Returns the readings, average, stdev, min, max, spread and `outcome` (`complete` / `cancelled` / `timeout`). `save_as` stores a completed result as a named average. |
| `get_reading` | none | Latest reading (text and value), `age_seconds`, `taken_at`, connection status. Does not wait. |
| `get_session` | none | Active averaging session: `averaging` on/off, readings, stats, name being edited |
| `set_averaging` | `enabled` | The Avg. button |
| `clear_session` | none | The Clear button |
| `save_session` | `name` | The Save button |
| `restore_saved` | `name` | Right-click → Edit |
| `list_saved` | `include_readings`=false | All saved averages with stats |
| `get_saved` | `name` | One saved average with all its readings. Falls back to a case-insensitive name match. |
| `export_saved` | `path` (optional, `~` allowed) | Writes the JSON export and returns the path |

Notes for AI agents:

- **Readings carry no units.** Confirm the caliper's units with the user (in/mm)
  before using values in CAD, and state the units you assumed.
- Make prompts short and specific: the feature, the direction, and where on the
  part. Ask for `count` 3–5 on critical dimensions and check `stdev`/`spread`.
- Only one `request_measurement` can be active at a time.
- If the user refers to a measurement by name, use `list_saved` / `get_saved`.

### Export format

```json
{
  "app": "blind-calipers",
  "exported_at": "2026-11-28T11:02:03-05:00",
  "units": "as sent by the caliper (not recorded)",
  "count": 1,
  "averages": [
    {
      "name": "Bottle cap",
      "saved_at": "2026-11-28T10:58:41-05:00",
      "count": 4, "average": 1.166375, "average_text": "1.1664", "decimals": 4,
      "stdev": 0.004552929, "min": 1.1605, "max": 1.1715, "spread": 0.011,
      "readings": [ { "text": "1.1660", "value": 1.166 }, "…" ]
    }
  ]
}
```

## Troubleshooting

- **"Waiting for caliper…"**: The caliper is off, asleep, or not connected, or
  the device name doesn't match. Check with `bluetoothctl info <MAC>` and use
  `--device`.
- **Permission denied / nothing happens**: Your user isn't in the `input` group,
  or you haven't logged out and back in since adding it.
- **Readings typed into other windows**: The app isn't running, or it was
  started with `--no-grab`.
- **MCP tool says the app did not start**: The MCP client isn't running in a
  graphical session (no `WAYLAND_DISPLAY`/`DISPLAY`). Start the app from the
  menu first.

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

CI runs these on every push and pull request. `CLAUDE.md` has an architecture
overview for contributors (human or AI). Issues and pull requests are welcome,
especially reports of caliper models that do or don't work, along with the
output of `blind-calipers --debug`.

## License

[MIT](LICENSE)
