#!/usr/bin/env bash
# [neon] author: neon — Pre-Populate Dark Observatory Workspaces [OBS, DEV, COMMS, MESH] on Login
# Proven on live Lenovo hardware (defab-55448d6258f3):
#   Workspace 0 (OBS)   -> ce://ops/dashboard
#   Workspace 1 (DEV)   -> xfce4-terminal
#   Workspace 2 (COMMS) -> ce://comms/hub
#   Workspace 3 (MESH)  -> ce://market
# Skipped automatically during unattended USB installer mode (ceinstall=1).
# Supports --dry-run (prints resolved launch plan without opening X11 windows) and --force.
set -uo pipefail

DRY_RUN=0
FORCE=0
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY_RUN=1; shift ;;
    --force)   FORCE=1; shift ;;
    *) shift ;;
  esac
done

# Never clutter the unattended USB-C installer screen
if grep -Eq '(^| )ceinstall=1( |$)' /proc/cmdline 2>/dev/null; then
  exit 0
fi

STAMP="/tmp/ce-ws-launched-${USER:-$(id -un)}-${DISPLAY:-0}.stamp"
STAMP="${STAMP//:/_}"
if [ "$DRY_RUN" -eq 0 ] && [ "$FORCE" -eq 0 ] && [ -f "$STAMP" ]; then
  exit 0
fi

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true
[ -r "${HOME:-/root}/.config/ce-os/hidpi-scale.env" ] && . "${HOME:-/root}/.config/ce-os/hidpi-scale.env" || true
[ -z "${CE_CHROME_SCALE_FLAG:-}" ] && [ -r /run/ce-os/hidpi-scale.env ] && . /run/ce-os/hidpi-scale.env || true

CE_BROWSER="${CE_NET_BROWSER_BIN:-/usr/local/bin/ce-net-browser}"
WS_PLACER="${CE_WS_PLACE_BIN:-/usr/local/bin/ce-ws-place.py}"

resolve_target() {
  local uri="$1"
  local fallback="$2"
  local resolved=""
  if [ -x "$CE_BROWSER" ]; then
    resolved="$("$CE_BROWSER" --resolve-only "$uri" 2>/dev/null || true)"
  fi
  printf '%s' "${resolved:-$fallback}"
}

URL_OBS="$(resolve_target "ce://ops/dashboard" "https://ce-net.com/")"
URL_COMMS="$(resolve_target "ce://comms/hub" "https://comms.ce-net.com/")"
URL_MESH="$(resolve_target "ce://market" "https://ce-net.com/")"

if [ "$DRY_RUN" -eq 1 ]; then
  printf 'WS0_OBS=%s\n' "$URL_OBS"
  printf 'WS1_DEV=xfce4-terminal\n'
  printf 'WS2_COMMS=%s\n' "$URL_COMMS"
  printf 'WS3_MESH=%s\n' "$URL_MESH"
  exit 0
fi

[ -n "${DISPLAY:-}" ] || exit 0
touch "$STAMP" 2>/dev/null || true

# Ensure XFCE has 4 named workspaces [OBS, DEV, COMMS, MESH]
if command -v xfconf-query >/dev/null 2>&1; then
  xfconf-query -c xfwm4 -p /general/workspace_count -n -t int -s 4 2>/dev/null || true
fi

# Give xfwm4/panel a brief moment after login before spawning windows
sleep 1.5

SCALE_ARGS=()
[ -n "${CE_CHROME_SCALE_FLAG:-}" ] && SCALE_ARGS+=("${CE_CHROME_SCALE_FLAG}")

CHROME_BIN=""
for b in google-chrome-stable google-chrome chromium chromium-browser brave-browser; do
  if command -v "$b" >/dev/null 2>&1; then
    CHROME_BIN="$b"
    break
  fi
done

snapshot_wids() {
  if command -v wmctrl >/dev/null 2>&1; then
    wmctrl -l 2>/dev/null | awk '{print $1}' | paste -sd, - || true
  fi
}

launch_web_on_ws() {
  local ws="$1"
  local profile_tag="$2"
  local url="$3"
  local title_hint="$4"
  local before
  before="$(snapshot_wids)"

  local pid=0
  if [ -n "$CHROME_BIN" ]; then
    local prof_dir="${HOME:-/tmp}/.cache/ce-os/ws-profiles/${profile_tag}"
    mkdir -p "$prof_dir" 2>/dev/null || true
    "$CHROME_BIN" \
      --user-data-dir="$prof_dir" \
      --no-first-run \
      --ozone-platform-hint=auto \
      "${SCALE_ARGS[@]}" \
      --app="$url" >/dev/null 2>&1 &
    pid=$!
  elif [ -x "$CE_BROWSER" ]; then
    "$CE_BROWSER" "$url" >/dev/null 2>&1 &
    pid=$!
  fi

  if [ -x "$WS_PLACER" ] && [ "$pid" -gt 0 ]; then
    "$WS_PLACER" --ws "$ws" --pid "$pid" --match "$title_hint" --exclude-wids "$before" --maximize --timeout 10 >/dev/null 2>&1 || true
  fi
}

# Workspace 0 (OBS): ce://ops/dashboard
launch_web_on_ws 0 "obs" "$URL_OBS" "ops"

# Workspace 1 (DEV): xfce4-terminal
BEFORE_DEV="$(snapshot_wids)"
if command -v xfce4-terminal >/dev/null 2>&1; then
  xfce4-terminal --title="ce-os DEV" --maximize >/dev/null 2>&1 &
  DEV_PID=$!
  if [ -x "$WS_PLACER" ]; then
    "$WS_PLACER" --ws 1 --pid "$DEV_PID" --match "ce-os DEV" --exclude-wids "$BEFORE_DEV" --maximize --timeout 8 >/dev/null 2>&1 || true
  fi
fi

# Workspace 2 (COMMS): ce://comms/hub
launch_web_on_ws 2 "comms" "$URL_COMMS" "comms"

# Workspace 3 (MESH): ce://market
launch_web_on_ws 3 "mesh" "$URL_MESH" "market"

# Always return active view to Workspace 0 (OBS)
if [ -x "$WS_PLACER" ]; then
  "$WS_PLACER" --switch 0 >/dev/null 2>&1 || true
fi
exit 0
