#!/usr/bin/env bash
# [neon] ce-cosmic-apply — Apply Pure Rust System76 COSMIC Desktop Config for a User
# Enforces:
#   - Auto-tiling grid enabled globally with native drag-reorder (zero wmctrl polling hacks!)
#   - App Library Launchpad pinned on bottom dock + top bar with Bluetooth/Network/Power/Time
#   - Native Light Theme default (CE-Daylight) synced with ~/.config/ce-os/theme.json (toggleable to Dark)
#   - ZERO desktop icons (cleans ~/Desktop/*.desktop and disables COSMIC desktop icons)
set -euo pipefail

TARGET_USER=""
HOME_OVERRIDE=""
MODE_OVERRIDE=""

while [ $# -gt 0 ]; do
  case "$1" in
    --user) TARGET_USER="${2:?missing user}"; shift 2 ;;
    --home) HOME_OVERRIDE="${2:?missing home}"; shift 2 ;;
    --theme) MODE_OVERRIDE="${2:?missing light|dark}"; shift 2 ;;
    -h|--help)
      echo "Usage: $0 [--user <name>] [--home <dir>] [--theme light|dark]"
      exit 0
      ;;
    *) shift ;;
  esac
done

if [ -n "$HOME_OVERRIDE" ]; then
  USER_HOME="$HOME_OVERRIDE"
elif [ -n "$TARGET_USER" ] && command -v getent >/dev/null 2>&1; then
  USER_HOME="$(getent passwd "$TARGET_USER" 2>/dev/null | cut -d: -f6 || true)"
  USER_HOME="${USER_HOME:-${HOME:-/root}}"
else
  USER_HOME="${HOME:-/root}"
fi

CFG="${USER_HOME}/.config"
COSMIC="${CFG}/cosmic"
CE_CFG="${CFG}/ce-os"

# Determine Light (default) vs Dark mode
THEME_MODE="light"
if [ -n "$MODE_OVERRIDE" ]; then
  THEME_MODE="$MODE_OVERRIDE"
elif [ -r "${CE_CFG}/theme.json" ] && grep -Eqi '"mode"[[:space:]]*:[[:space:]]*"dark"' "${CE_CFG}/theme.json"; then
  THEME_MODE="dark"
elif [ -r "${COSMIC}/com.system76.CosmicTheme.Mode/v1/is_dark" ] && grep -qi 'true' "${COSMIC}/com.system76.CosmicTheme.Mode/v1/is_dark"; then
  THEME_MODE="dark"
fi

IS_DARK="false"
WALL="/usr/share/backgrounds/ce-os/ce-os-daylight-planetary.png"
GTK_THEME="CE-Daylight"
COLOR_SCHEME="prefer-light"
if [ "$THEME_MODE" = "dark" ]; then
  IS_DARK="true"
  WALL="/usr/share/backgrounds/ce-os/ce-os-observatory-planetary.png"
  GTK_THEME="CE-Observatory"
  COLOR_SCHEME="prefer-dark"
fi

mkdir -p \
  "${CE_CFG}" \
  "${COSMIC}/com.system76.CosmicComp/v1" \
  "${COSMIC}/com.system76.CosmicTheme.Mode/v1" \
  "${COSMIC}/com.system76.CosmicTheme.Light/v1" \
  "${COSMIC}/com.system76.CosmicTheme.Dark/v1" \
  "${COSMIC}/com.system76.CosmicBg/v1" \
  "${COSMIC}/com.system76.CosmicPanel/v1" \
  "${COSMIC}/com.system76.CosmicPanel.Panel/v1" \
  "${COSMIC}/com.system76.CosmicPanel.Dock/v1" \
  "${COSMIC}/com.system76.CosmicAppList/v1" \
  "${COSMIC}/com.system76.CosmicFiles/v1"

# 1. Pure Rust Wayland auto-tiling grid with native drag-reorder (replaces XFCE + wmctrl hacks!)
cat > "${COSMIC}/com.system76.CosmicComp/v1/autotile" <<'EOF'
true
EOF
cat > "${COSMIC}/com.system76.CosmicComp/v1/autotile_behavior" <<'EOF'
Global
EOF
cat > "${COSMIC}/com.system76.CosmicComp/v1/active_hint" <<'EOF'
true
EOF
cat > "${COSMIC}/com.system76.CosmicComp/v1/focus_follows_cursor" <<'EOF'
false
EOF
cat > "${COSMIC}/com.system76.CosmicComp/v1/workspaces" <<'EOF'
(
    workspace_mode: Global,
    workspace_layout: Horizontal,
)
EOF

# 2. Native Light/Dark OS Theme Switcher (Default: Light / CE-Daylight)
printf '%s\n' "$IS_DARK" > "${COSMIC}/com.system76.CosmicTheme.Mode/v1/is_dark"
printf 'false\n' > "${COSMIC}/com.system76.CosmicTheme.Mode/v1/auto_switch"
cat > "${COSMIC}/com.system76.CosmicTheme.Light/v1/accent" <<'EOF'
(red: 0.769, green: 0.463, blue: 0.031)
EOF
cat > "${COSMIC}/com.system76.CosmicTheme.Dark/v1/accent" <<'EOF'
(red: 0.961, green: 0.647, blue: 0.141)
EOF
cat > "${COSMIC}/com.system76.CosmicTheme.Light/v1/gaps" <<'EOF'
(4, 8)
EOF
cat > "${COSMIC}/com.system76.CosmicTheme.Dark/v1/gaps" <<'EOF'
(4, 8)
EOF
cat > "${COSMIC}/com.system76.CosmicTheme.Light/v1/active_hint" <<'EOF'
2
EOF
cat > "${COSMIC}/com.system76.CosmicTheme.Dark/v1/active_hint" <<'EOF'
2
EOF

# 3. Wallpaper (synced with Light/Dark theme)
cat > "${COSMIC}/com.system76.CosmicBg/v1/all" <<EOF
(
    output: "all",
    source: Path("${WALL}"),
    filter_by_theme: false,
    rotation_frequency: 0,
    filter_method: Lanczos,
    scaling_mode: Zoom,
    sampling_method: Alphanumeric,
)
EOF

# 4. COSMIC Top Bar + Floating Bottom Dock with App Library Launchpad
cat > "${COSMIC}/com.system76.CosmicPanel/v1/entries" <<'EOF'
[
    "Panel",
    "Dock",
]
EOF

cat > "${COSMIC}/com.system76.CosmicPanel.Panel/v1/anchor" <<'EOF'
Top
EOF
cat > "${COSMIC}/com.system76.CosmicPanel.Panel/v1/expand_to_edges" <<'EOF'
true
EOF
cat > "${COSMIC}/com.system76.CosmicPanel.Panel/v1/plugins_left" <<'EOF'
Some([
    "com.system76.CosmicPanelWorkspacesButton",
    "com.system76.CosmicPanelAppButton",
])
EOF
cat > "${COSMIC}/com.system76.CosmicPanel.Panel/v1/plugins_center" <<'EOF'
Some([
    "com.system76.CosmicAppletTime",
])
EOF
cat > "${COSMIC}/com.system76.CosmicPanel.Panel/v1/plugins_right" <<'EOF'
Some([
    "com.system76.CosmicAppletTiling",
    "com.system76.CosmicAppletStatusArea",
    "com.system76.CosmicAppletNetwork",
    "com.system76.CosmicAppletBluetooth",
    "com.system76.CosmicAppletAudio",
    "com.system76.CosmicAppletBattery",
    "com.system76.CosmicAppletPower",
])
EOF

cat > "${COSMIC}/com.system76.CosmicPanel.Dock/v1/anchor" <<'EOF'
Bottom
EOF
cat > "${COSMIC}/com.system76.CosmicPanel.Dock/v1/expand_to_edges" <<'EOF'
false
EOF
cat > "${COSMIC}/com.system76.CosmicPanel.Dock/v1/plugins_center" <<'EOF'
Some([
    "com.system76.CosmicPanelLauncherButton",
    "com.system76.CosmicPanelAppButton",
    "com.system76.CosmicAppList",
])
EOF

# 5. Pinned Native iced Rust Apps (Windows-11 centered dock: Start/Launchpad + AI OpenClaw first!)
cat > "${COSMIC}/com.system76.CosmicAppList/v1/favorites" <<'EOF'
[
    "ce-launchpad",
    "ce-ai-openclaw",
    "ce-ops",
    "ce-chat",
    "ce-market-app",
    "ce-browser-rust",
    "ce-cloud-personal",
    "ce-rust-farm",
    "ce-waydroid",
    "cosmic-term",
    "ce-obs-theme",
]
EOF

# 6. ZERO desktop icons (clean pure COSMIC desktop!)
cat > "${COSMIC}/com.system76.CosmicFiles/v1/desktop" <<'EOF'
(
    show_content: false,
    show_mounted_drives: false,
    show_trash: false,
)
EOF
if [ -d "${USER_HOME}/Desktop" ]; then
  rm -f "${USER_HOME}/Desktop/"*.desktop 2>/dev/null || true
fi

# 7. Keep ~/.config/ce-os/theme.json in lockstep with COSMIC Mode
NOW_UNIX="$(date -u +%s)"
TMP_T="${CE_CFG}/theme.json.tmp.$$"
cat > "${TMP_T}" <<EOF
{
  "schema": "ce-os/theme@1",
  "mode": "${THEME_MODE}",
  "desktop": "cosmic",
  "cosmic_is_dark": ${IS_DARK},
  "color_scheme": "${COLOR_SCHEME}",
  "gtk_theme": "${GTK_THEME}",
  "xfwm_theme": "${GTK_THEME}",
  "updated_unix": ${NOW_UNIX}
}
EOF
mv -f "${TMP_T}" "${CE_CFG}/theme.json"

# Fix ownership if run as root for a real user
if [ "$(id -u)" -eq 0 ] && [ -n "$TARGET_USER" ] && id "$TARGET_USER" >/dev/null 2>&1; then
  chown -R "${TARGET_USER}:${TARGET_USER}" "${COSMIC}" "${CE_CFG}" 2>/dev/null || true
fi
