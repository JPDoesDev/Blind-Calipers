#!/usr/bin/env bash
# Build and install Blind Calipers, register its MCP server with Claude Code,
# and add an Omarchy menu entry. Safe to re-run.
set -euo pipefail

cd "$(dirname "$0")"
BIN="$HOME/.local/bin/blind-calipers"
MENU="$HOME/.config/omarchy/extensions/omarchy-menu.jsonc"

echo "==> Building (release)"
cargo build --release

echo "==> Installing to $BIN"
# Stop a running instance so the new binary is used on next launch.
pkill -x blind-calipers 2>/dev/null || true
install -Dm755 target/release/blind-calipers "$BIN"

if ! id -nG | tr ' ' '\n' | grep -qx input; then
  echo "!!  $USER is not in the 'input' group; the app cannot read the caliper."
  echo "    Fix: sudo usermod -aG input $USER   (then log out and back in)"
fi

if command -v claude >/dev/null 2>&1; then
  if claude mcp get calipers >/dev/null 2>&1; then
    echo "==> Claude Code MCP server 'calipers' already registered"
  else
    echo "==> Registering MCP server 'calipers' with Claude Code (user scope)"
    claude mcp add --scope user calipers -- "$BIN" mcp
  fi
else
  echo "--  Claude Code not found; register the MCP server manually (see README)"
fi

if [[ -f "$MENU" ]]; then
  if grep -q '"calipers"' "$MENU"; then
    echo "==> Omarchy menu entry already present"
  else
    echo "==> Adding 'Calipers' to the Omarchy menu"
    cp "$MENU" "$MENU.bak.$(date +%s)"
    python3 - "$MENU" <<'EOF'
import sys
p = sys.argv[1]
s = open(p).read()
entry = ('  "calipers": {"icon":"󰆾","label":"Calipers","description":"Big-text display of the last '
         'Bluetooth caliper reading","aliases":["caliper","measure"],'
         '"action":"uwsm-app -- \\"$HOME/.local/bin/blind-calipers\\""},\n')
i = s.rstrip().rfind("}")
body = s[:i].rstrip()
# Add a comma after the previous entry if there is one (not after a comment or "{").
last = body.splitlines()[-1].strip() if body else ""
if last and not last.startswith("//") and not body.endswith(("{", ",")):
    body += ","
s = body + "\n" + entry.rstrip(",\n") + "\n}\n"
open(p, "w").write(s)
EOF
  fi
else
  echo "--  Omarchy menu config not found; skipping menu entry"
fi

echo "==> Done. Launch with: blind-calipers   (or Omarchy menu → Calipers)"
