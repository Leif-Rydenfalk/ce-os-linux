#!/usr/bin/env bash
# [neon] author: neon — 1-Click Qwen 4 AI Chat Launcher (Zero Terminal Commands!)
# Resolves ce://qwen4 emergently via ce-net / cell.registry; ensures local ce-market
# Dark Observatory Qwen 4 Chat UI is awake so any user/kid can chat immediately.
set -uo pipefail

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true
exec /usr/local/bin/ce-net-browser "ce://qwen4"
