First public release.

Blind Calipers shows readings from a Bluetooth HID digital caliper in very
large white-on-black text on Linux, keeps live and saved averages, and lets AI
assistants request measurements over MCP.

### Highlights
- Large, window-scaled reading display with a whole-second "Reading Age" counter
- Averaging sessions, named saved averages, and JSON export
- Grabs the caliper's input device so readings don't type into other windows
- Built-in stdio MCP server (`blind-calipers mcp`) with 10 tools, including
  `request_measurement`, which prompts you on screen and waits for the reading

### Install
Download `blind-calipers-v0.1.0-x86_64-linux.tar.gz`, then:

```bash
tar xzf blind-calipers-v0.1.0-x86_64-linux.tar.gz
install -Dm755 blind-calipers-v0.1.0-x86_64-linux/blind-calipers ~/.local/bin/blind-calipers
```

Your user must be in the `input` group. To build from source and register the
MCP server with Claude Code, clone the repo and run `./install.sh`. See the
README for setup, device matching and the MCP tool reference.
