#!/usr/bin/env bash
# [neon] author: neon — Guaranteed Automatic Desktop Boot (Live USB + Installed/Onboarded Laptops)
# Runs strictly Before=display-manager.service lightdm.service on EVERY boot.
# Fixes the installed-laptop autologin bug where static autologin-user=user failed whenever
# the installed account was defab / ce / owner (user does not exist on installed SSDs).
# Also enforces graphical.target, valid Xsession selection, and safe Xorg GPU/DRM fallback.
set -euo pipefail

ROOT=""
CMDLINE_FILE="/proc/cmdline"
DRI_DIR="/dev/dri"
DRI_DIR_EXPLICIT=0
QUIET=0

while [ $# -gt 0 ]; do
  case "$1" in
    --root) ROOT="${2:?missing path for --root}"; shift 2 ;;
    --cmdline) CMDLINE_FILE="${2:?missing path for --cmdline}"; shift 2 ;;
    --dri-dir) DRI_DIR="${2:?missing path for --dri-dir}"; DRI_DIR_EXPLICIT=1; shift 2 ;;
    --quiet) QUIET=1; shift ;;
    -h|--help)
      echo "Usage: $0 [--root <target-root>] [--cmdline <file>] [--dri-dir <dir>] [--quiet]"
      exit 0
      ;;
    *) echo "[ce-desktop-always | neon] unknown arg: $1" >&2; exit 1 ;;
  esac
done

R="${ROOT%/}"
log() {
  [ "$QUIET" -eq 1 ] && return 0
  printf '[ce-desktop-always | neon] %s\n' "$*"
}

PASSWD_FILE="${R}/etc/passwd"
GROUP_FILE="${R}/etc/group"
POLICY_FILE="${R}/etc/ce-os/auth-policy.json"
LIGHTDM_DIR="${R}/etc/lightdm/lightdm.conf.d"
LIGHTDM_CONF="${LIGHTDM_DIR}/99-ce-os-observatory.conf"
XSESSIONS_DIR="${R}/usr/share/xsessions"
WAYLAND_SESSIONS_DIR="${R}/usr/share/wayland-sessions"
XORG_CONF_DIR="${R}/etc/X11/xorg.conf.d"
XORG_FALLBACK="${XORG_CONF_DIR}/99-ce-os-gpu-fallback.conf"
SUDOERS_FILE="${R}/etc/sudoers.d/90-ce-os-approval"
DEFAULT_TARGET="${R}/etc/systemd/system/default.target"

CMDLINE=""
[ -r "$CMDLINE_FILE" ] && CMDLINE="$(cat "$CMDLINE_FILE" 2>/dev/null || true)"
IS_LIVE=0
printf '%s\n' "$CMDLINE" | grep -qw "boot=live" && IS_LIVE=1

# 1. Respect explicit user opt-out of autologin in /etc/ce-os/auth-policy.json
AUTOLOGIN_ENABLED=1
if [ -r "$POLICY_FILE" ] && grep -Eq '"autologin"[[:space:]]*:[[:space:]]*false' "$POLICY_FILE"; then
  AUTOLOGIN_ENABLED=0
fi

user_exists_in_passwd() {
  local name="$1"
  [ -r "$PASSWD_FILE" ] || return 1
  awk -F: -v u="$name" '
    $1 == u && $3 >= 1000 && $3 < 60000 && $7 !~ /(nologin|false|sync)$/ { found=1 }
    END { exit(found ? 0 : 1) }
  ' "$PASSWD_FILE"
}

resolve_desktop_user() {
  if [ "$IS_LIVE" -eq 1 ] && user_exists_in_passwd "user"; then
    printf '%s\n' "user"
    return 0
  fi

  # Installed / onboarded laptop priority: defab -> ce -> user -> first real UID 1000..59999 user
  local cand
  for cand in defab ce user; do
    if user_exists_in_passwd "$cand"; then
      printf '%s\n' "$cand"
      return 0
    fi
  done

  if [ -r "$PASSWD_FILE" ]; then
    local first
    first="$(awk -F: '
      $3 >= 1000 && $3 < 60000 && $1 != "nobody" && $7 !~ /(nologin|false|sync)$/ {
        print $1; exit
      }
    ' "$PASSWD_FILE")"
    if [ -n "$first" ]; then
      printf '%s\n' "$first"
      return 0
    fi
  fi

  return 1
}

resolve_xsession() {
  # 1. Prefer pure-Rust System76 COSMIC Wayland desktop whenever cosmic-session/cosmic-comp is installed!
  if [ -f "${WAYLAND_SESSIONS_DIR}/cosmic.desktop" ]; then
    if [ -x "${R}/usr/bin/cosmic-session" ] || [ -x "${R}/usr/bin/start-cosmic" ] || [ -x "${R}/usr/bin/cosmic-comp" ] || { [ -z "$R" ] && command -v cosmic-session >/dev/null 2>&1; }; then
      printf '%s\n' "cosmic"
      return 0
    fi
  fi
  local cand
  for cand in xfce ce-os-observatory; do
    if [ -f "${XSESSIONS_DIR}/${cand}.desktop" ]; then
      printf '%s\n' "$cand"
      return 0
    fi
  done
  if [ -d "$XSESSIONS_DIR" ]; then
    local any
    any="$(find "$XSESSIONS_DIR" -maxdepth 1 -type f -name '*.desktop' 2>/dev/null | sort | head -n 1 || true)"
    if [ -n "$any" ]; then
      basename "$any" .desktop
      return 0
    fi
  fi
  printf '%s\n' "xfce"
}

TARGET_USER="$(resolve_desktop_user || true)"
TARGET_SESSION="$(resolve_xsession)"

# 2. Atomically reconcile LightDM autologin config for the REAL existing user & session
# Live Lenovo hardware proof (defab-55448d6258f3):
#   - logind-check-graphical=false prevents LightDM from skipping Xorg startup when GPU DRM races logind
#   - /var/lib/lightdm/data MUST exist and be writable by lightdm
#   - resolved desktop user (defab / user / owner) MUST be in the autologin group
mkdir -p "$LIGHTDM_DIR" "${R}/var/lib/lightdm/data"
chmod 0750 "${R}/var/lib/lightdm/data" 2>/dev/null || true
if [ -z "$R" ] && id -u lightdm >/dev/null 2>&1; then
  chown -R lightdm:lightdm /var/lib/lightdm/data 2>/dev/null || true
fi

# Dedicated 99-ce-autologin.conf ensures logind-check-graphical=false even if another config touches [Seat:*]
TMP_AUTO="${LIGHTDM_DIR}/99-ce-autologin.conf.tmp.$$"
cat > "$TMP_AUTO" <<EOF
# [neon] author: neon — Prevent LightDM logind/GPU graphical race on real laptop hardware
[LightDM]
logind-check-graphical=false
EOF
chmod 0644 "$TMP_AUTO"
mv -f "$TMP_AUTO" "${LIGHTDM_DIR}/99-ce-autologin.conf"

TMP_CONF="${LIGHTDM_CONF}.tmp.$$"
if [ "$AUTOLOGIN_ENABLED" -eq 1 ] && [ -n "$TARGET_USER" ]; then
  cat > "$TMP_CONF" <<EOF
# [neon] author: neon — Dynamically reconciled LightDM autologin (boot_mode=$([ "$IS_LIVE" -eq 1 ] && echo live || echo installed))
[LightDM]
logind-check-graphical=false

[Seat:*]
autologin-user=${TARGET_USER}
autologin-user-timeout=0
autologin-session=${TARGET_SESSION}
user-session=${TARGET_SESSION}
greeter-session=lightdm-gtk-greeter
EOF
  log "Configured LightDM autologin: user=${TARGET_USER}, session=${TARGET_SESSION} (live=${IS_LIVE}, logind-check-graphical=false)"
else
  cat > "$TMP_CONF" <<EOF
# [neon] author: neon — LightDM Dark Observatory session config (autologin disabled or no desktop user found)
[LightDM]
logind-check-graphical=false

[Seat:*]
#autologin-user=${TARGET_USER:-defab}
autologin-user-timeout=0
autologin-session=${TARGET_SESSION}
user-session=${TARGET_SESSION}
greeter-session=lightdm-gtk-greeter
EOF
  log "LightDM autologin skipped (enabled=${AUTOLOGIN_ENABLED}, user=${TARGET_USER:-none}); session=${TARGET_SESSION}"
fi
chmod 0644 "$TMP_CONF"
mv -f "$TMP_CONF" "$LIGHTDM_CONF"

# Ensure autologin group exists and contains TARGET_USER (required by Debian LightDM PAM autologin)
if [ -n "$TARGET_USER" ]; then
  if [ -z "$R" ]; then
    if ! grep -q '^autologin:' /etc/group 2>/dev/null && command -v groupadd >/dev/null 2>&1; then
      groupadd -f -r autologin 2>/dev/null || true
    fi
    if grep -q '^autologin:' /etc/group 2>/dev/null && command -v usermod >/dev/null 2>&1; then
      if ! id -nG "$TARGET_USER" 2>/dev/null | grep -qw autologin; then
        usermod -aG autologin "$TARGET_USER" 2>/dev/null || true
      fi
    fi
  elif [ -w "$GROUP_FILE" ]; then
    if ! grep -q '^autologin:' "$GROUP_FILE"; then
      # Compute next unused system GID (100..999) — never collide with existing GID 120 (e.g. ssl-cert)!
      NEXT_GID="$(awk -F: '
        { used[$3] = 1 }
        END {
          for (g = 120; g <= 999; g++) {
            if (!used[g]) { print g; exit }
          }
          for (g = 100; g < 120; g++) {
            if (!used[g]) { print g; exit }
          }
          print 999
        }
      ' "$GROUP_FILE")"
      printf 'autologin:x:%s:%s\n' "$NEXT_GID" "$TARGET_USER" >> "$GROUP_FILE"
    elif ! awk -F: -v u="$TARGET_USER" '
      $1 == "autologin" {
        n = split($4, a, ",")
        for (i = 1; i <= n; i++) if (a[i] == u) found = 1
      }
      END { exit(found ? 0 : 1) }
    ' "$GROUP_FILE"; then
      TMP_GRP="${GROUP_FILE}.tmp.$$"
      awk -F: -v OFS=: -v u="$TARGET_USER" '
        $1 == "autologin" { $4 = ($4 == "" ? u : $4 "," u) }
        { print }
      ' "$GROUP_FILE" > "$TMP_GRP"
      mv -f "$TMP_GRP" "$GROUP_FILE"
    fi
  fi
fi

# Ensure passwordless sudoers includes resolved user when approval_button policy is active
if [ -n "$TARGET_USER" ] && [ -f "$SUDOERS_FILE" ] && ! grep -Eq '"password_required"[[:space:]]*:[[:space:]]*true' "$POLICY_FILE" 2>/dev/null; then
  if ! grep -Eq "^${TARGET_USER}[[:space:]]+ALL=" "$SUDOERS_FILE" 2>/dev/null; then
    TMP_SUDO="${SUDOERS_FILE}.tmp.$$"
    cp -f "$SUDOERS_FILE" "$TMP_SUDO"
    printf '%s ALL=(ALL:ALL) NOPASSWD: ALL\n' "$TARGET_USER" >> "$TMP_SUDO"
    chmod 0440 "$TMP_SUDO"
    if ! command -v visudo >/dev/null 2>&1 || visudo -cf "$TMP_SUDO" >/dev/null 2>&1; then
      mv -f "$TMP_SUDO" "$SUDOERS_FILE"
    else
      rm -f "$TMP_SUDO"
      log "WARN: visudo validation rejected sudoers update for ${TARGET_USER}; keeping existing file"
    fi
  fi
fi

# 3. Guarantee systemd boots to graphical.target (never stuck in multi-user.target text TTY)
if [ -d "${R}/etc/systemd/system" ]; then
  if [ -e "${R}/lib/systemd/system/graphical.target" ] || [ -e "${R}/usr/lib/systemd/system/graphical.target" ] || [ -z "$R" ]; then
    ln -sfn /lib/systemd/system/graphical.target "$DEFAULT_TARGET" 2>/dev/null || true
  fi
  # Never leave lightdm.service masked to /dev/null
  if [ -L "${R}/etc/systemd/system/lightdm.service" ] && [ "$(readlink "${R}/etc/systemd/system/lightdm.service")" = "/dev/null" ]; then
    rm -f "${R}/etc/systemd/system/lightdm.service"
    log "Removed stale /dev/null mask on lightdm.service"
  fi
fi

# 4. Safe GPU / DRM modeset fallback for old or broken laptop GPUs
# Healthy GPUs with /dev/dri/card* keep 100% native Mesa/Vulkan hardware acceleration!
# Skip GPU probing in offline --root mode unless --dri-dir was explicitly passed (prevents headless CI hosts
# without /dev/dri/card* from accidentally baking Driver "fbdev" into an offline rootfs image!).
if [ -n "$R" ] && [ "$DRI_DIR_EXPLICIT" -eq 0 ]; then
  exit 0
fi

# Wait for udev DRM probe settle (i915/amdgpu/nouveau can finish 1-3s after systemd-udevd)
# before concluding HAS_DRM_CARD=0 so we NEVER mistakenly write Driver "fbdev" on healthy laptops!
HAS_DRM_CARD=0
if [ -d "$DRI_DIR" ] && compgen -G "${DRI_DIR}/card*" >/dev/null 2>&1; then
  HAS_DRM_CARD=1
elif [ -z "$R" ] && [ "$DRI_DIR" = "/dev/dri" ]; then
  command -v udevadm >/dev/null 2>&1 && udevadm settle --timeout=5 2>/dev/null || true
  for _wait in 1 2 3 4 5 6 7 8; do
    if [ -d "$DRI_DIR" ] && compgen -G "${DRI_DIR}/card*" >/dev/null 2>&1; then
      HAS_DRM_CARD=1
      break
    fi
    sleep 0.5
  done
fi
FORCE_NOMODESET=0
printf '%s\n' "$CMDLINE" | grep -Eq '(^|[[:space:]])(nomodeset|ce_safe_gpu=1)([[:space:]]|$)' && FORCE_NOMODESET=1

mkdir -p "$XORG_CONF_DIR"
if [ "$FORCE_NOMODESET" -eq 1 ] || [ "$HAS_DRM_CARD" -eq 0 ]; then
  TMP_XORG="${XORG_FALLBACK}.tmp.$$"
  if [ "$HAS_DRM_CARD" -eq 1 ]; then
    # KMS exists but ce_safe_gpu=1/nomodeset requested -> safe modesetting without broken GLAMOR
    cat > "$TMP_XORG" <<'EOF'
# [neon] Safe modesetting fallback (ce_safe_gpu=1 / nomodeset) — guarantees visible desktop on legacy GPUs
Section "Device"
    Identifier "ce-os-safe-gpu"
    Driver "modesetting"
    Option "AccelMethod" "none"
EndSection
EOF
    log "Wrote safe modesetting (AccelMethod=none) Xorg fallback (nomodeset/ce_safe_gpu)"
  else
    # No /dev/dri/card* at all (legacy GPU without KMS driver or firmware) -> fbdev fallback
    cat > "$TMP_XORG" <<'EOF'
# [neon] Safe fbdev fallback (no /dev/dri/card* DRM device detected) — guarantees visible desktop on legacy GPUs
Section "Device"
    Identifier "ce-os-fbdev-fallback"
    Driver "fbdev"
EndSection
EOF
    log "Wrote fbdev Xorg fallback (no DRM /dev/dri/card* detected)"
  fi
  chmod 0644 "$TMP_XORG"
  mv -f "$TMP_XORG" "$XORG_FALLBACK"
else
  if [ -f "$XORG_FALLBACK" ]; then
    rm -f "$XORG_FALLBACK"
    log "Healthy DRM GPU detected (${DRI_DIR}/card*); removed legacy Xorg fallback for native Mesa/Vulkan"
  fi
fi

exit 0
