#!/usr/bin/env bash
# [neon] author: neon — Fullscreen Dark Observatory X11/LightDM Shell Kiosk for ce-os
# Runs cleanly on top of base Debian Live Xorg + LightDM autologin with ZERO XFCE panels,
# ZERO desktop icons, ZERO stock Debian blue, and ZERO hardcoded ports!
# - Paints solid #070807 Dark Observatory ground immediately
# - Starts standalone xfwm4 purely for fullscreen window management (never xfce4-panel/xfdesktop)
# - Resolves emergent ce-market ephemeral endpoint via cell.registry (starting user fallback if needed)
# - Opens Dark Observatory UI (with ?mode=install banner when ceinstall=1 is on /proc/cmdline)
# - Falls back to native Python3 GTK3+Cairo Dark Observatory window if no browser binary is present
set -uo pipefail

export CE_OS_SKIN="${CE_OS_SKIN:-foreman-observatory}"
export MOZ_USE_XINPUT2=1

LOG_FILE="/tmp/ce-os-x11-kiosk-${USER:-live}.log"
exec >>"$LOG_FILE" 2>&1
echo "[ce-os-x11-kiosk | neon] starting on DISPLAY=${DISPLAY:-:0} skin=${CE_OS_SKIN} at $(date -u +%FT%TZ)"

# 1. Immediate Dark Observatory #070807 stage background + disable screen blanking
command -v xsetroot >/dev/null 2>&1 && xsetroot -solid "#070807" || true
command -v xset >/dev/null 2>&1 && { xset s off; xset -dpms; xset s noblank; } || true

# 2. Run lightweight window manager ONLY (zero xfce4-panel, zero xfdesktop!)
if command -v xfwm4 >/dev/null 2>&1; then
  xfwm4 --compositor=off --replace >/dev/null 2>&1 &
  sleep 0.4
fi

# 3. Resolve emergent ce-market endpoint (zero hardcoded ports)
SYS_REG_DIR="${CE_CELL_REGISTRY_DIR:-/run/ce-os/cell-registry}"
USR_REG_DIR="${HOME:-/tmp}/.local/state/ce-os/cell-registry"
USR_DATA_DIR="${HOME:-/tmp}/.local/share/ce-os/market"
mkdir -p "$USR_REG_DIR" "$USR_DATA_DIR"

resolve_market_url() {
  local reg_dir ep
  for reg_dir in "$SYS_REG_DIR" "$USR_REG_DIR"; do
    if [ -x /usr/local/bin/ce-market ]; then
      ep="$(/usr/local/bin/ce-market --resolve ui.market --registry-dir "$reg_dir" 2>/dev/null || true)"
      if [ -n "$ep" ]; then
        printf '%s' "$ep"
        return 0
      fi
    fi
    if [ -r "${reg_dir}/ui.market.cell.json" ]; then
      ep="$(sed -n 's/.*"endpoint"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "${reg_dir}/ui.market.cell.json" | head -n1)"
      if [ -n "$ep" ]; then
        printf '%s' "$ep"
        return 0
      fi
    fi
  done
  return 1
}

URL=""
for _ in 1 2 3 4 5 6; do
  URL="$(resolve_market_url || true)"
  [ -n "$URL" ] && break
  sleep 0.5
done

# Start user-scoped ephemeral ce-market fallback if system ce-market.service isn't up yet
if [ -z "$URL" ] && [ -x /usr/local/bin/ce-market ]; then
  echo "[ce-os-x11-kiosk | neon] starting user-scoped ephemeral ce-market ..."
  /usr/local/bin/ce-market --bind 127.0.0.1:0 --data-dir "$USR_DATA_DIR" --registry-dir "$USR_REG_DIR" \
    >/tmp/ce-market-user.log 2>&1 &
  for _ in $(seq 1 20); do
    URL="$(resolve_market_url || true)"
    [ -n "$URL" ] && break
    sleep 0.25
  done
fi

# Check kernel cmdline for ceinstall=1 / ce.mode=install
INSTALL_MODE=0
if [ -r /proc/cmdline ] && grep -Eq '(^| )(ceinstall=1|ce\.mode=install)( |$)' /proc/cmdline; then
  INSTALL_MODE=1
fi

if [ -n "$URL" ]; then
  if [ "$INSTALL_MODE" -eq 1 ]; then
    TARGET_URL="${URL}/?mode=install"
  else
    TARGET_URL="${URL}/?view=home"
  fi
else
  TARGET_URL=""
fi

echo "[ce-os-x11-kiosk | neon] resolved TARGET_URL=${TARGET_URL:-<none>} install_mode=${INSTALL_MODE}"

# 3b. Prefer pure-Rust iced native apps over low-FPS HTML browser wrappers!
if [ "$INSTALL_MODE" -eq 0 ] && [ -x /usr/local/bin/ce-ops ]; then
  echo "[ce-os-x11-kiosk | neon] launching native iced Rust apps (ce-ops, ce-chat, ce-market-app; zero HTML wrapper)"
  [ -x /usr/local/bin/ce-chat ] && /usr/local/bin/ce-chat >/dev/null 2>&1 &
  [ -x /usr/local/bin/ce-market-app ] && /usr/local/bin/ce-market-app >/dev/null 2>&1 &
  exec /usr/local/bin/ce-ops
fi

# 4. Fallback fullscreen browser kiosk ONLY for installer mode when native iced binaries are absent
launch_browser_kiosk() {
  local url="$1"
  if [ -z "$url" ]; then
    return 1
  fi
  if command -v chromium >/dev/null 2>&1 || command -v chromium-browser >/dev/null 2>&1; then
    local cbin
    cbin="$(command -v chromium || command -v chromium-browser)"
    "$cbin" --kiosk --no-first-run --disable-infobars --disable-session-crashed-bubble --app="$url"
    return $?
  fi
  if command -v firefox-esr >/dev/null 2>&1 || command -v firefox >/dev/null 2>&1; then
    local fbin prof
    fbin="$(command -v firefox-esr || command -v firefox)"
    prof="${HOME:-/tmp}/.cache/ce-os-firefox-kiosk"
    mkdir -p "$prof"
    cat > "${prof}/user.js" <<'EOF'
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("browser.aboutwelcome.enabled", false);
user_pref("datareporting.policy.firstRunURL", "");
user_pref("toolkit.telemetry.reportingpolicy.firstRun", false);
user_pref("browser.sessionstore.resume_from_crash", false);
user_pref("browser.tabs.warnOnClose", false);
user_pref("ui.systemUsesDarkTheme", 1);
user_pref("layout.css.prefers-color-scheme.content-override", 0);
user_pref("browser.display.background_color", "#070807");
EOF
    "$fbin" --kiosk --no-remote --profile "$prof" "$url"
    return $?
  fi
  return 1
}

# 5. Native Python3 GTK3+Cairo Dark Observatory fallback (guaranteed graphical UI on Debian Live!)
launch_gtk_fallback() {
  python3 - "$TARGET_URL" "$INSTALL_MODE" <<'PY'
import os, subprocess, sys
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk

url = sys.argv[1] if len(sys.argv) > 1 else ""
install_mode = (sys.argv[2] == "1") if len(sys.argv) > 2 else False

css = b"""
window, box { background-color: #070807; color: #f2f3ef; font-family: monospace; }
.card { background-color: #0d0f0d; border: 1px solid rgba(255,255,255,0.12); border-radius: 3px; padding: 18px; }
.title { color: #f5a524; font-size: 22px; font-weight: bold; }
.live { color: #9bd16b; font-size: 13px; }
.muted { color: #8a8f87; font-size: 13px; }
button { background-color: #141614; color: #f2f3ef; border: 1px solid #f5a524; border-radius: 2px; padding: 10px 16px; }
"""
provider = Gtk.CssProvider()
provider.load_from_data(css)
Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)

win = Gtk.Window(title="ce-net / foreman observatory")
win.fullscreen()
win.connect("destroy", Gtk.main_quit)

root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=14)
root.set_margin_top(36); root.set_margin_bottom(36); root.set_margin_start(48); root.set_margin_end(48)

hdr = Gtk.Label(label="ce-net / foreman / observatory.")
hdr.get_style_context().add_class("title")
hdr.set_xalign(0)
root.pack_start(hdr, False, False, 0)

sub = Gtk.Label(label=f"DARK OBSERVATORY GRAPHICAL SHELL  |  CE://MARKET: {url or 'EMERGENT DISCOVERY'}  |  INSTALL MODE: {'ON' if install_mode else 'LIVE'}")
sub.get_style_context().add_class("live")
sub.set_xalign(0)
root.pack_start(sub, False, False, 0)

row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12)
if os.path.exists("/usr/bin/calamares"):
    b_ins = Gtk.Button(label="INSTALL CE-OS TO LAPTOP")
    b_ins.connect("clicked", lambda *_: subprocess.Popen(["pkexec", "/usr/bin/calamares"]))
    row.pack_start(b_ins, False, False, 0)
b_term = Gtk.Button(label="OPEN CE-OS CONSOLE")
b_term.connect("clicked", lambda *_: subprocess.Popen(["xfce4-terminal"]))
row.pack_start(b_term, False, False, 0)
root.pack_start(row, False, False, 0)

win.add(root)
win.show_all()
Gtk.main()
PY
}

# Keep graphical Dark Observatory alive (restart once if browser exits unexpectedly; fallback to GTK)
if ! launch_browser_kiosk "$TARGET_URL"; then
  echo "[ce-os-x11-kiosk | neon] browser kiosk exited or unavailable — launching GTK3 Dark Observatory fallback"
  launch_gtk_fallback
fi
