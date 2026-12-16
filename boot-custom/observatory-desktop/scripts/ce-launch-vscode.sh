#!/usr/bin/env bash
# [neon] author: neon — 1-Click VS Code Launcher (or 1-click install via ce://market)
set -uo pipefail

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true

for bin in code codium code-insiders; do
  if command -v "$bin" >/dev/null 2>&1; then
    exec "$bin" "$@"
  fi
done

# Not installed yet: open 1-click install view in ce://market (zero dead clicks!)
exec /usr/local/bin/ce-net-browser "ce://market?install=vscode"
