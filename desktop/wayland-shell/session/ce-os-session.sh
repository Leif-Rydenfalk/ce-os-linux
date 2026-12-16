#!/usr/bin/env bash
# [neon] author: neon
# ce-os Native Wayland Session Bootstrapper (invoked by greetd — ZERO XFCE / GDM / LightDM)
set -euo pipefail

export XDG_SESSION_TYPE="wayland"
export XDG_CURRENT_DESKTOP="ce-os"
export MOZ_ENABLE_WAYLAND=1
export QT_QPA_PLATFORM="wayland;xcb"
export SDL_VIDEODRIVER="wayland"
export CE_OS_SKIN="${CE_OS_SKIN:-foreman-observatory}"
export CE_OS_MODE="${CE_OS_MODE:-desktop}"

HEADLESS=0
for arg in "$@"; do
  case "$arg" in
    --headless-worker)
      HEADLESS=1
      export CE_OS_MODE="compute-worker"
      ;;
  esac
done

# 1. Start sovereign device mesh & controller stack (never a central SPOF).
start_sovereign_services() {
  if command -v systemctl >/dev/null 2>&1; then
    systemctl --user start ce-scale.service 2>/dev/null || true
    systemctl --user start ce-door.service 2>/dev/null || true
    systemctl --user start ce-node.service 2>/dev/null || true
  else
    command -v ce-scale >/dev/null 2>&1 && ce-scale up >/dev/null 2>&1 &
    command -v ce-door >/dev/null 2>&1 && ce-door >/dev/null 2>&1 &
  fi
}

start_sovereign_services

# 2. Headless Compute Worker mode: enforce Owner Ceiling Guard without launching a graphical compositor.
if [[ "$HEADLESS" -eq 1 || "$CE_OS_MODE" == "compute-worker" ]]; then
  echo "[ce-os-session | neon] Starting Headless Compute Worker mode (CPU=${CE_OS_CEILING_CPU:-65}% AC_ONLY=${CE_OS_CEILING_AC_ONLY:-true} TEMP=${CE_OS_CEILING_TEMP_C:-72}C)"
  exec ce-os-shell daemon --skin "$CE_OS_SKIN"
fi

# 3. Full Desktop Wayland mode: deterministically render compositor + layer-shell configs for selected skin.
if command -v ce-os-shell >/dev/null 2>&1; then
  ce-os-shell skin set "$CE_OS_SKIN" >/dev/null
fi

# Determine compositor backend from env or active skin.
COMPOSITOR="${CE_OS_COMPOSITOR:-}"
if [[ -z "$COMPOSITOR" ]]; then
  case "$CE_OS_SKIN" in
    nairobi-solar|shop-host) COMPOSITOR="cosmic-comp" ;;
    *) COMPOSITOR="niri" ;;
  esac
fi

# 4. Launch selected Smithay Rust Wayland compositor (with graceful fallback chain — never XFCE/X11!).
launch_with_fallback() {
  case "$COMPOSITOR" in
    niri)
      if command -v niri >/dev/null 2>&1; then
        exec niri --session
      fi
      ;;
    cosmic-comp)
      if command -v cosmic-comp >/dev/null 2>&1; then
        exec cosmic-comp -- ce-os-shell daemon --skin "$CE_OS_SKIN"
      fi
      ;;
    cage)
      if command -v cage >/dev/null 2>&1; then
        exec cage -s -- ce-os-shell daemon --skin "$CE_OS_SKIN"
      fi
      ;;
  esac

  # Fallback across native Rust/Wayland compositors only
  for bin in niri cosmic-comp sway cage; do
    if command -v "$bin" >/dev/null 2>&1; then
      case "$bin" in
        niri) exec niri --session ;;
        cosmic-comp) exec cosmic-comp -- ce-os-shell daemon --skin "$CE_OS_SKIN" ;;
        sway) exec sway ;;
        cage) exec cage -s -- ce-os-shell daemon --skin "$CE_OS_SKIN" ;;
      esac
    fi
  done

  echo "[ce-os-session | neon] ERROR: no Wayland compositor (niri, cosmic-comp, sway, cage) found in PATH" >&2
  exit 1
}

launch_with_fallback
