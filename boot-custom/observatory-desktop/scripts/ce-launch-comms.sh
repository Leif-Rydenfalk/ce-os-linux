#!/usr/bin/env bash
# [neon] author: neon — 1-Click ce.comms Launcher (Canonical ce://comms)
set -uo pipefail

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true
exec /usr/local/bin/ce-net-browser "ce://comms"
