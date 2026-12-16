#!/usr/bin/env bash
# [neon] author: neon — Dark Observatory Terminal Launcher (#070807 ground, #f5a524 cursor)
set -uo pipefail

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true

if command -v xfce4-terminal >/dev/null 2>&1; then
  exec xfce4-terminal --title="CE-OS // OBSERVATORY TERMINAL" "$@"
elif command -v x-terminal-emulator >/dev/null 2>&1; then
  exec x-terminal-emulator "$@"
else
  exec xterm -bg "#070807" -fg "#f2f3ef" -cr "#f5a524" "$@"
fi
