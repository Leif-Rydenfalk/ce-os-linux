#!/usr/bin/env bash
# [neon] author: neon — CE-Net Browser Launcher (Zero Hardcoded Ports / Emergent Capability Resolution)
# Resolves ce://home, ce://market, ce://qwen4, ce://comms, ce://games, and peer ce://<capability> URIs dynamically via:
#   1. Live ce-net / ce-scale cell.registry capability resolution
#   2. Sovereign local /run/ce-os/cell-registry/<capability>.cell.json (or user fallback registry)
#   3. Emergent on-demand wake via systemd / user ephemeral ce-market / ce-cell-runner
set -euo pipefail

[ -r /etc/profile.d/ce-os-gpu.sh ] && . /etc/profile.d/ce-os-gpu.sh || true

RAW_TARGET="${1:-ce://market}"
# Canonical protocol unification: silently normalize legacy cell:// alias -> ce://
case "$RAW_TARGET" in
  cell://*) RAW_TARGET="ce://${RAW_TARGET#cell://}" ;;
esac

SYS_REGISTRY_DIR="${CE_CELL_REGISTRY_DIR:-/run/ce-os/cell-registry}"
USR_CELL_REG_DIR="${HOME:-/tmp}/.local/state/cell-registry"
USR_REGISTRY_DIR="${HOME:-/tmp}/.local/state/ce-os/cell-registry"
USR_DATA_DIR="${HOME:-/tmp}/.local/share/ce-os/market"

# Split query string if present (e.g., ce://market?install=vscode)
URI_BASE="${RAW_TARGET%%\?*}"
URI_QUERY=""
case "$RAW_TARGET" in
  *\?*) URI_QUERY="${RAW_TARGET#*\?}" ;;
esac

capability_for_uri() {
  local u="$1"
  case "$u" in
    ce://home|ce://home/*)           echo "ui.home" ;;
    ce://market|ce://market/*)       echo "ui.market" ;;
    ce://qwen4|ce://qwen4/*)         echo "llm.qwen4" ;;
    ce://comms|ce://comms/*)         echo "ce.comms" ;;
    ce://games|ce://games/*|ce://emberwild|ce://emberwild/*) echo "games.launcher" ;;
    ce://*)                          echo "${u#ce://}" | cut -d'/' -f1 ;;
    *)                               echo "" ;;
  esac
}

resolve_cap_endpoint() {
  local cap="$1"
  local reg_dir ep
  # 1. Live ce-net / ce-scale mesh capability resolution first
  if command -v ce >/dev/null 2>&1; then
    ep="$(ce cell resolve "$cap" 2>/dev/null || true)"
    [ -n "$ep" ] && { printf '%s' "$ep"; return 0; }
  fi
  if command -v ce-scale >/dev/null 2>&1; then
    ep="$(ce-scale resolve "$cap" 2>/dev/null || true)"
    [ -n "$ep" ] && { printf '%s' "$ep"; return 0; }
  fi
  # 2. Local sovereign cell.registry announcements (user ce.comms/qwen4 dir, system dir, then user fallback)
  for reg_dir in "$USR_CELL_REG_DIR" "$SYS_REGISTRY_DIR" "$USR_REGISTRY_DIR"; do
    if [ -x /usr/local/bin/ce-market ]; then
      ep="$(/usr/local/bin/ce-market --resolve "$cap" --registry-dir "$reg_dir" 2>/dev/null || true)"
      [ -n "$ep" ] && { printf '%s' "$ep"; return 0; }
    fi
    local reg_file="${reg_dir}/${cap}.cell.json"
    if [ -r "$reg_file" ]; then
      ep="$(sed -n 's/.*"endpoint"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$reg_file" | head -n1)"
      [ -n "$ep" ] && { printf '%s' "$ep"; return 0; }
    fi
  done
  return 1
}

ensure_local_market() {
  local ep
  ep="$(resolve_cap_endpoint "ui.market" || true)"
  if [ -n "$ep" ]; then
    printf '%s' "$ep"
    return 0
  fi
  command -v systemctl >/dev/null 2>&1 && systemctl start ce-market.service 2>/dev/null || true
  for _ in 1 2 3 4; do
    sleep 0.25
    ep="$(resolve_cap_endpoint "ui.market" || true)"
    [ -n "$ep" ] && { printf '%s' "$ep"; return 0; }
  done
  # User-scoped ephemeral fallback (0.0.0.0:0 / 127.0.0.1:0 — zero hardcoded ports!)
  if [ -x /usr/local/bin/ce-market ]; then
    mkdir -p "$USR_REGISTRY_DIR" "$USR_DATA_DIR"
    nohup /usr/local/bin/ce-market --bind 127.0.0.1:0 --data-dir "$USR_DATA_DIR" --registry-dir "$USR_REGISTRY_DIR" \
      >/tmp/ce-market-user.log 2>&1 &
    for _ in $(seq 1 16); do
      sleep 0.25
      ep="$(resolve_cap_endpoint "ui.market" || true)"
      [ -n "$ep" ] && { printf '%s' "$ep"; return 0; }
    done
  fi
  return 1
}

wake_capability() {
  local cap="$1"
  case "$cap" in
    ui.market|ui.home|market.catalog|llm.qwen4|ce.comms|games.launcher)
      ensure_local_market >/dev/null 2>&1 || true
      ;;
    gpu.pool|compute.worker)
      command -v systemctl >/dev/null 2>&1 && systemctl start ce-gpu-fabric.service 2>/dev/null || true
      ;;
    *)
      command -v ce-cell-runner >/dev/null 2>&1 && ce-cell-runner wake "$cap" 2>/dev/null || true
      ;;
  esac
}

append_query() {
  local url="$1"
  local extra="$2"
  if [ -z "$extra" ]; then
    printf '%s' "$url"
  elif [[ "$url" == *"?"* ]]; then
    printf '%s&%s' "$url" "$extra"
  else
    printf '%s?%s' "$url" "$extra"
  fi
}

resolve_uri() {
  local u="$1"
  case "$u" in
    http://*|https://*)
      append_query "$u" "$URI_QUERY"
      return 0
      ;;
  esac

  local cap
  cap="$(capability_for_uri "$u")"
  [ -z "$cap" ] && cap="ui.market"

  local ep=""
  ep="$(resolve_cap_endpoint "$cap" || true)"
  if [ -z "$ep" ]; then
    wake_capability "$cap"
    for _ in 1 2 3 4; do
      sleep 0.25
      ep="$(resolve_cap_endpoint "$cap" || true)"
      [ -n "$ep" ] && break
    done
  fi

  # Fallback to local Dark Observatory hub views if a dedicated external cell isn't live yet
  if [ -z "$ep" ]; then
    ep="$(ensure_local_market || true)"
    [ -z "$ep" ] && return 1
    case "$cap" in
      llm.qwen4)      append_query "${ep}/?view=qwen4" "$URI_QUERY"; return 0 ;;
      ce.comms)       append_query "${ep}/?view=comms" "$URI_QUERY"; return 0 ;;
      games.launcher) append_query "${ep}/?view=games" "$URI_QUERY"; return 0 ;;
      ui.home)        append_query "${ep}/?view=home" "$URI_QUERY"; return 0 ;;
      ui.market)      append_query "${ep}/" "$URI_QUERY"; return 0 ;;
      *)              append_query "${ep}/?cell=${cap}" "$URI_QUERY"; return 0 ;;
    esac
  fi

  case "$cap" in
    ui.home)        append_query "${ep}/?view=home" "$URI_QUERY" ;;
    llm.qwen4)      append_query "${ep}/?view=qwen4" "$URI_QUERY" ;;
    ce.comms)       append_query "${ep}/" "$URI_QUERY" ;;
    games.launcher) append_query "${ep}/?view=games" "$URI_QUERY" ;;
    *)              append_query "${ep}/" "$URI_QUERY" ;;
  esac
}

URL="$(resolve_uri "$URI_BASE" || true)"
if [ -z "$URL" ]; then
  if [ -x /usr/local/bin/ce-wayland-shell ]; then
    exec /usr/local/bin/ce-wayland-shell launch "$RAW_TARGET"
  fi
  echo "[ce-net-browser | neon] Capability '${RAW_TARGET}' pending mesh discovery." >&2
  exit 1
fi

for bin in ce-os-browser google-chrome-stable google-chrome chromium chromium-browser brave-browser firefox-esr firefox epiphany; do
  if command -v "$bin" >/dev/null 2>&1; then
    case "$bin" in
      google-chrome-stable|google-chrome|chromium|chromium-browser|brave-browser)
        exec "$bin" --enable-gpu-rasterization --enable-zero-copy --ignore-gpu-blocklist --ozone-platform-hint=auto --app="$URL"
        ;;
      firefox|firefox-esr)
        MOZ_ENABLE_WAYLAND=1 exec "$bin" "$URL"
        ;;
      *)
        exec "$bin" "$URL"
        ;;
    esac
  fi
done

if [ -x /usr/local/bin/ce-wayland-shell ]; then
  exec /usr/local/bin/ce-wayland-shell launch "$RAW_TARGET"
fi
echo "[ce-net-browser | neon] Resolved ${RAW_TARGET} -> ${URL}"
