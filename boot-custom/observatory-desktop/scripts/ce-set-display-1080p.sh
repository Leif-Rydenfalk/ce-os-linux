#!/usr/bin/env bash
# [neon] author: neon — Set default 1920x1080 resolution (if supported) + crisp 96 DPI, zero lag.
# Falls back gracefully to --preferred or --auto on smaller/HiDPI panels.
set -uo pipefail

if [ -z "${DISPLAY:-}" ] || ! command -v xrandr >/dev/null 2>&1; then
  exit 0
fi

XRANDR_OUT="$(xrandr --query 2>/dev/null || true)"
[ -z "$XRANDR_OUT" ] && exit 0

# Parse connected outputs and apply 1920x1080 if advertised, else --preferred/--auto
CURRENT_OUTPUT=""
HAS_1080=0
APPLIED_ANY=0

apply_output() {
  local out="$1"
  local has1080="$2"
  [ -z "$out" ] && return 0
  if [ "$has1080" -eq 1 ]; then
    xrandr --output "$out" --mode 1920x1080 --scale 1x1 2>/dev/null \
      || xrandr --output "$out" --preferred --scale 1x1 2>/dev/null \
      || xrandr --output "$out" --auto 2>/dev/null || true
  else
    xrandr --output "$out" --preferred --scale 1x1 2>/dev/null \
      || xrandr --output "$out" --auto 2>/dev/null || true
  fi
  APPLIED_ANY=1
}

while IFS= read -r line; do
  case "$line" in
    *" connected"*)
      if [ -n "$CURRENT_OUTPUT" ]; then
        apply_output "$CURRENT_OUTPUT" "$HAS_1080"
      fi
      CURRENT_OUTPUT="${line%% *}"
      HAS_1080=0
      ;;
    *" disconnected"*)
      if [ -n "$CURRENT_OUTPUT" ]; then
        apply_output "$CURRENT_OUTPUT" "$HAS_1080"
        CURRENT_OUTPUT=""
        HAS_1080=0
      fi
      ;;
    *"1920x1080"*)
      if [ -n "$CURRENT_OUTPUT" ]; then
        HAS_1080=1
      fi
      ;;
  esac
done <<EOF
$XRANDR_OUT
EOF

if [ -n "$CURRENT_OUTPUT" ]; then
  apply_output "$CURRENT_OUTPUT" "$HAS_1080"
fi

# Crisp 96 DPI (zero blurry fractional lag)
if [ "$APPLIED_ANY" -eq 1 ]; then
  xrandr --dpi 96 2>/dev/null || true
  if command -v xfconf-query >/dev/null 2>&1; then
    xfconf-query -c xsettings -p /Xft/DPI -n -t int -s 96 2>/dev/null || true
    xfconf-query -c xsettings -p /Gdk/WindowScalingFactor -n -t int -s 1 2>/dev/null || true
  fi
fi
exit 0
