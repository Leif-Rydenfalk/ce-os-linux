#!/usr/bin/env bash
# [neon] author: neon — Smart 1080p + Physical-DPI 4K HiDPI Auto-Display Configuration
# - Matches exact progressive 1920x1080 modes ONLY (rejects interlaced 1920x1080i).
# - Computes physical DPI from xrandr panel mm dimensions when available:
#   scales 2x ONLY when every connected active display is genuinely HiDPI (DPI >= 160,
#   or >=3200w on a compact <18" laptop display when mm is absent/small).
# - Never over-scales dual-monitor setups (e.g., 1080p laptop + 27" 2560x1440 monitor -> stays 1x!).
#
# Optional testing flags:
#   --test-xrandr <file>   Use fixture xrandr output (no live X11 needed)
#   --env-out <file>       Write computed hidpi-scale.env to this file
set -uo pipefail

TEST_XRANDR=""
ENV_OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --test-xrandr) TEST_XRANDR="${2:-}"; shift 2 ;;
    --env-out)     ENV_OUT="${2:-}"; shift 2 ;;
    *) shift ;;
  esac
done

XRANDR_OUT=""
if [ -n "$TEST_XRANDR" ] && [ -r "$TEST_XRANDR" ]; then
  XRANDR_OUT="$(cat "$TEST_XRANDR")"
else
  if [ -z "${DISPLAY:-}" ] || ! command -v xrandr >/dev/null 2>&1; then
    exit 0
  fi
  XRANDR_OUT="$(xrandr --query 2>/dev/null || true)"
fi
[ -z "$XRANDR_OUT" ] && exit 0

CURRENT_OUTPUT=""
HAS_1080=0
CUR_W=0
CUR_H=0
CUR_MM_W=0
CUR_MM_H=0
APPLIED_ANY=0
MAX_ACTIVE_W=0
MAX_ACTIVE_H=0
ACTIVE_OUTPUTS=0
HIDPI_OUTPUTS=0

record_output_metrics() {
  local w="$1" h="$2" mm_w="$3" mm_h="$4"
  [ "${w:-0}" -gt 0 ] && [ "${h:-0}" -gt 0 ] || return 0
  ACTIVE_OUTPUTS=$((ACTIVE_OUTPUTS + 1))
  if [ "$w" -gt "$MAX_ACTIVE_W" ]; then MAX_ACTIVE_W="$w"; fi
  if [ "$h" -gt "$MAX_ACTIVE_H" ]; then MAX_ACTIVE_H="$h"; fi

  local is_hidpi=0
  if [ "${mm_w:-0}" -gt 0 ]; then
    # Physical DPI = round(w * 25.4 / mm_w) = (w * 254 + mm_w * 5) / (mm_w * 10)
    local dpi=$(( (w * 254 + mm_w * 5) / (mm_w * 10) ))
    if [ "$dpi" -ge 160 ] && [ "$w" -ge 2560 ]; then
      is_hidpi=1
    fi
  else
    # Fallback when EDID physical mm is missing: 4K+ (>=3200w) panels only (never 2560x1440 external monitor)
    if [ "$w" -ge 3200 ] && [ "$h" -ge 1800 ]; then
      is_hidpi=1
    fi
  fi
  if [ "$is_hidpi" -eq 1 ]; then
    HIDPI_OUTPUTS=$((HIDPI_OUTPUTS + 1))
  fi
}

apply_output() {
  local out="$1"
  local has1080="$2"
  local cur_w="$3"
  local cur_h="$4"
  local mm_w="$5"
  local mm_h="$6"
  [ -z "$out" ] && return 0

  if [ -n "$TEST_XRANDR" ]; then
    if [ "$has1080" -eq 1 ]; then
      record_output_metrics 1920 1080 "$mm_w" "$mm_h"
    else
      record_output_metrics "${cur_w:-0}" "${cur_h:-0}" "$mm_w" "$mm_h"
    fi
    APPLIED_ANY=1
    return 0
  fi

  if [ "$has1080" -eq 1 ]; then
    if xrandr --output "$out" --mode 1920x1080 --scale 1x1 2>/dev/null; then
      record_output_metrics 1920 1080 "$mm_w" "$mm_h"
    else
      xrandr --output "$out" --preferred --scale 1x1 2>/dev/null \
        || xrandr --output "$out" --auto 2>/dev/null || true
      record_output_metrics "${cur_w:-0}" "${cur_h:-0}" "$mm_w" "$mm_h"
    fi
  else
    xrandr --output "$out" --preferred --scale 1x1 2>/dev/null \
      || xrandr --output "$out" --auto 2>/dev/null || true
    record_output_metrics "${cur_w:-0}" "${cur_h:-0}" "$mm_w" "$mm_h"
  fi
  APPLIED_ANY=1
}

while IFS= read -r line; do
  case "$line" in
    *" connected"*)
      if [ -n "$CURRENT_OUTPUT" ]; then
        apply_output "$CURRENT_OUTPUT" "$HAS_1080" "$CUR_W" "$CUR_H" "$CUR_MM_W" "$CUR_MM_H"
      fi
      CURRENT_OUTPUT="${line%% *}"
      HAS_1080=0
      CUR_W=0
      CUR_H=0
      CUR_MM_W=0
      CUR_MM_H=0
      # Parse current geometry from connected header if present (e.g. 3840x2160+0+0)
      if [[ "$line" =~ ([0-9]+)x([0-9]+)\+[0-9]+\+[0-9]+ ]]; then
        CUR_W="${BASH_REMATCH[1]}"
        CUR_H="${BASH_REMATCH[2]}"
      fi
      # Parse physical dimensions in mm (e.g. 344mm x 194mm)
      if [[ "$line" =~ ([0-9]+)mm[[:space:]]+x[[:space:]]+([0-9]+)mm ]]; then
        CUR_MM_W="${BASH_REMATCH[1]}"
        CUR_MM_H="${BASH_REMATCH[2]}"
      fi
      ;;
    *" disconnected"*)
      if [ -n "$CURRENT_OUTPUT" ]; then
        apply_output "$CURRENT_OUTPUT" "$HAS_1080" "$CUR_W" "$CUR_H" "$CUR_MM_W" "$CUR_MM_H"
        CURRENT_OUTPUT=""
        HAS_1080=0
        CUR_W=0
        CUR_H=0
        CUR_MM_W=0
        CUR_MM_H=0
      fi
      ;;
    *)
      if [ -n "$CURRENT_OUTPUT" ]; then
        # Strict progressive 1920x1080 match ONLY (rejects 1920x1080i interlaced modes!)
        if [[ "$line" =~ ^[[:space:]]+1920x1080[[:space:]] ]]; then
          HAS_1080=1
        fi
        # Fallback: capture preferred (+) or active (*) progressive mode dimensions on 4K-only panels
        if [ "$CUR_W" -eq 0 ] && [[ "$line" =~ ^[[:space:]]+([0-9]+)x([0-9]+)[[:space:]].*(\*|\+) ]]; then
          CUR_W="${BASH_REMATCH[1]}"
          CUR_H="${BASH_REMATCH[2]}"
        fi
      fi
      ;;
  esac
done <<EOF
$XRANDR_OUT
EOF

if [ -n "$CURRENT_OUTPUT" ]; then
  apply_output "$CURRENT_OUTPUT" "$HAS_1080" "$CUR_W" "$CUR_H" "$CUR_MM_W" "$CUR_MM_H"
fi

# Integer HiDPI scaling: 2x ONLY when ALL active connected displays are genuine HiDPI
# (prevents shrinking a 1080p laptop screen or blowing up a 27" 1440p monitor on dual-display!)
SCALE=1
CURSOR_SIZE=24
CHROME_SCALE_FLAG=""
if [ "$ACTIVE_OUTPUTS" -gt 0 ] && [ "$HIDPI_OUTPUTS" -eq "$ACTIVE_OUTPUTS" ]; then
  SCALE=2
  CURSOR_SIZE=40
  CHROME_SCALE_FLAG="--force-device-scale-factor=2"
fi

write_env_file() {
  local dst="$1"
  mkdir -p "$(dirname "$dst")" 2>/dev/null || return 0
  cat > "$dst" <<EOF
# [neon] Auto-generated by ce-set-display-1080p (active=${MAX_ACTIVE_W}x${MAX_ACTIVE_H}, outputs=${ACTIVE_OUTPUTS}, hidpi=${HIDPI_OUTPUTS}, scale=${SCALE}x)
export CE_DISPLAY_WIDTH=${MAX_ACTIVE_W}
export CE_DISPLAY_HEIGHT=${MAX_ACTIVE_H}
export CE_HIDPI_SCALE=${SCALE}
export GDK_SCALE=${SCALE}
export QT_SCALE_FACTOR=${SCALE}
export XCURSOR_SIZE=${CURSOR_SIZE}
export CE_CHROME_SCALE_FLAG="${CHROME_SCALE_FLAG}"
EOF
}

if [ -n "$ENV_OUT" ]; then
  write_env_file "$ENV_OUT"
  exit 0
fi

# Persist env for current user session & system-wide /run/ce-os
[ -n "${HOME:-}" ] && write_env_file "${HOME}/.config/ce-os/hidpi-scale.env" 2>/dev/null || true
[ -w /run/ce-os ] && write_env_file "/run/ce-os/hidpi-scale.env" 2>/dev/null || true

if [ "$APPLIED_ANY" -eq 1 ]; then
  xrandr --dpi 96 2>/dev/null || true
  if command -v xfconf-query >/dev/null 2>&1; then
    xfconf-query -c xsettings -p /Xft/DPI -n -t int -s 96 2>/dev/null || true
    xfconf-query -c xsettings -p /Gdk/WindowScalingFactor -n -t int -s "$SCALE" 2>/dev/null || true
    xfconf-query -c xsettings -p /Gtk/CursorThemeSize -n -t int -s "$CURSOR_SIZE" 2>/dev/null || true
  fi
  if command -v dbus-update-activation-environment >/dev/null 2>&1 && [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    dbus-update-activation-environment --systemd \
      "CE_HIDPI_SCALE=${SCALE}" \
      "GDK_SCALE=${SCALE}" \
      "QT_SCALE_FACTOR=${SCALE}" \
      "XCURSOR_SIZE=${CURSOR_SIZE}" 2>/dev/null || true
  fi
fi
exit 0
