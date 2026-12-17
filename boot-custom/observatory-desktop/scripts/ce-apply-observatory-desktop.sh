#!/usr/bin/env bash
# [neon] author: neon — Idempotent Dark Observatory Desktop Applier for startxfce4 & OTA
# Transforms BOTH fresh installs AND already-installed laptops cleanly:
#   - Installs CE-Observatory GTK3 + Xfwm4 dark theme & CE-Observatory icon theme configs
#   - Configures dark #070807 top bar (with guaranteed ce-os menu button) & floating bottom dock
#   - Picks best installed sans/monospace font (zero double-spaced VTE kerning bugs!)
#   - Sets 1920x1080 planetary wallpaper + hides stock Home/Filesystem/Trash clutter
#   - Creates 6 trusted 1-click Desktop shortcuts in ~/Desktop/ (non-truncating names)
#   - Applies 1920x1080 default resolution (if supported) + crisp 96 DPI + clean live XFCE reload!
#
# Usage:
#   ce-apply-observatory-desktop [--all-users] [--user <name>] [--force] [--quiet]
set -uo pipefail

ASSET_ROOT="${CE_OBSERVATORY_ASSETS:-/usr/local/share/ce-os/observatory-desktop}"
WALLPAPER_LIGHT="/usr/share/backgrounds/ce-os/ce-os-daylight-planetary.png"
WALLPAPER_DARK="/usr/share/backgrounds/ce-os/ce-os-observatory-planetary.png"
WALLPAPER="$WALLPAPER_LIGHT"
APP_DIR="/usr/share/applications"
STAMP_VERSION="observatory-desktop-v5-light-default-2026.12.17"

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
  echo "[ce-apply-observatory-desktop] $*"
}

# Pick best actually-installed font family so GTK/VTE never falls back to broken kerning
pick_font() {
  local fallback="$1"
  shift
  if command -v fc-list >/dev/null 2>&1; then
    local installed
    installed="$(fc-list : family 2>/dev/null || true)"
    local cand
    for cand in "$@"; do
      if printf '%s\n' "$installed" | grep -Fxiq "$cand"; then
        printf '%s' "$cand"
        return 0
      fi
    done
  fi
  printf '%s' "$fallback"
}

SANS_FONT="$(pick_font "Noto Sans" "Geist" "Inter" "Noto Sans" "DejaVu Sans")"
MONO_FONT="$(pick_font "DejaVu Sans Mono" "JetBrains Mono" "Geist Mono" "DejaVu Sans Mono")"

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

  # Guard against stale poison settings.ini inside theme dir if writable
  [ -w /usr/share/themes/CE-Observatory/gtk-3.0/settings.ini ] && rm -f /usr/share/themes/CE-Observatory/gtk-3.0/settings.ini 2>/dev/null || true

  local cfg="${home_dir}/.config"
  local stamp="${cfg}/ce-os/observatory-desktop.version"
  if [ "$FORCE" -eq 0 ] && [ -r "$stamp" ] && [ "$(cat "$stamp" 2>/dev/null)" = "$STAMP_VERSION" ]; then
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
    "${home_dir}/.local/share/applications" \
    "${home_dir}/Desktop"

  # Hide stock "About Xfce" from the ce-os Applications Menu
  cat > "${home_dir}/.local/share/applications/xfce4-about.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=About Xfce
Hidden=true
NoDisplay=true
EOF

  # 1. Theme mode (Light CE-Daylight default; honors ~/.config/ce-os/theme.json if user chose dark)
  local theme_mode="light"
  if [ -r "${cfg}/ce-os/theme.json" ] && grep -Eqi '"mode"[[:space:]]*:[[:space:]]*"dark"' "${cfg}/ce-os/theme.json"; then
    theme_mode="dark"
  fi
  local gtk_theme="CE-Daylight"
  local theme_src="${ASSET_ROOT}/theme-light"
  if [ "$theme_mode" = "dark" ]; then
    gtk_theme="CE-Observatory"
    theme_src="${ASSET_ROOT}/theme"
  fi
  if [ ! -f "${cfg}/ce-os/theme.json" ]; then
    cat > "${cfg}/ce-os/theme.json" <<EOF
{
  "schema": "ce-os/theme@1",
  "mode": "${theme_mode}",
  "gtk_theme": "${gtk_theme}",
  "xfwm_theme": "${gtk_theme}",
  "updated_unix": $(date -u +%s)
}
EOF
  fi
  if [ -r "${theme_src}/gtk-3.0/settings.ini" ]; then
    sed "s|^gtk-font-name=.*|gtk-font-name=${SANS_FONT} 10|" \
      "${theme_src}/gtk-3.0/settings.ini" > "${cfg}/gtk-3.0/settings.ini"
  fi
  if [ "$theme_mode" = "dark" ]; then
    cat > "${cfg}/gtk-3.0/gtk.css" <<'EOF'
/* ce-os Dark Observatory user CSS overrides */
.xfce4-panel.background {
  background-color: rgba(10, 12, 10, 0.96);
  border: 1px solid rgba(245, 165, 36, 0.34);
  box-shadow: inset 0 1px 0 rgba(245, 165, 36, 0.55);
}
.xfce4-panel.background button { padding: 0 6px; min-width: 0; min-height: 0; }
.xfce4-panel.background #applicationmenu-button,
.xfce4-panel.background #whiskermenu-button {
  background-color: #141614;
  border: 1px solid rgba(245, 165, 36, 0.65);
  color: #f5a524;
  font-weight: 700;
  padding: 0 9px;
  margin: 2px 6px 2px 4px;
}
EOF
  else
    cat > "${cfg}/gtk-3.0/gtk.css" <<'EOF'
/* ce-os Daylight Light Theme user CSS overrides (default) */
.xfce4-panel.background {
  background-color: rgba(250, 251, 249, 0.97);
  border: 1px solid rgba(20, 25, 21, 0.14);
  box-shadow: inset 0 -1px 0 rgba(196, 118, 8, 0.35);
  color: #141915;
}
.xfce4-panel.background button { padding: 0 6px; min-width: 0; min-height: 0; color: #141915; }
.xfce4-panel.background #applicationmenu-button,
.xfce4-panel.background #whiskermenu-button {
  background-color: #ffffff;
  border: 1px solid rgba(196, 118, 8, 0.55);
  color: #b46906;
  font-weight: 700;
  padding: 0 9px;
  margin: 2px 6px 2px 4px;
}
EOF
  fi

  # 2. XFCE4 xfconf channel XMLs (xsettings, xfwm4, xfce4-panel, xfce4-desktop, xfce4-notifyd)
  if [ -d "${ASSET_ROOT}/xfce4/xfconf" ]; then
    cp -f "${ASSET_ROOT}/xfce4/xfconf/"*.xml "${cfg}/xfce4/xfconf/xfce-perchannel-xml/" 2>/dev/null || true
    # Inject best installed fonts into xsettings, xfwm4, and panel clock
    sed -i "s|value=\"Noto Sans 10\"|value=\"${SANS_FONT} 10\"|g" \
      "${cfg}/xfce4/xfconf/xfce-perchannel-xml/xsettings.xml" 2>/dev/null || true
    sed -i "s|value=\"DejaVu Sans Mono 10\"|value=\"${MONO_FONT} 10\"|g" \
      "${cfg}/xfce4/xfconf/xfce-perchannel-xml/xsettings.xml" 2>/dev/null || true
    sed -i "s|value=\"Noto Sans Bold 9\"|value=\"${SANS_FONT} Bold 9\"|g" \
      "${cfg}/xfce4/xfconf/xfce-perchannel-xml/xfwm4.xml" 2>/dev/null || true
    sed -i "s|value=\"DejaVu Sans Mono Bold 9\"|value=\"${MONO_FONT} Bold 9\"|g" \
      "${cfg}/xfce4/xfconf/xfce-perchannel-xml/xfce4-panel.xml" 2>/dev/null || true
  fi

  # 3. Whisker menu rc + Dark Observatory terminalrc (with verified installed monospace font!)
  if [ -r "${ASSET_ROOT}/xfce4/whiskermenu-1.rc" ]; then
    cp -f "${ASSET_ROOT}/xfce4/whiskermenu-1.rc" "${cfg}/xfce4/panel/whiskermenu-1.rc"
  fi
  if [ -r "${ASSET_ROOT}/xfce4/terminal/terminalrc" ]; then
    sed "s|^FontName=.*|FontName=${MONO_FONT} 10|" \
      "${ASSET_ROOT}/xfce4/terminal/terminalrc" > "${cfg}/xfce4/terminal/terminalrc"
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
    "ce-obs-qwen4.desktop:Qwen-4-AI.desktop"
    "ce-obs-comms.desktop:ce-comms.desktop"
    "ce-obs-games.desktop:Emberwild.desktop"
    "ce-obs-chrome.desktop:Google-Chrome.desktop"
    "ce-obs-vscode.desktop:VS-Code.desktop"
    "ce-obs-terminal.desktop:Terminal.desktop"
  )
  # Clean old truncated shortcut filenames if upgrading from v2
  rm -f "${home_dir}/Desktop/Qwen-4-AI-Chat.desktop" "${home_dir}/Desktop/Emberwild-Games.desktop" 2>/dev/null || true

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
  log "Applied Dark Observatory XFCE4 desktop (${SANS_FONT} / ${MONO_FONT}) to ${home_dir}"
}

apply_live_x11() {
  [ -n "${DISPLAY:-}" ] || return 0

  # Refresh icon caches if writable
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    [ -w /usr/share/icons/CE-Observatory ] && gtk-update-icon-cache -f -q /usr/share/icons/CE-Observatory 2>/dev/null || true
    [ -w /usr/share/icons/hicolor ] && gtk-update-icon-cache -f -q /usr/share/icons/hicolor 2>/dev/null || true
  fi

  # 1. Set 1920x1080 default resolution (if supported) + crisp 96 DPI
  if [ -x /usr/local/bin/ce-set-display-1080p ]; then
    /usr/local/bin/ce-set-display-1080p || true
  fi

  # 2. Live xfconf-query updates (transform an ALREADY running startxfce4 cleanly!)
  if command -v xfconf-query >/dev/null 2>&1 && [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    # Restart xfconfd briefly if running so newly copied panel/desktop XMLs aren't clobbered by stale cache
    if pgrep -u "$(id -u)" -x xfconfd >/dev/null 2>&1; then
      pkill -u "$(id -u)" -x xfconfd 2>/dev/null || true
      sleep 0.25
    fi

    local live_mode="light"
    local live_theme="CE-Daylight"
    local live_panel_dark="false"
    WALLPAPER="$WALLPAPER_LIGHT"
    if [ -r "${HOME:-/root}/.config/ce-os/theme.json" ] && grep -Eqi '"mode"[[:space:]]*:[[:space:]]*"dark"' "${HOME:-/root}/.config/ce-os/theme.json"; then
      live_mode="dark"
      live_theme="CE-Observatory"
      live_panel_dark="true"
      WALLPAPER="$WALLPAPER_DARK"
    fi
    xfconf-query -c xsettings -p /Net/ThemeName -n -t string -s "$live_theme" 2>/dev/null || true
    xfconf-query -c xsettings -p /Net/IconThemeName -n -t string -s "CE-Observatory" 2>/dev/null || true
    xfconf-query -c xsettings -p /Gtk/FontName -n -t string -s "${SANS_FONT} 10" 2>/dev/null || true
    xfconf-query -c xsettings -p /Gtk/MonospaceFontName -n -t string -s "${MONO_FONT} 10" 2>/dev/null || true
    xfconf-query -c xfwm4 -p /general/theme -n -t string -s "$live_theme" 2>/dev/null || true
    xfconf-query -c xfce4-notifyd -p /theme -n -t string -s "$live_theme" 2>/dev/null || true
    xfconf-query -c xfce4-panel -p /panels/dark-mode -n -t bool -s "$live_panel_dark" 2>/dev/null || true
    xfconf-query -c xfwm4 -p /general/title_font -n -t string -s "${SANS_FONT} Bold 9" 2>/dev/null || true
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

    # Reload panel, wm, and desktop cleanly if running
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
