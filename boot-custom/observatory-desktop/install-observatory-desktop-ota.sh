#!/usr/bin/env bash
# [neon] author: neon — Install Dark Observatory XFCE4 Desktop into a target rootfs OR live installed laptop
# Used by BOTH:
#   1. boot-custom/bake-custom-os-layer.sh --root <staging-rootfs>  (fresh installs / SquashFS)
#   2. OTA / live laptop upgrade: sudo ./install-observatory-desktop-ota.sh [--root /]
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TARGET_ROOT=""

while [ $# -gt 0 ]; do
  case "$1" in
    --root) TARGET_ROOT="${2:?missing path for --root}"; shift 2 ;;
    -h|--help)
      echo "Usage: $0 [--root <target-rootfs>]"
      exit 0
      ;;
    *) echo "[install-observatory-desktop-ota] unknown arg: $1" >&2; exit 1 ;;
  esac
done

R="${TARGET_ROOT}"

mkdir -p \
  "${R}/usr/local/bin" \
  "${R}/usr/local/share/ce-os/observatory-desktop/theme/gtk-3.0" \
  "${R}/usr/local/share/ce-os/observatory-desktop/theme-light/gtk-3.0" \
  "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/xfconf" \
  "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/terminal" \
  "${R}/usr/local/share/ce-os/observatory-desktop/applications" \
  "${R}/usr/share/backgrounds/ce-os" \
  "${R}/usr/share/themes/CE-Observatory/gtk-3.0" \
  "${R}/usr/share/themes/CE-Observatory/xfce-notify-4.0" \
  "${R}/usr/share/themes/CE-Observatory/xfwm4" \
  "${R}/usr/share/themes/CE-Daylight/gtk-3.0" \
  "${R}/usr/share/themes/CE-Daylight/xfce-notify-4.0" \
  "${R}/usr/share/themes/CE-Daylight/xfwm4" \
  "${R}/usr/share/icons/CE-Observatory/scalable/apps" \
  "${R}/usr/share/icons/CE-Observatory/scalable/places" \
  "${R}/usr/share/icons/CE-Observatory/scalable/devices" \
  "${R}/usr/share/icons/hicolor/scalable/apps" \
  "${R}/usr/share/applications" \
  "${R}/etc/xdg/xfce4/xfconf/xfce-perchannel-xml" \
  "${R}/etc/xdg/autostart" \
  "${R}/etc/ce-os" \
  "${R}/etc/polkit-1/rules.d" \
  "${R}/etc/sudoers.d" \
  "${R}/etc/profile.d" \
  "${R}/etc/environment.d" \
  "${R}/etc/skel/.config/gtk-3.0" \
  "${R}/etc/skel/.config/xfce4/xfconf/xfce-perchannel-xml" \
  "${R}/etc/skel/.config/xfce4/panel" \
  "${R}/etc/skel/.config/xfce4/terminal" \
  "${R}/etc/skel/Desktop"

# 1. Planetary 1920x1080 wallpapers (Light CE-Daylight default + Dark CE-Observatory switcher)
install -m 0644 "${SCRIPT_DIR}/wallpaper/ce-os-observatory-planetary.png" \
  "${R}/usr/share/backgrounds/ce-os/ce-os-observatory-planetary.png"
if [ -r "${SCRIPT_DIR}/wallpaper/ce-os-daylight-planetary.png" ]; then
  install -m 0644 "${SCRIPT_DIR}/wallpaper/ce-os-daylight-planetary.png" \
    "${R}/usr/share/backgrounds/ce-os/ce-os-daylight-planetary.png"
fi

# 2. Custom CE-Observatory (Dark) + CE-Daylight (Light Default) GTK3 + Xfwm4 themes
# CRITICAL: NEVER place settings.ini inside /usr/share/themes/<theme>/gtk-3.0/!
rm -f "${R}/usr/share/themes/CE-Observatory/gtk-3.0/settings.ini" \
      "${R}/usr/share/themes/CE-Daylight/gtk-3.0/settings.ini"
install -m 0644 "${SCRIPT_DIR}/theme/index.theme" "${R}/usr/share/themes/CE-Observatory/index.theme"
install -m 0644 "${SCRIPT_DIR}/theme/gtk-3.0/gtk.css" "${R}/usr/share/themes/CE-Observatory/gtk-3.0/gtk.css"
if [ -r "${SCRIPT_DIR}/theme/xfce-notify-4.0/gtk.css" ]; then
  install -m 0644 "${SCRIPT_DIR}/theme/xfce-notify-4.0/gtk.css" "${R}/usr/share/themes/CE-Observatory/xfce-notify-4.0/gtk.css"
fi
install -m 0644 "${SCRIPT_DIR}/theme/xfwm4/themerc" "${R}/usr/share/themes/CE-Observatory/xfwm4/themerc"
cp -f "${SCRIPT_DIR}/theme/xfwm4/"*.xpm "${R}/usr/share/themes/CE-Observatory/xfwm4/"
chmod 0644 "${R}/usr/share/themes/CE-Observatory/xfwm4/"*.xpm

if [ -d "${SCRIPT_DIR}/theme-light" ]; then
  install -m 0644 "${SCRIPT_DIR}/theme-light/index.theme" "${R}/usr/share/themes/CE-Daylight/index.theme"
  install -m 0644 "${SCRIPT_DIR}/theme-light/gtk-3.0/gtk.css" "${R}/usr/share/themes/CE-Daylight/gtk-3.0/gtk.css"
  if [ -r "${SCRIPT_DIR}/theme-light/xfce-notify-4.0/gtk.css" ]; then
    install -m 0644 "${SCRIPT_DIR}/theme-light/xfce-notify-4.0/gtk.css" "${R}/usr/share/themes/CE-Daylight/xfce-notify-4.0/gtk.css"
  fi
  install -m 0644 "${SCRIPT_DIR}/theme-light/xfwm4/themerc" "${R}/usr/share/themes/CE-Daylight/xfwm4/themerc"
  cp -f "${SCRIPT_DIR}/theme-light/xfwm4/"*.xpm "${R}/usr/share/themes/CE-Daylight/xfwm4/"
  chmod 0644 "${R}/usr/share/themes/CE-Daylight/xfwm4/"*.xpm
fi

# 3. Custom Dark Observatory Icon Theme (replaces stock blue Adwaita folders) + hicolor SVGs
if [ -d "${SCRIPT_DIR}/icon-theme/CE-Observatory" ]; then
  cp -a "${SCRIPT_DIR}/icon-theme/CE-Observatory/." "${R}/usr/share/icons/CE-Observatory/"
  chmod -R a+rX "${R}/usr/share/icons/CE-Observatory"
fi
cp -f "${SCRIPT_DIR}/icons/"*.svg "${R}/usr/share/icons/hicolor/scalable/apps/"
chmod 0644 "${R}/usr/share/icons/hicolor/scalable/apps/ce-obs-"*.svg

# 4. System-wide .desktop launchers + hide stock "About Xfce" entry + assets mirror
cp -f "${SCRIPT_DIR}/applications/"*.desktop "${R}/usr/share/applications/"
chmod 0644 "${R}/usr/share/applications/ce-obs-"*.desktop
cat > "${R}/usr/share/applications/xfce4-about.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=About Xfce
Hidden=true
NoDisplay=true
EOF
cp -f "${SCRIPT_DIR}/applications/"*.desktop "${R}/usr/local/share/ce-os/observatory-desktop/applications/"
install -m 0644 "${SCRIPT_DIR}/theme/gtk-3.0/settings.ini" "${R}/usr/local/share/ce-os/observatory-desktop/theme/gtk-3.0/settings.ini"
if [ -r "${SCRIPT_DIR}/theme-light/gtk-3.0/settings.ini" ]; then
  install -m 0644 "${SCRIPT_DIR}/theme-light/gtk-3.0/settings.ini" "${R}/usr/local/share/ce-os/observatory-desktop/theme-light/gtk-3.0/settings.ini"
fi
cp -f "${SCRIPT_DIR}/xfce4/xfconf/"*.xml "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/xfconf/"
install -m 0644 "${SCRIPT_DIR}/xfce4/whiskermenu-1.rc" "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/whiskermenu-1.rc"
install -m 0644 "${SCRIPT_DIR}/xfce4/terminal/terminalrc" "${R}/usr/local/share/ce-os/observatory-desktop/xfce4/terminal/terminalrc"

# 5. System-wide XDG XFCE4 defaults
cp -f "${SCRIPT_DIR}/xfce4/xfconf/"*.xml "${R}/etc/xdg/xfce4/xfconf/xfce-perchannel-xml/"
chmod 0644 "${R}/etc/xdg/xfce4/xfconf/xfce-perchannel-xml/"*.xml

# 6. Hardware Mesa / Vulkan GPU acceleration + 4K HiDPI environment (zero software-only overrides)
install -m 0644 "${SCRIPT_DIR}/scripts/ce-os-gpu-profile.sh" "${R}/etc/profile.d/ce-os-gpu.sh"
install -m 0644 "${SCRIPT_DIR}/scripts/ce-os-hidpi-profile.sh" "${R}/etc/profile.d/ce-os-hidpi.sh"
install -m 0644 "${SCRIPT_DIR}/scripts/ce-os-gpu-env.conf" "${R}/etc/environment.d/60-ce-os-gpu.conf"

# 7. Wrapper scripts in /usr/local/bin
install -m 0755 "${SCRIPT_DIR}/scripts/ce-gpu-run.sh" "${R}/usr/local/bin/ce-gpu-run"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-set-display-1080p.sh" "${R}/usr/local/bin/ce-set-display-1080p"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-workspace-launch.sh" "${R}/usr/local/bin/ce-workspace-launch"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-ws-place.py" "${R}/usr/local/bin/ce-ws-place.py"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-qwen4.sh" "${R}/usr/local/bin/ce-launch-qwen4"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-comms.sh" "${R}/usr/local/bin/ce-launch-comms"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-games.sh" "${R}/usr/local/bin/ce-launch-games"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-chrome.sh" "${R}/usr/local/bin/ce-launch-chrome"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-vscode.sh" "${R}/usr/local/bin/ce-launch-vscode"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-launch-terminal.sh" "${R}/usr/local/bin/ce-launch-terminal"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-apply-observatory-desktop.sh" "${R}/usr/local/bin/ce-apply-observatory-desktop"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-theme.sh" "${R}/usr/local/bin/ce-theme"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-approve.sh" "${R}/usr/local/bin/ce-approve"
install -m 0755 "${SCRIPT_DIR}/scripts/ce-auth-policy.sh" "${R}/usr/local/bin/ce-auth-policy"

# 7a. Default OS theme policy (Light / CE-Daylight default, live-switchable to Dark via ce-theme)
if [ ! -f "${R}/etc/ce-os/theme.json" ]; then
  cat > "${R}/etc/ce-os/theme.json" <<'EOF'
{
  "schema": "ce-os/theme@1",
  "mode": "light",
  "gtk_theme": "CE-Daylight",
  "xfwm_theme": "CE-Daylight"
}
EOF
  chmod 0644 "${R}/etc/ce-os/theme.json"
fi

# 7b. Passwordless auto-login + 1-Click Approval Button Auth Policy (strictly optional password)
if [ ! -f "${R}/etc/ce-os/auth-policy.json" ] && [ -r "${SCRIPT_DIR}/auth/auth-policy.json" ]; then
  install -m 0644 "${SCRIPT_DIR}/auth/auth-policy.json" "${R}/etc/ce-os/auth-policy.json"
fi
if [ -r "${SCRIPT_DIR}/auth/49-ce-os-approval.rules" ]; then
  install -m 0644 "${SCRIPT_DIR}/auth/49-ce-os-approval.rules" "${R}/etc/polkit-1/rules.d/49-ce-os-approval.rules"
fi
if [ -r "${SCRIPT_DIR}/auth/90-ce-os-approval.sudoers" ]; then
  # Only install passwordless sudoers when policy is not explicitly set to password_required=true
  if ! grep -q '"password_required"[[:space:]]*:[[:space:]]*true' "${R}/etc/ce-os/auth-policy.json" 2>/dev/null; then
    install -m 0440 "${SCRIPT_DIR}/auth/90-ce-os-approval.sudoers" "${R}/etc/sudoers.d/90-ce-os-approval"
  fi
fi

# 8. XDG Autostart (transforms startxfce4 automatically on first login & sets 1920x1080 every login)
cat > "${R}/etc/xdg/autostart/ce-observatory-desktop.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=ce-os Dark Observatory Desktop
Comment=Applies Dark Observatory XFCE4 theme, dock, planetary wallpaper, 6 1-click shortcuts, and 1920x1080 display settings
Exec=/usr/local/bin/ce-apply-observatory-desktop --quiet
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
EOF

cat > "${R}/etc/xdg/autostart/ce-set-display-1080p.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=ce-os Display & 4K HiDPI Configuration
Comment=Sets 1920x1080 if supported or automatic 2x 4K HiDPI scaling (WindowScalingFactor=2, cursor=40, GDK/QT/Chrome 2x)
Exec=/usr/local/bin/ce-set-display-1080p
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
EOF

cat > "${R}/etc/xdg/autostart/ce-workspace-launch.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=ce-os Native iced Workspace Apps
Comment=Launches native Rust iced apps (ce-ops, ce-chat Kindly, ce-market-app) into System76 COSMIC auto-tiling grid
Exec=/usr/local/bin/ce-workspace-launch
X-GNOME-Autostart-enabled=true
EOF

# Remove stale legacy welcome browser autostart to match SquashFS (prevents duplicate browser launch!)
rm -f "${R}/etc/xdg/autostart/ce-net-browser-welcome.desktop"

# 9. Pre-populate /etc/skel (for all newly created users on fresh installs)
CE_OBSERVATORY_ASSETS="${R}/usr/local/share/ce-os/observatory-desktop" \
  HOME="${R}/etc/skel" \
  "${SCRIPT_DIR}/scripts/ce-apply-observatory-desktop.sh" --force --quiet

# 9b. Full SquashFS <-> OTA parity: install ALL bundled zero-touch scripts, ce-ota binary,
#     systemd units + .wants symlinks, LightDM autologin configs, and default.target!
PARENT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

# Install bundled static-pie ce-ota binary (matching target arch or offline --root staging)
if [ -x "${PARENT_DIR}/bin/linux-x86_64/ce-ota" ]; then
  if [ -n "$R" ] || [ "$(uname -m)" = "x86_64" ]; then
    install -m 0755 "${PARENT_DIR}/bin/linux-x86_64/ce-ota" "${R}/usr/local/bin/ce-ota"
  fi
fi

# Install ALL bundled zero-touch scripts (full parity with SquashFS)
for pair in \
  "ce-net-browser.sh:ce-net-browser" \
  "ce-wifi-autoconnect.sh:ce-wifi-autoconnect" \
  "ce-deploy.sh:ce-deploy" \
  "ce-cell-launch.sh:ce-cell-launch" \
  "ce-desktop-always.sh:ce-desktop-always" \
  "ce-wifi-roam.sh:ce-wifi-roam" \
  "ce-usb-bg-install.sh:ce-usb-bg-install"; do
  src_name="${pair%%:*}"
  dst_name="${pair#*:}"
  if [ -r "${PARENT_DIR}/zero-touch/${src_name}" ]; then
    install -m 0755 "${PARENT_DIR}/zero-touch/${src_name}" "${R}/usr/local/bin/${dst_name}"
  fi
done

mkdir -p \
  "${R}/etc/systemd/system/graphical.target.wants" \
  "${R}/etc/systemd/system/multi-user.target.wants" \
  "${R}/etc/systemd/system/timers.target.wants" \
  "${R}/etc/lightdm/lightdm.conf.d" \
  "${R}/var/lib/lightdm/data" \
  "${R}/etc/ce-os/ota"
chmod 0750 "${R}/var/lib/lightdm/data" 2>/dev/null || true

if [ -r "${PARENT_DIR}/zero-touch/ce-desktop-always.service" ]; then
  install -m 0644 "${PARENT_DIR}/zero-touch/ce-desktop-always.service" "${R}/etc/systemd/system/ce-desktop-always.service"
  ln -sfn /etc/systemd/system/ce-desktop-always.service "${R}/etc/systemd/system/graphical.target.wants/ce-desktop-always.service"
  ln -sfn /etc/systemd/system/ce-desktop-always.service "${R}/etc/systemd/system/multi-user.target.wants/ce-desktop-always.service"
fi
if [ -r "${PARENT_DIR}/zero-touch/ce-wifi-roam.timer" ]; then
  [ -r "${PARENT_DIR}/zero-touch/ce-wifi-roam.service" ] && install -m 0644 "${PARENT_DIR}/zero-touch/ce-wifi-roam.service" "${R}/etc/systemd/system/ce-wifi-roam.service"
  install -m 0644 "${PARENT_DIR}/zero-touch/ce-wifi-roam.timer" "${R}/etc/systemd/system/ce-wifi-roam.timer"
  ln -sfn /etc/systemd/system/ce-wifi-roam.timer "${R}/etc/systemd/system/timers.target.wants/ce-wifi-roam.timer"
fi
if [ -r "${PARENT_DIR}/zero-touch/ce-usb-bg-install.service" ]; then
  install -m 0644 "${PARENT_DIR}/zero-touch/ce-usb-bg-install.service" "${R}/etc/systemd/system/ce-usb-bg-install.service"
  ln -sfn /etc/systemd/system/ce-usb-bg-install.service "${R}/etc/systemd/system/multi-user.target.wants/ce-usb-bg-install.service"
fi
# Device heartbeat, cloud publisher, Bluetooth Wi-Fi sharing + tether, opencode/pi/skills & Chrome/Firefox PAC parity (OTA == SquashFS)
[ -r "${PARENT_DIR}/zero-touch/ce-device-heartbeat.sh" ] && install -m 0755 "${PARENT_DIR}/zero-touch/ce-device-heartbeat.sh" "${R}/usr/local/bin/ce-device-heartbeat"
[ -r "${PARENT_DIR}/zero-touch/ce-publish-cloud.sh" ] && install -m 0755 "${PARENT_DIR}/zero-touch/ce-publish-cloud.sh" "${R}/usr/local/bin/ce-publish-cloud"
[ -r "${PARENT_DIR}/zero-touch/ce-bt-proxy.sh" ] && install -m 0644 "${PARENT_DIR}/zero-touch/ce-bt-proxy.sh" "${R}/etc/profile.d/ce-bt-proxy.sh"
if [ -r "${PARENT_DIR}/zero-touch/pi-system-prompt.md" ]; then
  install -m 0644 "${PARENT_DIR}/zero-touch/pi-system-prompt.md" "${R}/etc/ce-os/pi-system-prompt.md"
  mkdir -p "${R}/etc/skel/.pi/agent"
  install -m 0644 "${PARENT_DIR}/zero-touch/pi-system-prompt.md" "${R}/etc/skel/.pi/agent/APPEND_SYSTEM.md"
fi
if [ -d "${PARENT_DIR}/opencode" ]; then
  mkdir -p "${R}/etc/ce-os/opencode" "${R}/etc/skel/.config/opencode"
  cp -a "${PARENT_DIR}/opencode/." "${R}/etc/ce-os/opencode/"
  [ -r "${PARENT_DIR}/opencode/opencode-ce-os.json" ] && install -m 0644 "${PARENT_DIR}/opencode/opencode-ce-os.json" "${R}/etc/ce-os/opencode/opencode.json"
  [ -r "${PARENT_DIR}/opencode/opencode-ce-os.json" ] && install -m 0644 "${PARENT_DIR}/opencode/opencode-ce-os.json" "${R}/etc/skel/.config/opencode/opencode.json"
  [ -r "${PARENT_DIR}/opencode/ce-kindly-tmux.sh" ] && install -m 0755 "${PARENT_DIR}/opencode/ce-kindly-tmux.sh" "${R}/usr/local/bin/ce-kindly-tmux"
fi
if [ -d "${PARENT_DIR}/skills" ]; then
  mkdir -p "${R}/usr/local/share/ce-os/skills" "${R}/etc/skel/.agents/skills"
  cp -a "${PARENT_DIR}/skills/." "${R}/usr/local/share/ce-os/skills/"
  cp -a "${PARENT_DIR}/skills/." "${R}/etc/skel/.agents/skills/"
fi
for bname in ce-bt-tether ce-bt-mesh ce-resolve ce-market; do
  [ -x "${PARENT_DIR}/bin/linux-x86_64/${bname}" ] && install -m 0755 "${PARENT_DIR}/bin/linux-x86_64/${bname}" "${R}/usr/local/bin/${bname}"
done
if [ -r "${PARENT_DIR}/zero-touch/ce-device-heartbeat.timer" ]; then
  [ -r "${PARENT_DIR}/zero-touch/ce-device-heartbeat.service" ] && install -m 0644 "${PARENT_DIR}/zero-touch/ce-device-heartbeat.service" "${R}/etc/systemd/system/ce-device-heartbeat.service"
  install -m 0644 "${PARENT_DIR}/zero-touch/ce-device-heartbeat.timer" "${R}/etc/systemd/system/ce-device-heartbeat.timer"
  ln -sfn /etc/systemd/system/ce-device-heartbeat.timer "${R}/etc/systemd/system/timers.target.wants/ce-device-heartbeat.timer"
fi
if [ -r "${PARENT_DIR}/bt-tether/ce-bt-tether.service" ]; then
  install -m 0644 "${PARENT_DIR}/bt-tether/ce-bt-tether.service" "${R}/etc/systemd/system/ce-bt-tether.service"
  ln -sfn /etc/systemd/system/ce-bt-tether.service "${R}/etc/systemd/system/multi-user.target.wants/ce-bt-tether.service"
fi
cat > "${R}/etc/systemd/system/ce-bt-mesh.service" <<'BTUNIT'
[Unit]
Description=ce-os ce-scale Bluetooth Mesh Transport & ce:// Site Host (ce://bt/mesh)
ConditionPathExists=/usr/local/bin/ce-bt-mesh
After=bluetooth.target network-online.target

[Service]
Type=simple
ExecStart=/usr/local/bin/ce-bt-mesh serve --bind 127.0.0.1:0
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
BTUNIT
ln -sfn /etc/systemd/system/ce-bt-mesh.service "${R}/etc/systemd/system/multi-user.target.wants/ce-bt-mesh.service"
if [ -s "${PARENT_DIR}/ota/release-signer.pub" ] || [ -s "${PARENT_DIR}/out/ota-channel/release-signer.pub" ]; then
  PUB_SRC="${PARENT_DIR}/ota/release-signer.pub"
  [ -s "$PUB_SRC" ] || PUB_SRC="${PARENT_DIR}/out/ota-channel/release-signer.pub"
  REL_PK="$(tr -d ' \r\n' < "$PUB_SRC")"
  printf '{"schema":"ce-bt-trusted-peers/v1","pubkeys":["%s"]}\n' "$REL_PK" > "${R}/etc/ce-os/bt-trusted-peers.json"
  chmod 0644 "${R}/etc/ce-os/bt-trusted-peers.json"
fi
mkdir -p "${R}/etc/opt/chrome/policies/managed" "${R}/etc/chromium/policies/managed" "${R}/etc/firefox/policies" "${R}/usr/lib/firefox-esr/distribution"
cat > "${R}/etc/opt/chrome/policies/managed/ce-bt-tether-proxy.json" <<'EOF'
{
  "ProxyMode": "pac_script",
  "ProxyPacUrl": "http://127.0.0.1:8118/proxy.pac"
}
EOF
cp -f "${R}/etc/opt/chrome/policies/managed/ce-bt-tether-proxy.json" "${R}/etc/chromium/policies/managed/ce-bt-tether-proxy.json"
cat > "${R}/etc/firefox/policies/policies.json" <<'EOF'
{
  "policies": {
    "Proxy": {
      "Mode": "autoConfig",
      "AutoConfigURL": "http://127.0.0.1:8118/proxy.pac",
      "UseProxyForDNS": true
    }
  }
}
EOF
cp -f "${R}/etc/firefox/policies/policies.json" "${R}/usr/lib/firefox-esr/distribution/policies.json"
# Wire unified Windows-11 Light-Theme + real ce-net mark.svg logo + ce-ops-dashboard + 1080p/4K HiDPI convergence
if [ -d "${PARENT_DIR}/win11-unified" ]; then
  mkdir -p \
    "${R}/usr/local/bin" \
    "${R}/usr/local/share/ce-os" \
    "${R}/usr/share/pixmaps" \
    "${R}/usr/share/backgrounds" \
    "${R}/usr/share/applications" \
    "${R}/usr/share/icons/hicolor/scalable/apps" \
    "${R}/etc/xdg/autostart" \
    "${R}/etc/skel/.config/gtk-3.0"
  if [ -r "${PARENT_DIR}/win11-unified/ce-ops-dashboard" ]; then
    install -m 0755 "${PARENT_DIR}/win11-unified/ce-ops-dashboard" "${R}/usr/local/bin/ce-ops-dashboard"
    cat > "${R}/etc/systemd/system/ce-ops-dashboard.service" <<'UNIT'
[Unit]
Description=ce-os Unified Light-Theme Shell & Fleet Economy Backend (:19690)
ConditionPathExists=/usr/local/bin/ce-ops-dashboard
After=network.target

[Service]
Type=simple
ExecStart=/usr/bin/python3 /usr/local/bin/ce-ops-dashboard
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
UNIT
    ln -sfn /etc/systemd/system/ce-ops-dashboard.service "${R}/etc/systemd/system/multi-user.target.wants/ce-ops-dashboard.service"
  fi
  if [ -r "${PARENT_DIR}/win11-unified/apply-win11-unified.sh" ]; then
    install -m 0755 "${PARENT_DIR}/win11-unified/apply-win11-unified.sh" "${R}/usr/local/bin/ce-apply-win11-unified"
  fi
  if [ -r "${PARENT_DIR}/win11-unified/mark.svg" ]; then
    install -m 0644 "${PARENT_DIR}/win11-unified/mark.svg" "${R}/usr/share/pixmaps/ce-net-logo.svg"
    install -m 0644 "${PARENT_DIR}/win11-unified/mark.svg" "${R}/usr/share/icons/hicolor/scalable/apps/ce-net-logo.svg"
    install -m 0644 "${PARENT_DIR}/win11-unified/mark.svg" "${R}/usr/share/icons/hicolor/scalable/apps/ce-obs-menu.svg"
    install -m 0644 "${PARENT_DIR}/win11-unified/mark.svg" "${R}/usr/local/share/ce-os/mark.svg"
  fi
  cat > "${R}/usr/share/backgrounds/ce-os-win11-light.svg" <<'WP'
<svg xmlns="http://www.w3.org/2000/svg" width="1920" height="1080" viewBox="0 0 1920 1080">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#EEF4FB"/>
      <stop offset="50%" stop-color="#E4EEFA"/>
      <stop offset="100%" stop-color="#DCE8F8"/>
    </linearGradient>
    <radialGradient id="bloom1" cx="62%" cy="46%" r="42%">
      <stop offset="0%" stop-color="#60A5FA" stop-opacity="0.30"/>
      <stop offset="55%" stop-color="#38BDF8" stop-opacity="0.14"/>
      <stop offset="100%" stop-color="#38BDF8" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="bloom2" cx="35%" cy="62%" r="36%">
      <stop offset="0%" stop-color="#8B5CF6" stop-opacity="0.18"/>
      <stop offset="100%" stop-color="#8B5CF6" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="1920" height="1080" fill="url(#bg)"/>
  <rect width="1920" height="1080" fill="url(#bloom1)"/>
  <rect width="1920" height="1080" fill="url(#bloom2)"/>
  <g stroke="#2563EB" stroke-opacity="0.06" stroke-width="1">
    <path d="M0 180H1920M0 360H1920M0 540H1920M0 720H1920M0 900H1920"/>
    <path d="M320 0V1080M640 0V1080M960 0V1080M1280 0V1080M1600 0V1080"/>
  </g>
</svg>
WP
  # Install dedicated launchers for AI OpenClaw & Launchpad/AppStore (without clobbering compiled ELF binaries)
  if [ ! -e "${R}/usr/local/bin/ce-ai-openclaw" ] || head -c2 "${R}/usr/local/bin/ce-ai-openclaw" 2>/dev/null | grep -q '^#!'; then
    cat > "${R}/usr/local/bin/ce-ai-openclaw" <<'AIAPP'
#!/bin/bash
exec /usr/local/bin/ce-browser "http://127.0.0.1:19690/ai"
AIAPP
    chmod 0755 "${R}/usr/local/bin/ce-ai-openclaw"
  fi
  cat > "${R}/usr/local/bin/ce-launchpad-store" <<'STOREAPP'
#!/bin/bash
exec /usr/local/bin/ce-browser "http://127.0.0.1:19690/store"
STOREAPP
  chmod 0755 "${R}/usr/local/bin/ce-launchpad-store"
  cat > "${R}/usr/share/applications/ce-ai-openclaw.desktop" <<'D1'
[Desktop Entry]
Type=Application
Name=AI · OpenClaw
Comment=Local Qwen4 & Mesh AI with Instant M-Pesa QR Top-Up
Exec=/usr/local/bin/ce-ai-openclaw
Icon=/usr/share/pixmaps/ce-net-logo.svg
Categories=Network;Utility;
D1
  cat > "${R}/usr/share/applications/ce-launchpad-store.desktop" <<'D2'
[Desktop Entry]
Type=Application
Name=Launchpad & App Store
Comment=Familiar Open-Source Office, Design, Torrents & ce-net Apps
Exec=/usr/local/bin/ce-launchpad-store
Icon=/usr/share/pixmaps/ce-net-logo.svg
Categories=System;Utility;
D2
  # Exact 1080p/4K HiDPI + Light Theme + zero desktop icon clutter + real ce-net panel logo helper
  cat > "${R}/usr/local/bin/ce-hidpi-converge" <<'HIDPI'
#!/bin/bash
[ "${XDG_SESSION_TYPE:-}" = "wayland" ] && exit 0
export DISPLAY=${DISPLAY:-:0}
for i in 1 2 3 4 5; do xrandr --current >/dev/null 2>&1 && break; sleep 0.2; done
OUT=$(xrandr --current 2>/dev/null | awk '/ connected/{print $1; exit}')
if [ -n "$OUT" ] && xrandr --current 2>/dev/null | grep -q " 1920x1080 "; then
  xrandr --output "$OUT" --mode 1920x1080 --rate 60 >/dev/null 2>&1 || true
fi
W=$(xrandr --current 2>/dev/null | awk '/current /{print $8; exit}' | tr -d ',')
if [ "${W:-1920}" -ge 3000 ]; then
  DPI=196; PANEL_SZ=56; ICON_SZ=32; CUR_SZ=44
else
  DPI=104; PANEL_SZ=32; ICON_SZ=20; CUR_SZ=24
fi
cat > "${HOME:-/home/defab}/.Xresources" <<XR
Xft.dpi: $DPI
Xft.antialias: 1
Xft.hinting: 1
Xft.hintstyle: hintslight
Xft.rgba: rgb
Xcursor.size: $CUR_SZ
XR
xrdb -merge "${HOME:-/home/defab}/.Xresources" 2>/dev/null || true
xfconf-query -c xsettings -p /Gdk/WindowScalingFactor -n -t int -s 1 2>/dev/null || true
xfconf-query -c xsettings -p /Xft/DPI -n -t int -s "$DPI" 2>/dev/null || true
xfconf-query -c xsettings -p /Gtk/FontName -n -t string -s "Noto Sans 10" 2>/dev/null || true
xfconf-query -c xsettings -p /Gtk/MonospaceFontName -n -t string -s "DejaVu Sans Mono 10" 2>/dev/null || true
xfconf-query -c xsettings -p /Gtk/CursorThemeSize -n -t int -s "$CUR_SZ" 2>/dev/null || true
xfconf-query -c xsettings -p /Net/ThemeName -n -t string -s "Adwaita" 2>/dev/null || true
xfconf-query -c xfwm4 -p /general/theme -n -t string -s "Default" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /panels/dark-mode -n -t bool -s false 2>/dev/null || true
xfconf-query -c xfce4-panel -p /panels/panel-1/size -n -t int -s "$PANEL_SZ" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /panels/panel-1/icon-size -n -t int -s "$ICON_SZ" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /panels/panel-2/size -n -t int -s "$PANEL_SZ" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /panels/panel-2/icon-size -n -t int -s "$((ICON_SZ + 8))" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /plugins/plugin-1/button-icon -n -t string -s "/usr/share/pixmaps/ce-net-logo.svg" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /plugins/plugin-1/button-title -n -t string -s "ce-os" 2>/dev/null || true
xfconf-query -c xfce4-desktop -p /desktop-icons/style -n -t int -s 0 2>/dev/null || true
for prop in $(xfconf-query -c xfce4-desktop -l 2>/dev/null | grep 'last-image$'); do
  xfconf-query -c xfce4-desktop -p "$prop" -s "/usr/share/backgrounds/ce-os-win11-light.svg" 2>/dev/null || true
done
xfconf-query -c xfwm4 -p /general/workspace_count -n -t int -s 5 2>/dev/null || true
xfconf-query -c xfwm4 -p /general/workspace_names -n -t string -s "Ops" -t string -s "Dev" -t string -s "Comms" -t string -s "Mesh" -t string -s "AI" 2>/dev/null || true
HIDPI
  chmod 0755 "${R}/usr/local/bin/ce-hidpi-converge"
  cat > "${R}/etc/xdg/autostart/ce-hidpi-converge.desktop" <<'HDAUTO'
[Desktop Entry]
Type=Application
Name=ce-os HiDPI & Light Theme Convergence
Exec=/usr/local/bin/ce-hidpi-converge
OnlyShowIn=XFCE;
X-GNOME-Autostart-enabled=true
HDAUTO
  cat > "${R}/etc/skel/.config/gtk-3.0/gtk.css" <<'CSS'
.xfce4-panel {
  background-color: rgba(248, 250, 252, 0.96);
  color: #0B0E14;
  border-bottom: 1px solid #DCE3EE;
  border-top: 1px solid #DCE3EE;
}
.xfce4-panel button, .xfce4-panel label {
  color: #0B0E14;
  font-weight: 600;
}
.xfce4-panel button:checked, .xfce4-panel button:hover {
  background-color: #EFF6FF;
  color: #2563EB;
  border-radius: 6px;
}
CSS
  cat > "${R}/etc/environment" <<'ENV'
GDK_SCALE=1
GDK_DPI_SCALE=1
QT_SCALE_FACTOR=1
GTK_THEME=Adwaita:light
ENV
fi
if [ -r "${PARENT_DIR}/ce-ai-openclaw/prompts/openclaw-ce-net-system.md" ]; then
  install -m 0644 "${PARENT_DIR}/ce-ai-openclaw/prompts/openclaw-ce-net-system.md" "${R}/etc/ce-os/openclaw-ce-net-system.md"
fi
if [ -d "${PARENT_DIR}/cells/registry.oss-apps" ]; then
  mkdir -p "${R}/opt/ce-os/cells/registry.oss-apps"
  cp -a "${PARENT_DIR}/cells/registry.oss-apps/." "${R}/opt/ce-os/cells/registry.oss-apps/"
  [ -f "${PARENT_DIR}/cells/registry.oss-apps/preinstall-profile.json" ] && \
    install -m 0644 "${PARENT_DIR}/cells/registry.oss-apps/preinstall-profile.json" "${R}/etc/ce-os/preinstall-profile.json"
fi
if [ -r "${PARENT_DIR}/ota/ce-ota-sync.sh" ]; then
  install -m 0755 "${PARENT_DIR}/ota/ce-ota-sync.sh" "${R}/usr/local/bin/ce-ota-sync"
fi
for unit in ce-ota.service ce-ota.timer ce-ota-cache.service ce-ota-watchdog.service ce-observatory-ota-sync.service; do
  if [ -r "${PARENT_DIR}/ota/${unit}" ]; then
    install -m 0644 "${PARENT_DIR}/ota/${unit}" "${R}/etc/systemd/system/${unit}"
  fi
done
[ -f "${R}/etc/systemd/system/ce-ota.timer" ] && ln -sfn /etc/systemd/system/ce-ota.timer "${R}/etc/systemd/system/timers.target.wants/ce-ota.timer"
[ -f "${R}/etc/systemd/system/ce-ota-cache.service" ] && ln -sfn /etc/systemd/system/ce-ota-cache.service "${R}/etc/systemd/system/multi-user.target.wants/ce-ota-cache.service"
[ -f "${R}/etc/systemd/system/ce-ota-watchdog.service" ] && ln -sfn /etc/systemd/system/ce-ota-watchdog.service "${R}/etc/systemd/system/multi-user.target.wants/ce-ota-watchdog.service"
[ -f "${R}/etc/systemd/system/ce-observatory-ota-sync.service" ] && ln -sfn /etc/systemd/system/ce-observatory-ota-sync.service "${R}/etc/systemd/system/multi-user.target.wants/ce-observatory-ota-sync.service"

# Ensure graphical.target default + LightDM autologin configs exist in both --root and live modes
ln -sfn /lib/systemd/system/graphical.target "${R}/etc/systemd/system/default.target" 2>/dev/null || true
if [ -n "$R" ] && [ -x "${R}/usr/local/bin/ce-desktop-always" ]; then
  "${R}/usr/local/bin/ce-desktop-always" --root "$R" --quiet || true
fi

if [ ! -f "${R}/etc/ce-os/ota/channels.conf" ]; then
  cat > "${R}/etc/ce-os/ota/channels.conf" <<'EOF'
# ce-os Hybrid Cloud + 10 Designated Seed Laptops + Opportunistic LAN OTA config
# LAN cache peers are discovered emergently via ce://ota/cache (UDP multicast + cell.registry — zero hardcoded HTTP ports).
MANIFEST_URLS=https://github.com/Leif-Rydenfalk/ce-os-linux/releases/download/ota-latest/latest-manifest.json https://ce-net.com/ota/latest-manifest.json
CE_OTA_SEED_COUNT=10
EOF
  chmod 0644 "${R}/etc/ce-os/ota/channels.conf"
fi
if [ ! -f "${R}/etc/ce-os/ota/seed-laptops.conf" ]; then
  printf '# Optional explicit list of up to 10 designated OTA seed laptops (emergent ce://ota/cache endpoints or host:port)\n' > "${R}/etc/ce-os/ota/seed-laptops.conf"
  chmod 0644 "${R}/etc/ce-os/ota/seed-laptops.conf"
fi
if [ ! -s "${R}/etc/ce-os/ota/release-signer.pub" ]; then
  if [ -s "${PARENT_DIR}/ota/release-signer.pub" ]; then
    install -m 0644 "${PARENT_DIR}/ota/release-signer.pub" "${R}/etc/ce-os/ota/release-signer.pub"
  elif [ -s "${PARENT_DIR}/out/ota-channel/release-signer.pub" ]; then
    install -m 0644 "${PARENT_DIR}/out/ota-channel/release-signer.pub" "${R}/etc/ce-os/ota/release-signer.pub"
  fi
fi

# 10. If installing onto a live system (no --root), refresh icon caches, reconcile desktop autologin, enable/start ALL OTA & Wi-Fi units, apply to all existing users, and reload desktop
if [ -z "${TARGET_ROOT}" ]; then
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -q /usr/share/icons/CE-Observatory 2>/dev/null || true
    gtk-update-icon-cache -f -q /usr/share/icons/hicolor 2>/dev/null || true
  fi
  if command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload 2>/dev/null || true
    systemctl enable --now \
      ce-desktop-always.service \
      ce-ops-dashboard.service \
      ce-usb-bg-install.service \
      ce-ota.timer \
      ce-wifi-roam.timer \
      ce-device-heartbeat.timer \
      ce-bt-tether.service \
      ce-ota-cache.service \
      ce-ota-watchdog.service \
      ce-observatory-ota-sync.service 2>/dev/null || true
    systemctl restart ce-ops-dashboard.service 2>/dev/null || true
  fi
  [ -x "${PARENT_DIR}/cosmic-desktop/install-cosmic-desktop.sh" ] && "${PARENT_DIR}/cosmic-desktop/install-cosmic-desktop.sh" || true
  [ -x /usr/local/bin/ce-desktop-always ] && /usr/local/bin/ce-desktop-always || true
  /usr/local/bin/ce-apply-observatory-desktop --all-users --force
  echo "[install-observatory-desktop-ota] Live COSMIC + Daylight/Observatory desktop, autologin guard & remote OTA sync installed for all users."
fi
