#!/usr/bin/env bash
# [neon] ce-theme — Canonical OS Light/Dark Theme Switcher for ce-os (Default: Light / CE-Daylight)
# Synchronizes XFCE4 (GTK3, xfwm4, panel, notifyd, terminal, wallpaper) AND all native Rust apps
# (ce-ops, ce-chat / Kindly, ce-market-app, ce-market web UI) via ~/.config/ce-os/theme.json.
#
# Usage:
#   ce-theme [get | json | set light | set dark | toggle]
set -euo pipefail

CFG_DIR="${CE_OS_CONFIG_DIR:-${HOME:-/root}/.config/ce-os}"
THEME_FILE="${CFG_DIR}/theme.json"
SYS_THEME_FILE="/etc/ce-os/theme.json"
WALL_LIGHT="/usr/share/backgrounds/ce-os/ce-os-daylight-planetary.png"
WALL_DARK="/usr/share/backgrounds/ce-os/ce-os-observatory-planetary.png"

read_mode() {
  local f=""
  if [ -r "$THEME_FILE" ]; then
    f="$THEME_FILE"
  elif [ -r "$SYS_THEME_FILE" ]; then
    f="$SYS_THEME_FILE"
  fi
  if [ -n "$f" ]; then
    if grep -Eqi '"mode"[[:space:]]*:[[:space:]]*"dark"' "$f"; then
      printf 'dark'
      return 0
    fi
  fi
  printf 'light'
}

write_mode() {
  local mode="$1"
  local gtk_theme="CE-Daylight"
  local prefer_dark="0"
  local panel_dark="false"
  local wall="$WALL_LIGHT"
  if [ "$mode" = "dark" ]; then
    gtk_theme="CE-Observatory"
    prefer_dark="1"
    panel_dark="true"
    wall="$WALL_DARK"
  fi

  mkdir -p \
    "$CFG_DIR" \
    "${HOME:-/root}/.config/cosmic/com.system76.CosmicTheme.Mode/v1" \
    "${HOME:-/root}/.config/cosmic/com.system76.CosmicBg/v1" \
    "${HOME:-/root}/.config/gtk-3.0"
  local is_dark="false"
  local color_scheme="prefer-light"
  if [ "$mode" = "dark" ]; then
    is_dark="true"
    color_scheme="prefer-dark"
  fi
  local now
  now="$(date -u +%s)"
  local tmp="${THEME_FILE}.tmp.$$"
  cat >"$tmp" <<EOF
{
  "schema": "ce-os/theme@1",
  "mode": "${mode}",
  "desktop": "cosmic",
  "cosmic_is_dark": ${is_dark},
  "color_scheme": "${color_scheme}",
  "gtk_theme": "${gtk_theme}",
  "xfwm_theme": "${gtk_theme}",
  "updated_unix": ${now}
}
EOF
  mv -f "$tmp" "$THEME_FILE"

  # Update native System76 COSMIC Light/Dark mode + wallpaper (instant Wayland COSMIC & iced theme sync!)
  printf '%s\n' "$is_dark" > "${HOME:-/root}/.config/cosmic/com.system76.CosmicTheme.Mode/v1/is_dark"
  cat > "${HOME:-/root}/.config/cosmic/com.system76.CosmicBg/v1/all" <<EOF
(
    output: "all",
    source: Path("${wall}"),
    filter_by_theme: false,
    rotation_frequency: 0,
    filter_method: Lanczos,
    scaling_mode: Zoom,
    sampling_method: Alphanumeric,
)
EOF
  if command -v gsettings >/dev/null 2>&1; then
    gsettings set org.gnome.desktop.interface color-scheme "$color_scheme" 2>/dev/null || true
    gsettings set org.gnome.desktop.interface gtk-theme "$gtk_theme" 2>/dev/null || true
  fi

  # Update GTK3 user settings.ini
  local gtk_ini="${HOME:-/root}/.config/gtk-3.0/settings.ini"
  if [ -f "$gtk_ini" ]; then
    sed -i \
      -e "s|^gtk-theme-name=.*|gtk-theme-name=${gtk_theme}|" \
      -e "s|^gtk-application-prefer-dark-theme=.*|gtk-application-prefer-dark-theme=${prefer_dark}|" \
      "$gtk_ini" 2>/dev/null || true
  else
    cat >"$gtk_ini" <<EOF
[Settings]
gtk-theme-name=${gtk_theme}
gtk-icon-theme-name=CE-Observatory
gtk-application-prefer-dark-theme=${prefer_dark}
gtk-font-name=Noto Sans 10
gtk-cursor-theme-name=Adwaita
gtk-cursor-theme-size=24
gtk-xft-antialias=1
gtk-xft-hinting=1
gtk-xft-hintstyle=hintslight
gtk-xft-rgba=rgb
gtk-enable-animations=0
gtk-decoration-layout=menu:minimize,maximize,close
EOF
  fi

  # Update user panel CSS override to match active mode
  local gtk_css="${HOME:-/root}/.config/gtk-3.0/gtk.css"
  if [ "$mode" = "dark" ]; then
    cat >"$gtk_css" <<'EOF'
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
    cat >"$gtk_css" <<'EOF'
/* ce-os Daylight Light Theme user CSS overrides */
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

  # Update legacy xfce4-terminal palette ONLY if an xfce4 terminal config directory already exists
  local termrc="${HOME:-/root}/.config/xfce4/terminal/terminalrc"
  if [ -d "${HOME:-/root}/.config/xfce4/terminal" ]; then
    if [ "$mode" = "dark" ]; then
      cat >"$termrc" <<'EOF'
[Configuration]
FontName=DejaVu Sans Mono 10
ColorForeground=#f2f3ef
ColorBackground=#070807
ColorCursor=#f5a524
ColorBold=#ffffff
ColorSelectionBackground=#3d2c10
ColorSelection=#f2f3ef
MiscMenubarDefault=FALSE
MiscBordersDefault=TRUE
EOF
    else
      cat >"$termrc" <<'EOF'
[Configuration]
FontName=DejaVu Sans Mono 10
ColorForeground=#141915
ColorBackground=#fafbf9
ColorCursor=#c47608
ColorBold=#0b0f0c
ColorSelectionBackground=#fde8be
ColorSelection=#141915
MiscMenubarDefault=FALSE
MiscBordersDefault=TRUE
EOF
    fi
  fi

  # Apply live to running XFCE session when DISPLAY + DBUS are active
  if [ -n "${DISPLAY:-}" ] && command -v xfconf-query >/dev/null 2>&1; then
    xfconf-query -c xsettings -p /Net/ThemeName -n -t string -s "$gtk_theme" 2>/dev/null || true
    xfconf-query -c xfwm4 -p /general/theme -n -t string -s "$gtk_theme" 2>/dev/null || true
    xfconf-query -c xfce4-notifyd -p /theme -n -t string -s "$gtk_theme" 2>/dev/null || true
    xfconf-query -c xfce4-panel -p /panels/dark-mode -n -t bool -s "$panel_dark" 2>/dev/null || true
    if [ -r "$wall" ]; then
      for prop in $(xfconf-query -c xfce4-desktop -l 2>/dev/null | grep 'last-image$' || true); do
        xfconf-query -c xfce4-desktop -p "$prop" -n -t string -s "$wall" 2>/dev/null || true
      done
    fi
    command -v xfce4-panel >/dev/null 2>&1 && xfce4-panel -r >/dev/null 2>&1 &
  fi
}

cmd="${1:-get}"
case "$cmd" in
  get)
    read_mode
    echo ""
    ;;
  json)
    m="$(read_mode)"
    t="CE-Daylight"
    [ "$m" = "dark" ] && t="CE-Observatory"
    printf '{"schema":"ce-os/theme@1","mode":"%s","gtk_theme":"%s","xfwm_theme":"%s"}\n' "$m" "$t" "$t"
    ;;
  set)
    arg="${2:-}"
    case "$arg" in
      light|dark)
        write_mode "$arg"
        echo "$arg"
        ;;
      *)
        echo "usage: ce-theme set <light|dark>" >&2
        exit 2
        ;;
    esac
    ;;
  toggle)
    cur="$(read_mode)"
    if [ "$cur" = "dark" ]; then
      write_mode "light"
      echo "light"
    else
      write_mode "dark"
      echo "dark"
    fi
    ;;
  *)
    echo "usage: ce-theme [get | json | set <light|dark> | toggle]" >&2
    exit 2
    ;;
esac
