#!/usr/bin/env bash
# [neon] author: neon — Idempotent Dark Observatory Desktop Applier for startxfce4 & OTA
# Transforms BOTH fresh installs AND already-installed laptops cleanly:
#   - Installs CE-Observatory GTK3 + Xfwm4 dark theme configs into user ~/.config
#   - Configures dark #070807 top bar & floating bottom dock (Browser, Terminal, VS Code,
#     ce.comms, Qwen4 AI, Market, Emberwild Games)
#   - Sets 1920x1080 planetary wallpaper + hides stock Home/Filesystem/Trash clutter
#   - Creates 6 trusted 1-click Desktop shortcuts in ~/Desktop/:
#       1. Qwen 4 AI Chat
#       2. ce.comms
#       3. Emberwild & Games
#       4. Google Chrome
#       5. VS Code
#       6. Terminal
#   - Applies 1920x1080 default resolution (if supported) + crisp 96 DPI + live XFCE reload!
#
# Usage:
#   ce-apply-observatory-desktop [--all-users] [--user <name>] [--force] [--quiet]
set -uo pipefail

ASSET_ROOT="${CE_OBSERVATORY_ASSETS:-/usr/local/share/ce-os/observatory-desktop}"
WALLPAPER="/usr/share/backgrounds/ce-os/ce-os-observatory-planetary.png"
APP_DIR="/usr/share/applications"
STAMP_VERSION="observatory-desktop-v2-2026.12.16"

ALL_USERS=0
TARGET_USER=""
FORCE=0
QUIET=0

while [ $# -gt 0 ]; do
  case "$1" in
    --all-users) ALL_USERS=1; shift ;;
    --user)      TARGET_USER="${2:-}"; shift 2 ;;
    --force)     FORCE=1; shift ;;
    --quiet)     QUIET=1; shift ;;
    -h|--help)
      echo "Usage: $0 [--all-users] [--user <name>] [--force] [--quiet]"
      exit 0
      ;;
    *) shift ;;
  esac
done

log() {
  [ "$QUIET" -eq 1 ] && return 0
  echo "[ce-apply-observatory-desktop | neon] $*"
}

mark_trusted_desktop() {
  local f="$1"
  chmod 0755 "$f" 2>/dev/null || true
  if command -v gio >/dev/null 2>&1; then
    gio set -t string "$f" metadata::trusted true 2>/dev/null || true
    if command -v sha256sum >/dev/null 2>&1; then
      local sum
      sum="$(sha256sum "$f" | awk '{print $1}')"
      gio set -t string "$f" metadata::xfce-exe-checksum "$sum" 2>/dev/null || true
    fi
  fi
}

apply_for_home() {
  local home_dir="$1"
  local owner_spec="${2:-}"
  [ -d "$home_dir" ] || return 0

  local cfg="${home_dir}/.config"
  local stamp="${cfg}/ce-os/observatory-desktop.version"
  if [ "$FORCE" -eq 0 ] && [ -r "$stamp" ] && [ "$(cat "$stamp" 2>/dev/null)" = "$STAMP_VERSION" ]; then
    # Even when already stamped, refresh display 1080p if live X11 is present
    if [ -n "${DISPLAY:-}" ] && [ "$home_dir" = "${HOME:-}" ]; then
      [ -x /usr/local/bin/ce-set-display-1080p ] && /usr/local/bin/ce-set-display-1080p || true
    fi
    return 0
  fi

  mkdir -p \
    "${cfg}/ce-os" \
    "${cfg}/gtk-3.0" \
    "${cfg}/xfce4/xfconf/xfce-perchannel-xml" \
    "${cfg}/xfce4/panel" \
    "${cfg}/xfce4/terminal" \
    "${home_dir}/Desktop"

  # 1. GTK3 Dark Observatory CSS + settings.ini
  if [ -r "${ASSET_ROOT}/theme/gtk-3.0/settings.ini" ]; then
    cp -f "${ASSET_ROOT}/theme/gtk-3.0/settings.ini" "${cfg}/gtk-3.0/settings.ini"
  fi
  cat > "${cfg}/gtk-3.0/gtk.css" <<'EOF'
/* [neon] CE-Observatory user GTK3 overlay (kept synced by ce-apply-observatory-desktop) */
@import url("/usr/share/themes/CE-Observatory/gtk-3.0/gtk.css");
EOF

  # 2. XFCE4 xfconf channel XMLs (xsettings, xfwm4, xfce4-panel, xfce4-desktop, xfce4-notifyd)
  if [ -d "${ASSET_ROOT}/xfce4/xfconf" ]; then
    cp -f "${ASSET_ROOT}/xfce4/xfconf/"*.xml "${cfg}/xfce4/xfconf/xfce-perchannel-xml/" 2>/dev/null || true
  fi

  # 3. Whisker menu rc + Dark Observatory terminalrc
  if [ -r "${ASSET_ROOT}/xfce4/whiskermenu-1.rc" ]; then
    cp -f "${ASSET_ROOT}/xfce4/whiskermenu-1.rc" "${cfg}/xfce4/panel/whiskermenu-1.rc"
  fi
  if [ -r "${ASSET_ROOT}/xfce4/terminal/terminalrc" ]; then
    cp -f "${ASSET_ROOT}/xfce4/terminal/terminalrc" "${cfg}/xfce4/terminal/terminalrc"
  fi

  # 4. Populate bottom dock panel launcher directories (launcher-11..17)
  local -a DOCK_SPECS=(
    "11:ce-obs-browser.desktop"
    "12:ce-obs-terminal.desktop"
    "13:ce-obs-vscode.desktop"
    "14:ce-obs-comms.desktop"
    "15:ce-obs-qwen4.desktop"
    "16:ce-obs-market.desktop"
    "17:ce-obs-games.desktop"
  )
  local spec pid fname src
  for spec in "${DOCK_SPECS[@]}"; do
    pid="${spec%%:*}"
    fname="${spec#*:}"
    mkdir -p "${cfg}/xfce4/panel/launcher-${pid}"
    rm -f "${cfg}/xfce4/panel/launcher-${pid}/"*.desktop
    src="${APP_DIR}/${fname}"
    [ -r "$src" ] || src="${ASSET_ROOT}/applications/${fname}"
    if [ -r "$src" ]; then
      cp -f "$src" "${cfg}/xfce4/panel/launcher-${pid}/${fname}"
      chmod 0644 "${cfg}/xfce4/panel/launcher-${pid}/${fname}"
    fi
  done

  # 5. Create 6 trusted 1-click Desktop shortcuts in ~/Desktop/
  local -a DESK_SPECS=(
    "ce-obs-qwen4.desktop:Qwen-4-AI-Chat.desktop"
    "ce-obs-comms.desktop:ce-comms.desktop"
    "ce-obs-games.desktop:Emberwild-Games.desktop"
    "ce-obs-chrome.desktop:Google-Chrome.desktop"
    "ce-obs-vscode.desktop:VS-Code.desktop"
    "ce-obs-terminal.desktop:Terminal.desktop"
  )
  local dname dst
  for spec in "${DESK_SPECS[@]}"; do
    fname="${spec%%:*}"
    dname="${spec#*:}"
    src="${APP_DIR}/${fname}"
    [ -r "$src" ] || src="${ASSET_ROOT}/applications/${fname}"
    dst="${home_dir}/Desktop/${dname}"
    if [ -r "$src" ]; then
      cp -f "$src" "$dst"
      mark_trusted_desktop "$dst"
    fi
  done

  printf '%s\n' "$STAMP_VERSION" > "$stamp"

  if [ -n "$owner_spec" ] && [ "$(id -u)" -eq 0 ]; then
    chown -R "$owner_spec" "${cfg}/ce-os" "${cfg}/gtk-3.0" "${cfg}/xfce4" "${home_dir}/Desktop" 2>/dev/null || true
  fi
  log "Applied Dark Observatory XFCE4 desktop to ${home_dir}"
}

apply_live_x11() {
  [ -n "${DISPLAY:-}" ] || return 0

  # Refresh icon cache if writable
  if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -w /usr/share/icons/hicolor ]; then
    gtk-update-icon-cache -f -q /usr/share/icons/hicolor 2>/dev/null || true
  fi

  # 1. Set 1920x1080 default resolution (if supported) + crisp 96 DPI
  if [ -x /usr/local/bin/ce-set-display-1080p ]; then
    /usr/local/bin/ce-set-display-1080p || true
  fi

  # 2. Live xfconf-query updates (so an ALREADY running startxfce4 transforms with zero reboot!)
  if command -v xfconf-query >/dev/null 2>&1 && [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    xfconf-query -c xsettings -p /Net/ThemeName -n -t string -s "CE-Observatory" 2>/dev/null || true
    xfconf-query -c xsettings -p /Net/IconThemeName -n -t string -s "Adwaita" 2>/dev/null || true
    xfconf-query -c xsettings -p /Gtk/FontName -n -t string -s "Noto Sans 10" 2>/dev/null || true
    xfconf-query -c xsettings -p /Gtk/MonospaceFontName -n -t string -s "Noto Sans Mono 10" 2>/dev/null || true
    xfconf-query -c xfwm4 -p /general/theme -n -t string -s "CE-Observatory" 2>/dev/null || true
    xfconf-query -c xfwm4 -p /general/show_frame_shadow -n -t bool -s false 2>/dev/null || true
    xfconf-query -c xfwm4 -p /general/show_dock_shadow -n -t bool -s false 2>/dev/null || true
    xfconf-query -c xfce4-desktop -p /desktop-icons/style -n -t int -s 2 2>/dev/null || true
    xfconf-query -c xfce4-desktop -p /desktop-icons/single-click -n -t bool -s true 2>/dev/null || true
    xfconf-query -c xfce4-desktop -p /desktop-icons/icon-size -n -t uint -s 56 2>/dev/null || true
    xfconf-query -c xfce4-desktop -p /desktop-icons/file-icons/show-home -n -t bool -s false 2>/dev/null || true
    xfconf-query -c xfce4-desktop -p /desktop-icons/file-icons/show-filesystem -n -t bool -s false 2>/dev/null || true
    xfconf-query -c xfce4-desktop -p /desktop-icons/file-icons/show-trash -n -t bool -s false 2>/dev/null || true
    xfconf-query -c xfce4-desktop -p /desktop-icons/file-icons/show-removable -n -t bool -s false 2>/dev/null || true

    # Apply planetary wallpaper to EVERY existing monitor property + every connected xrandr output
    if [ -r "$WALLPAPER" ]; then
      local prop
      for prop in $(xfconf-query -c xfce4-desktop -l 2>/dev/null | grep -E 'last-image$' || true); do
        xfconf-query -c xfce4-desktop -p "$prop" -s "$WALLPAPER" 2>/dev/null || true
      done
      if command -v xrandr >/dev/null 2>&1; then
        local out
        for out in $(xrandr --query 2>/dev/null | awk '/ connected/{print $1}'); do
          xfconf-query -c xfce4-desktop -p "/backdrop/screen0/monitor${out}/workspace0/last-image" -n -t string -s "$WALLPAPER" 2>/dev/null || true
          xfconf-query -c xfce4-desktop -p "/backdrop/screen0/monitor${out}/workspace0/image-style" -n -t int -s 5 2>/dev/null || true
        done
      fi
    fi

    # Reload panel & desktop cleanly if running
    pgrep -u "$(id -u)" -x xfdesktop >/dev/null 2>&1 && xfdesktop --reload 2>/dev/null || true
    if pgrep -u "$(id -u)" -x xfce4-panel >/dev/null 2>&1; then
      xfce4-panel --restart >/dev/null 2>&1 &
    fi
  fi
}

if [ "$ALL_USERS" -eq 1 ]; then
  [ -d /etc/skel ] && apply_for_home "/etc/skel" ""
  for uhome in /home/*; do
    [ -d "$uhome" ] || continue
    uname="$(basename "$uhome")"
    if id "$uname" >/dev/null 2>&1; then
      apply_for_home "$uhome" "${uname}:${uname}"
    else
      apply_for_home "$uhome" ""
    fi
  done
  exit 0
fi

if [ -n "$TARGET_USER" ]; then
  uhome="$(eval echo "~${TARGET_USER}")"
  apply_for_home "$uhome" "${TARGET_USER}:${TARGET_USER}"
  exit 0
fi

apply_for_home "${HOME:-/root}" ""
apply_live_x11
exit 0
