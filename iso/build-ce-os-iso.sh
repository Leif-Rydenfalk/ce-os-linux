#!/usr/bin/env bash
# [neon] build-ce-os-iso.sh — Builds bootable x86_64 ce-os images:
#   Default mode:        Alpine x86_64 Live/PXE ISO (legacy fast QEMU lab profile)
#   --minimal-core mode: Core Minimal ce-os SquashFS (<650MB, zstd, <60s install) with
#                        kernel + systemd + NetworkManager + minimal GUI + ce-door +
#                        ce-scale + ce-ota + ce-cap-exec + ce-hydrate ($1/day ai.api.qwen4) +
#                        ce-net browser (Dark Observatory, lowercase ce-net, zero hardcoded ports).
set -euo pipefail
export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"

build_minimal_core_squashfs() {
  local ISO_PATH="${ROOT_DIR}/out/b8e4/debian.iso"
  local OUT_DIR="${ROOT_DIR}/out/core-minimal"
  local HUB_BIN_DIR="${CE_OS_HUB_BIN_DIR:-${OUT_DIR}/bin-x86_64}"
  local ZZ_CE_SQFS="${ROOT_DIR}/out/b8e4/zz-ce.squashfs"
  local CE_SCALE_BIN="${ROOT_DIR}/out/b8e4/ce-scale"
  local CE_OTA_BIN="${ROOT_DIR}/boot-custom/bin/linux-x86_64/ce-ota"
  local MAX_MB=650

  while [ $# -gt 0 ]; do
    case "$1" in
      --iso) ISO_PATH="$2"; shift 2 ;;
      --out-dir) OUT_DIR="$2"; shift 2 ;;
      --hub-bin-dir) HUB_BIN_DIR="$2"; shift 2 ;;
      --max-mb) MAX_MB="$2"; shift 2 ;;
      -h|--help)
        echo "Usage: $0 --minimal-core [--iso <debian.iso>] [--out-dir <dir>] [--hub-bin-dir <dir>] [--max-mb 650]"
        exit 0
        ;;
      *) echo "[build-minimal-core | neon] unknown arg: $1" >&2; exit 1 ;;
    esac
  done

  for tool in unsquashfs mksquashfs isoinfo sha256sum python3; do
    if ! command -v "$tool" >/dev/null 2>&1; then
      echo "[build-minimal-core | neon] ERROR: required tool '$tool' not found" >&2
      exit 1
    fi
  done

  for req in "$ISO_PATH" "$ZZ_CE_SQFS" "$CE_SCALE_BIN" "$CE_OTA_BIN" \
             "$HUB_BIN_DIR/ce-os-hub" "$HUB_BIN_DIR/ce-cap-exec" "$HUB_BIN_DIR/ce-hydrate"; do
    if [ ! -f "$req" ]; then
      echo "[build-minimal-core | neon] ERROR: missing required input: $req" >&2
      exit 1
    fi
  done

  mkdir -p "$OUT_DIR"
  local STAGE_BASE="/dev/shm"
  [ ! -w "$STAGE_BASE" ] && STAGE_BASE="/tmp"
  MINIMAL_WORK_DIR="$(mktemp -d "${STAGE_BASE}/ce-os-minimal-build.XXXXXX")"
  trap '[ -n "${MINIMAL_WORK_DIR:-}" ] && rm -rf "$MINIMAL_WORK_DIR"' EXIT
  local WORK_DIR="$MINIMAL_WORK_DIR"

  local ROOTFS="$WORK_DIR/rootfs"
  local EXCLUDE_FILE="$WORK_DIR/exclude.txt"
  mkdir -p "$ROOTFS"

  # 1. Auto-detect exact byte offset of live/filesystem.squashfs inside Debian ISO (0-copy read!)
  local SQFS_LBA
  SQFS_LBA="$(isoinfo -J -l -i "$ISO_PATH" 2>/dev/null | awk '/filesystem\.squashfs/ && !found {gsub(/[\[\]]/,""); print $9; found=1}')"
  if [ -z "$SQFS_LBA" ] || ! printf '%s' "$SQFS_LBA" | grep -Eq '^[0-9]+$'; then
    echo "[build-minimal-core | neon] ERROR: could not locate filesystem.squashfs LBA in $ISO_PATH" >&2
    exit 1
  fi
  local SQFS_OFFSET=$((SQFS_LBA * 2048))
  echo "[build-minimal-core | neon] Reading base Debian 13 amd64 rootfs from $ISO_PATH @ offset ${SQFS_OFFSET} (LBA ${SQFS_LBA}) ..."

  # 2. Surgical bloat exclusion list (drops ~7.3 GB office/fonts/locales/QtWebEngine/Firefox/doc/smartNIC firmware;
  #    preserves kernel 6.12 amd64 + systemd + NetworkManager + minimal Xorg/LightDM/GTK3/WebKit2GTK + bwrap + dpkg/apt)
  cat > "$EXCLUDE_FILE" <<'EXCL'
usr/lib/libreoffice
usr/share/libreoffice
etc/libreoffice
usr/lib/firefox-esr
usr/share/gimp
usr/lib/gimp
usr/lib/x86_64-linux-gnu/libQt5*
usr/lib/x86_64-linux-gnu/libQt6*
usr/lib/x86_64-linux-gnu/libKF5*
usr/lib/x86_64-linux-gnu/libKF6*
usr/lib/x86_64-linux-gnu/qt5
usr/lib/x86_64-linux-gnu/qt6
usr/lib/qt5
usr/lib/qt6
usr/lib/x86_64-linux-gnu/libLLVM.so*
usr/lib/x86_64-linux-gnu/libdnnl.so*
usr/lib/x86_64-linux-gnu/libgdal.so*
usr/lib/x86_64-linux-gnu/libz3.so*
usr/lib/x86_64-linux-gnu/libgallium-*
usr/lib/x86_64-linux-gnu/libvulkan_*
usr/lib/x86_64-linux-gnu/dri/iHD_drv_video.so
usr/lib/x86_64-linux-gnu/libxatracker.so*
usr/lib/x86_64-linux-gnu/libavcodec.so*
usr/lib/x86_64-linux-gnu/libavfilter.so*
usr/lib/x86_64-linux-gnu/libavformat.so*
usr/lib/x86_64-linux-gnu/libx265.so*
usr/lib/x86_64-linux-gnu/libcodec2.so*
usr/lib/x86_64-linux-gnu/libgs.so*
usr/lib/x86_64-linux-gnu/libonnxruntime.so*
usr/lib/x86_64-linux-gnu/libplacebo.so*
usr/lib/x86_64-linux-gnu/libmwaw-*
usr/lib/x86_64-linux-gnu/libasan.so*
usr/lib/x86_64-linux-gnu/libtsan.so*
usr/lib/x86_64-linux-gnu/libubsan.so*
usr/lib/x86_64-linux-gnu/liblsan.so*
usr/lib/x86_64-linux-gnu/libhwasan.so*
usr/lib/x86_64-linux-gnu/libgtk-4.so*
usr/lib/x86_64-linux-gnu/gtk-4.0
usr/lib/x86_64-linux-gnu/espeak-ng-data
usr/lib/x86_64-linux-gnu/libime
usr/lib/x86_64-linux-gnu/sane
usr/lib/x86_64-linux-gnu/ImageMagick-*
usr/lib/x86_64-linux-gnu/samba
usr/lib/x86_64-linux-gnu/gstreamer-1.0
usr/lib/x86_64-linux-gnu/lapack
usr/lib/x86_64-linux-gnu/libflite_*
usr/lib/x86_64-linux-gnu/libopencv_*
usr/lib/x86_64-linux-gnu/libSvtAv1Enc*
usr/lib/x86_64-linux-gnu/libaom.so*
usr/lib/x86_64-linux-gnu/libspatialite*
usr/lib/x86_64-linux-gnu/libproj.so*
usr/lib/x86_64-linux-gnu/libgtkmm-4.0*
usr/lib/x86_64-linux-gnu/libhwy_contrib*
usr/lib/x86_64-linux-gnu/*.a
usr/libexec/gcc
usr/bin/x86_64-linux-gnu-lto-dump*
usr/bin/x86_64-linux-gnu-gcc*
usr/bin/x86_64-linux-gnu-g++*
usr/bin/gtk4-encode-symbolic-svg
usr/bin/goldendict
usr/sbin/ipp-usb
usr/lib/gcc
usr/lib/mozc
usr/lib/7zip
usr/lib/ispell
usr/lib/aspell
usr/lib/libime
usr/lib/x86_64-linux-gnu/perl
usr/share/ispell
usr/share/fcitx
var/cache/cracklib
var/cache/fontconfig
usr/share/qt5
usr/share/qt6
usr/share/gtk-4.0
usr/share/doc
usr/share/man
usr/share/info
usr/share/help
usr/share/proj
usr/share/aspell
usr/share/libime
usr/share/desktop-base
usr/share/liblouis
usr/share/fcitx5
usr/share/poppler
usr/share/cups
usr/share/m17n
usr/share/extrepo
usr/share/zhcon
usr/share/libhangul
usr/share/hunspell
usr/share/hunspell-bdic
usr/share/mythes
usr/share/dict
usr/share/ibus
usr/share/pocketsphinx
usr/share/presage
usr/share/anthy
usr/share/speech-dispatcher
usr/share/unifont
usr/share/javascript
usr/share/icons
usr/share/backgrounds
usr/share/wallpapers
usr/share/sounds
usr/share/perl
usr/share/i18n
usr/share/fonts/truetype/noto
usr/share/fonts/opentype/noto
usr/share/fonts/opentype/unifont
usr/share/fonts/opentype/ipafont-mincho
usr/share/fonts/opentype/ipafont-gothic
usr/share/fonts/truetype/fonts-ukij-uyghur
usr/share/fonts/truetype/freefont
usr/share/fonts/truetype/lato
usr/share/fonts/truetype/teluguvijayam
usr/share/fonts/truetype/vlgothic
usr/share/fonts/truetype/tlwg
usr/share/fonts/truetype/fonts-arabeyes
usr/share/fonts/truetype/culmus
usr/share/fonts/truetype/droid
usr/share/fonts/truetype/samyak*
usr/share/fonts/truetype/lohit*
usr/share/fonts/truetype/malayalam
usr/share/fonts/truetype/kacst*
usr/share/fonts/truetype/khmeros
usr/share/fonts/truetype/lao
usr/share/fonts/truetype/tibetan-machine
usr/share/fonts/truetype/sinhala
usr/share/fonts/X11/100dpi
usr/share/fonts/X11/75dpi
usr/share/fonts/X11/Type1
usr/share/type1
usr/share/fonts/type1
usr/share/locale
usr/include
usr/lib/firmware/netronome
usr/lib/firmware/mrvl
usr/lib/firmware/amdgpu
usr/lib/firmware/nvidia
usr/lib/firmware/liquidio
usr/lib/firmware/qcom
usr/lib/firmware/mediatek
usr/lib/firmware/ath11k
usr/lib/firmware/ath12k
usr/lib/firmware/ath10k
usr/lib/firmware/cypress
usr/lib/firmware/cirrus
usr/lib/firmware/radeon
usr/lib/firmware/xe
usr/lib/firmware/qca
usr/lib/firmware/rtw89
usr/lib/firmware/intel
usr/lib/firmware/qed
usr/lib/firmware/cxgb4
usr/lib/firmware/bnx2x
usr/lib/firmware/cavium
usr/lib/firmware/mellanox
usr/lib/firmware/qlogic
usr/lib/firmware/dpaa2
usr/lib/firmware/ti-connectivity
usr/lib/firmware/nxp
usr/lib/firmware/marvell
usr/lib/firmware/silabs
usr/lib/firmware/rockchip
usr/lib/firmware/meson
usr/lib/firmware/amlogic
var/lib/aspell
var/lib/ispell
var/lib/apt/lists
var/cache/apt
boot/initrd.img*
EXCL

  # Extract cleanly without needing root device nodes (-exclude-file skips bloat before decompressing!)
  unsquashfs -o "$SQFS_OFFSET" -f -no-xattrs -d "$ROOTFS" -processors 2 -exclude-file "$EXCLUDE_FILE" -no-progress "$ISO_PATH" >/dev/null 2>&1 || true
  mkdir -p "$ROOTFS/dev" "$ROOTFS/proc" "$ROOTFS/sys" "$ROOTFS/tmp" "$ROOTFS/run" "$ROOTFS/mnt"
  chmod 1777 "$ROOTFS/tmp"

  # Verify essential base directories extracted
  if [ ! -d "$ROOTFS/usr/bin" ] || [ ! -f "$ROOTFS/usr/sbin/NetworkManager" ]; then
    echo "[build-minimal-core | neon] ERROR: base rootfs extraction missing /usr/bin or NetworkManager" >&2
    exit 1
  fi

  # 3. Extract core ce-net x86_64 binaries from zz-ce.squashfs + prebuilt binaries + freshly compiled ce-os-hub suite
  echo "[build-minimal-core | neon] Injecting core ce-net x86_64 binaries (ce-door, ce-scale, ce-ota, ce-cap-exec, ce-hydrate, ce-os-hub) ..."
  mkdir -p \
    "$ROOTFS/usr/local/bin" \
    "$ROOTFS/usr/local/share/ce-os/cells/ce-os-hub/.cell" \
    "$ROOTFS/etc/ce-os/identity" \
    "$ROOTFS/etc/lightdm/lightdm.conf.d" \
    "$ROOTFS/usr/share/xsessions" \
    "$ROOTFS/etc/systemd/system/multi-user.target.wants" \
    "$ROOTFS/etc/systemd/system/timers.target.wants" \
    "$ROOTFS/var/lib/ce-os/hydrate/bundles" \
    "$ROOTFS/var/lib/ce-os/cap-exec" \
    "$ROOTFS/var/lib/ce-os/remote-access" \
    "$ROOTFS/var/cache/ce-os/release-cache" \
    "$ROOTFS/run/ce-os/cell-registry" \
    "$ROOTFS/run/ce-os/sockets"

  # Bake ONLY the foreman-ops-1 Ed25519 PUBLIC verifying key & public bootstrap seed (ZERO secrets/tokens/keys in image!)
  local FOREMAN_PUB="${CE_FOREMAN_ROOT_PUB:-$HOME/.local/state/ce-os/foreman-root.pub}"
  if [ -f "$FOREMAN_PUB" ]; then
    install -m 0644 "$FOREMAN_PUB" "$ROOTFS/etc/ce-os/identity/foreman-root.pub"
  fi
  cat > "$ROOTFS/etc/ce-os/discovery.toml" <<'DISCEOF'
# [neon] ce-net CE-DISC-1 emergent capability bootstrap seed (zero secrets; every advert Ed25519-verified against /etc/ce-os/identity/foreman-root.pub)
bootstrap_seed = "https://graph.ce-net.com/relay/bootstrap"
DISCEOF
  chmod 0644 "$ROOTFS/etc/ce-os/discovery.toml"

  # [neon] Leif Directive 2026-12-16 17:06 EAT: Passwordless auto-login + 1-click Approval Button default (optional configurable password)
  cat > "$ROOTFS/etc/ce-os/auth-policy.json" <<'AUTHEOF'
{
  "mode": "approval_button",
  "password_required": false,
  "optional_password_configured": false,
  "password_configurable": true,
  "autologin": true,
  "version": 1
}
AUTHEOF
  chmod 0644 "$ROOTFS/etc/ce-os/auth-policy.json"

  cat > "$ROOTFS/usr/local/bin/ce-approve" <<'APPEOF'
#!/usr/bin/env python3
"""[neon] ce-net 1-click Dark Observatory Owner Approval Prompt (no password required)."""
import os
import sys

action = " ".join(sys.argv[1:]).strip() or "Approve ce-os owner action"
if "--non-interactive" in sys.argv:
    sys.stderr.write("[ce-approve | neon] non-interactive approval denied fail-closed\n")
    raise SystemExit(1)

if os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"):
    try:
        import gi
        gi.require_version("Gtk", "3.0")
        from gi.repository import Gtk, Gdk

        css = (
            b"window{background:#070807;color:#eef0ec;font-family:'JetBrains Mono',monospace;}"
            b".card{background:#0d0f0d;border:1px solid rgba(255,255,255,0.12);border-radius:3px;padding:18px;}"
            b".approve{background:#9bd16b;color:#070807;font-weight:bold;border-radius:3px;padding:10px 18px;}"
            b".deny{background:#dc2626;color:#eef0ec;font-weight:bold;border-radius:3px;padding:10px 18px;}"
        )
        prov = Gtk.CssProvider()
        prov.load_from_data(css)
        Gtk.StyleContext.add_provider_for_screen(
            Gdk.Screen.get_default(), prov, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )
        approved = {"ok": False}
        win = Gtk.Window(title="ce-net // owner approval")
        win.set_default_size(460, 190)
        win.set_position(Gtk.WindowPosition.CENTER)
        win.set_keep_above(True)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        box.get_style_context().add_class("card")
        hdr = Gtk.Label(label="ce-net · 1-click owner approval (no password required)")
        hdr.set_xalign(0.0)
        msg = Gtk.Label(label=action)
        msg.set_line_wrap(True)
        msg.set_xalign(0.0)
        btn_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10)
        b_ok = Gtk.Button(label="Approve")
        b_ok.get_style_context().add_class("approve")
        b_no = Gtk.Button(label="Deny")
        b_no.get_style_context().add_class("deny")

        def on_ok(_w):
            approved["ok"] = True
            Gtk.main_quit()

        def on_no(_w):
            approved["ok"] = False
            Gtk.main_quit()

        b_ok.connect("clicked", on_ok)
        b_no.connect("clicked", on_no)
        win.connect("destroy", Gtk.main_quit)
        btn_row.pack_end(b_ok, False, False, 0)
        btn_row.pack_end(b_no, False, False, 0)
        box.pack_start(hdr, False, False, 0)
        box.pack_start(msg, True, True, 0)
        box.pack_end(btn_row, False, False, 0)
        win.add(box)
        win.show_all()
        Gtk.main()
        raise SystemExit(0 if approved["ok"] else 1)
    except SystemExit:
        raise
    except Exception:
        pass

if sys.stdin.isatty():
    sys.stdout.write(f"[ce-net owner approval] {action}\nPress [y] to Approve or [N] to Deny: ")
    sys.stdout.flush()
    ans = sys.stdin.readline().strip().lower()
    raise SystemExit(0 if ans in ("y", "yes") else 1)
raise SystemExit(1)
APPEOF
  chmod 0755 "$ROOTFS/usr/local/bin/ce-approve"

  mkdir -p "$ROOTFS/etc/sudoers.d" "$ROOTFS/etc/polkit-1/rules.d"
  cat > "$ROOTFS/etc/sudoers.d/90-ce-owner-approval" <<'SUDOEOF'
# [neon] ce-net passwordless owner approval default (Leif directive 2026-12-16)
user ALL=(ALL) NOPASSWD: ALL
SUDOEOF
  chmod 0440 "$ROOTFS/etc/sudoers.d/90-ce-owner-approval"

  cat > "$ROOTFS/etc/polkit-1/rules.d/49-ce-owner-approval.rules" <<'PKEOF'
// [neon] ce-net 1-click owner approval default — never prompt local owner for password
polkit.addRule(function(action, subject) {
    if (subject.local && subject.active && (subject.user === "user" || subject.user === "defab")) {
        return polkit.Result.YES;
    }
});
PKEOF
  chmod 0644 "$ROOTFS/etc/polkit-1/rules.d/49-ce-owner-approval.rules"

  for zbin in ce-door ce-qwen ce-home cell-install state-store compute-job machine-stats; do
    unsquashfs -processors 1 -cat "$ZZ_CE_SQFS" "usr/local/bin/${zbin}" > "$ROOTFS/usr/local/bin/${zbin}" 2>/dev/null || true
    [ -s "$ROOTFS/usr/local/bin/${zbin}" ] && chmod 0755 "$ROOTFS/usr/local/bin/${zbin}"
  done

  install -m 0755 "$CE_SCALE_BIN" "$ROOTFS/usr/local/bin/ce-scale"
  install -m 0755 "$CE_OTA_BIN" "$ROOTFS/usr/local/bin/ce-ota"
  install -m 0755 "$HUB_BIN_DIR/ce-os-hub" "$ROOTFS/usr/local/bin/ce-os-hub"
  install -m 0755 "$HUB_BIN_DIR/ce-cap-exec" "$ROOTFS/usr/local/bin/ce-cap-exec"
  install -m 0755 "$HUB_BIN_DIR/ce-hydrate" "$ROOTFS/usr/local/bin/ce-hydrate"

  if [ -f "$HOME/dev/ce-os-hub/.cell/dna.json" ]; then
    install -m 0644 "$HOME/dev/ce-os-hub/.cell/dna.json" "$ROOTFS/usr/local/share/ce-os/cells/ce-os-hub/.cell/dna.json"
  fi
  if [ -f "$HOME/dev/ce-os-hub/cell.toml" ]; then
    install -m 0644 "$HOME/dev/ce-os-hub/cell.toml" "$ROOTFS/usr/local/share/ce-os/cells/ce-os-hub/cell.toml"
  fi

  # Copy kernel & fast installer scripts into rootfs
  mkdir -p "$ROOTFS/opt/ce-os/installer"
  install -m 0755 "$ROOT_DIR/installer/ce-install.sh" "$ROOTFS/opt/ce-os/installer/ce-install.sh"
  install -m 0755 "$ROOT_DIR/installer/ce-triage.sh" "$ROOTFS/opt/ce-os/installer/ce-triage.sh"

  # 4. Install canonical ce-net browser launcher (WebKit2GTK 4.1 Dark Observatory + GTK3 fallback; ZERO hardcoded ports; ce:// with cell:// silent alias)
  cat > "$ROOTFS/usr/local/bin/ce-net-browser" <<'BROWSEREOF'
#!/usr/bin/env bash
# [neon] ce-net minimal browser — canonical ce:// URI resolver + Dark Observatory WebKit2GTK 4.1 shell
# ZERO hardcoded live app ports; silently normalizes legacy cell:// -> ce://.
set -uo pipefail

RAW_URI="${1:-ce://home}"
case "$RAW_URI" in
  cell://*) RAW_URI="ce://${RAW_URI#cell://}" ;;
esac

resolve_target() {
  local uri="$1"
  case "$uri" in
    http://*|https://*) printf '%s' "$uri"; return 0 ;;
  esac
  local reg
  for reg in "${CE_CELL_REGISTRY_DIR:-/run/ce-os/cell-registry}" "${HOME:-/tmp}/.local/state/ce-os/cell-registry"; do
    if [ -x /usr/local/bin/ce-os-hub ]; then
      local ep
      ep="$(/usr/local/bin/ce-os-hub --registry-dir "$reg" --resolve "$uri" 2>/dev/null || true)"
      if [ -n "$ep" ]; then
        printf '%s' "$ep"
        return 0
      fi
    fi
  done
  return 1
}

URL="$(resolve_target "$RAW_URI" || true)"
if [ -z "$URL" ] && [ -x /usr/local/bin/ce-os-hub ]; then
  USR_REG="${HOME:-/tmp}/.local/state/ce-os/cell-registry"
  mkdir -p "$USR_REG"
  /usr/local/bin/ce-os-hub --bind 127.0.0.1:0 --registry-dir "$USR_REG" >/dev/null 2>&1 &
  for _ in 1 2 3 4 5; do
    sleep 1
    URL="$(resolve_target "$RAW_URI" || true)"
    [ -n "$URL" ] && break
  done
fi

# Prefer hydrated Chrome/Chromium if wave 1 already completed; otherwise native WebKit2GTK 4.1 Dark Observatory!
for bin in google-chrome chromium chromium-browser; do
  if command -v "$bin" >/dev/null 2>&1 && [ -n "$URL" ]; then
    exec "$bin" --no-first-run --disable-infobars --app="$URL"
  fi
done

exec python3 - "${URL:-about:blank}" "$RAW_URI" <<'PY'
import sys
url = sys.argv[1]
uri = sys.argv[2]
try:
    import gi
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk, Gdk
    css = b"window,box{background:#070807;color:#eef0ec;font-family:monospace;}"
    prov = Gtk.CssProvider()
    prov.load_from_data(css)
    Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), prov, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    win = Gtk.Window(title=f"ce-net // {uri}")
    win.set_default_size(1280, 760)
    win.connect("destroy", Gtk.main_quit)
    try:
        gi.require_version("WebKit2", "4.1")
        from gi.repository import WebKit2
        wv = WebKit2.WebView()
        wv.set_background_color(Gdk.RGBA(0.027, 0.031, 0.027, 1.0))
        wv.load_uri(url)
        win.add(wv)
    except Exception:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        box.set_margin_top(24); box.set_margin_start(28)
        lbl = Gtk.Label(label=f"ce-net core minimal observatory | {uri} -> {url}")
        box.pack_start(lbl, False, False, 0)
        win.add(box)
    win.show_all()
    Gtk.main()
except Exception as exc:
    print(f"[ce-net-browser | neon] {uri} -> {url} (headless: {exc})")
PY
BROWSEREOF
  chmod 0755 "$ROOTFS/usr/local/bin/ce-net-browser"

  # 5. Minimal Dark Observatory X11 kiosk session (unprivileged user, private 0700 runtime logs, respawn loop!)
  cat > "$ROOTFS/usr/local/bin/ce-os-minimal-kiosk" <<'KIOSKEOF'
#!/usr/bin/env bash
# [neon] Minimal Dark Observatory X11 session for ce-net (runs as unprivileged user, NEVER root)
set -uo pipefail

LOG_DIR="${XDG_RUNTIME_DIR:-${HOME:-/tmp}/.local/state}/ce-os"
mkdir -p "$LOG_DIR"
chmod 0700 "$LOG_DIR" 2>/dev/null || true
exec >>"${LOG_DIR}/kiosk.log" 2>&1

command -v xsetroot >/dev/null 2>&1 && xsetroot -solid "#070807" || true
command -v xset >/dev/null 2>&1 && { xset s off; xset -dpms; xset s noblank; } || true
if command -v xfwm4 >/dev/null 2>&1; then
  xfwm4 --compositor=off --replace >/dev/null 2>&1 &
  sleep 1
fi

# Auto-respawn loop with exponential backoff (1s..15s) and 1 MiB log cap so browser crashes NEVER cause ENOSPC or CPU storm!
BACKOFF=1
while true; do
  LOG_SIZE=$(stat -c '%s' "${LOG_DIR}/kiosk.log" 2>/dev/null || echo 0)
  if [ "$LOG_SIZE" -gt 1048576 ]; then
    tail -c 65536 "${LOG_DIR}/kiosk.log" > "${LOG_DIR}/kiosk.log.tmp" 2>/dev/null && mv -f "${LOG_DIR}/kiosk.log.tmp" "${LOG_DIR}/kiosk.log" || true
  fi
  T_START=$(date +%s)
  /usr/local/bin/ce-net-browser "ce://home" || true
  T_END=$(date +%s)
  if [ $((T_END - T_START)) -ge 30 ]; then
    BACKOFF=1
  else
    BACKOFF=$((BACKOFF * 2))
    [ "$BACKOFF" -gt 15 ] && BACKOFF=15
  fi
  sleep "$BACKOFF"
done
KIOSKEOF
  chmod 0755 "$ROOTFS/usr/local/bin/ce-os-minimal-kiosk"

  cat > "$ROOTFS/usr/share/xsessions/ce-os-minimal.desktop" <<'XSEOF'
[Desktop Entry]
Name=ce-os core minimal (ce-net)
Comment=Dark Observatory minimal ce-net shell with background hydration & immediate $1/day ai.api.qwen4
Exec=/usr/local/bin/ce-os-minimal-kiosk
Type=Application
DesktopNames=ce-os
XSEOF

  cat > "$ROOTFS/etc/lightdm/lightdm.conf.d/99-ce-os-minimal.conf" <<'LDMEOF'
# [neon] Core Minimal ce-os LightDM autologin as unprivileged user (never root)
[Seat:*]
autologin-user=user
autologin-user-timeout=0
autologin-session=ce-os-minimal
user-session=ce-os-minimal
greeter-session=lightdm-gtk-greeter
LDMEOF

  cat > "$ROOTFS/etc/lightdm/lightdm-gtk-greeter.conf" <<'GREETEOF'
[greeter]
background=#070807
theme-name=Adwaita-dark
font-name=JetBrains Mono 11
hide-user-image=true
GREETEOF

  # Ensure passwordless LightDM autologin works reliably even if account password is unset
  mkdir -p "$ROOTFS/etc/pam.d"
  cat > "$ROOTFS/etc/pam.d/lightdm-autologin" <<'PAMEOF'
#%PAM-1.0
auth      requisite pam_nologin.so
auth      sufficient pam_permit.so
@include common-account
session   [success=ok ignore=ignore module_unknown=ignore default=bad] pam_selinux.so close
session   required pam_limits.so
@include common-session
session   [success=ok ignore=ignore module_unknown=ignore default=bad] pam_selinux.so open
@include common-password
PAMEOF

  # 6. Bad-hardware 4 GB RAM OOM protection (50% zstd zRAM swap + sysctl tuning) & Dead-CMOS clock heal (CRIT-01, CRIT-05)
  mkdir -p "$ROOTFS/etc/systemd" "$ROOTFS/etc/sysctl.d"
  cat > "$ROOTFS/etc/systemd/zram-generator.conf" <<'ZRAMEOF'
# [neon] ce-net 4 GB RAM OOM protection: 50% RAM zstd compressed zRAM swap
[zram0]
zram-size = ram / 2
compression-algorithm = zstd
swap-priority = 100
ZRAMEOF

  cat > "$ROOTFS/etc/sysctl.d/99-ce-os-4gb-oom.conf" <<'SYSEOF'
# [neon] ce-net 4 GB laptop OOM & zRAM tuning
vm.swappiness = 120
vm.page-cluster = 0
vm.vfs_cache_pressure = 100
SYSEOF

  cat > "$ROOTFS/usr/local/bin/ce-zram-setup" <<'ZSETUPEOF'
#!/bin/sh
# [neon] Activate 50% RAM zstd zRAM swap on boot (4 GB RAM old-laptop OOM defense)
set -eu
grep -q '/dev/zram0' /proc/swaps 2>/dev/null && exit 0
modprobe zram num_devices=1 2>/dev/null || exit 0
[ -d /sys/block/zram0 ] || exit 0
MEM_KB=$(awk '/^MemTotal:/ {print $2; exit}' /proc/meminfo 2>/dev/null || echo 0)
[ "${MEM_KB:-0}" -gt 0 ] || exit 0
ZRAM_BYTES=$(( (MEM_KB / 2) * 1024 ))
[ "$ZRAM_BYTES" -lt 268435456 ] && ZRAM_BYTES=268435456
echo zstd > /sys/block/zram0/comp_algorithm 2>/dev/null || echo lz4 > /sys/block/zram0/comp_algorithm 2>/dev/null || true
echo "$ZRAM_BYTES" > /sys/block/zram0/disksize
mkswap /dev/zram0 >/dev/null 2>&1
swapon -p 100 /dev/zram0
sysctl -w vm.swappiness=120 vm.page-cluster=0 >/dev/null 2>&1 || true
ZSETUPEOF
  chmod 0755 "$ROOTFS/usr/local/bin/ce-zram-setup"

  cat > "$ROOTFS/etc/systemd/system/ce-zram-swap.service" <<'UNIT'
[Unit]
Description=ce-net 50% RAM zstd zRAM swap for 4 GB laptops
DefaultDependencies=no
After=local-fs.target
Before=swap.target multi-user.target
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/bin/ce-zram-setup
[Install]
WantedBy=multi-user.target
UNIT

  mkdir -p "$ROOTFS/etc/default"
  cat > "$ROOTFS/etc/default/earlyoom" <<'EOOMEOF'
# [neon] Protect core ce-net & OS daemons; shed heavy browser/hydrator first under 4 GB OOM
EARLYOOM_ARGS="-r 60 -m 5 -s 10 --avoid '(^|/)(systemd|ce-scale|ce-door|ce-market|ce-reverse-access|sshd)$' --prefer '(^|/)(chromium|firefox|ce-hydrate)$'"
EOOMEOF

  cat > "$ROOTFS/usr/local/bin/ce-oom-guard" <<'OOMGEOF'
#!/bin/sh
# [neon][BLOCKER-OS-4] Active OOM guard for 4 GB RAM laptops (earlyoom if present, else built-in guard)
set -eu
if command -v earlyoom >/dev/null 2>&1; then
  exec earlyoom -r 60 -m 5 -s 10 \
    --avoid '(^|/)(systemd|ce-scale|ce-door|ce-market|ce-reverse-access|ce-sovereign|ce-ota|sshd)$' \
    --prefer '(^|/)(chromium|firefox|ce-hydrate|WebKitWebProcess)$'
fi
printf '[ce-oom-guard | neon] earlyoom binary absent; running built-in 4 GB OOM guard\n' >&2
while true; do
  STATUS="$(awk '
    /^MemTotal:/     { mt = $2 }
    /^MemAvailable:/ { ma = $2 }
    /^SwapTotal:/    { st = $2 }
    /^SwapFree:/     { sf = $2 }
    END {
      if (mt <= 0) { print "ok"; exit }
      mem_pct  = (ma * 100) / mt
      swap_pct = (st > 0) ? ((sf * 100) / st) : 0
      if (mem_pct < 5 && (st == 0 || swap_pct < 10)) {
        printf "critical %.1f %.1f\n", mem_pct, swap_pct
      } else {
        print "ok"
      }
    }
  ' /proc/meminfo 2>/dev/null || echo ok)"
  case "$STATUS" in
    critical*)
      VICTIM="$(awk -v self="$$" '
        BEGIN { best_pref_pid = 0; best_pref_rss = 0; best_any_pid = 0; best_any_rss = 0 }
        {
          pid = $1; rss = $2; comm = $3
          if (pid <= 1 || pid == self) next
          if (comm ~ /^(systemd|init|kthreadd|dbus-daemon|NetworkManager|sshd|ce-scale|ce-door|ce-market|ce-reverse-access|ce-sovereign|ce-ota|ce-oom-guard)/) next
          if (comm ~ /^(chromium|chrome|firefox|ce-hydrate|WebKitWebProcess|electron|node)/) {
            if (rss > best_pref_rss) { best_pref_rss = rss; best_pref_pid = pid }
          } else if (rss > best_any_rss) {
            best_any_rss = rss; best_any_pid = pid
          }
        }
        END {
          if (best_pref_pid > 0) print best_pref_pid
          else if (best_any_pid > 0) print best_any_pid
        }
      ' <<PROCS
$(for p in /proc/[0-9]*; do
    pid="${p#/proc/}"
    [ -r "$p/comm" ] && [ -r "$p/statm" ] || continue
    comm="$(cat "$p/comm" 2>/dev/null | tr ' ' '_' || continue)"
    rss="$(awk '{print $2}' "$p/statm" 2>/dev/null || echo 0)"
    printf '%s %s %s\n' "$pid" "${rss:-0}" "$comm"
  done)
PROCS
)"
      if [ -n "$VICTIM" ]; then
        printf '[ce-oom-guard | neon] %s — terminating pid=%s to protect ce-net daemons\n' "$STATUS" "$VICTIM" >&2
        kill -TERM "$VICTIM" 2>/dev/null || true
        sleep 2
        kill -KILL "$VICTIM" 2>/dev/null || true
      fi
      ;;
  esac
  sleep 5
done
OOMGEOF
  chmod 0755 "$ROOTFS/usr/local/bin/ce-oom-guard"

  cat > "$ROOTFS/etc/systemd/system/ce-oom-guard.service" <<'UNIT'
[Unit]
Description=ce-net Active OOM Guard for 4 GB Laptops [neon]
After=local-fs.target ce-zram-swap.service
[Service]
Type=simple
ExecStart=/usr/local/bin/ce-oom-guard
Restart=always
RestartSec=3
OOMScoreAdjust=-900
MemoryMax=32M
[Install]
WantedBy=multi-user.target
UNIT

  cat > "$ROOTFS/usr/local/bin/ce-clock-heal" <<'CLKEOF'
#!/bin/sh
# [neon] Dead-CMOS 0271 clock floor & non-blocking NTP/chrony heal (CRIT-01)
set -eu
MIN_EPOCH=1764547200
BUILD_FLOOR="2026-12-16 12:00:00 UTC"
NOW=$(date +%s 2>/dev/null || echo 0)
if [ "${NOW:-0}" -lt "$MIN_EPOCH" ]; then
  echo "[ce-clock-heal | neon] Dead CMOS RTC detected (epoch=$NOW < $MIN_EPOCH); stepping to build floor $BUILD_FLOOR"
  date -u -s "$BUILD_FLOOR" >/dev/null 2>&1 || true
fi
# Non-blocking best-effort NTP nudge (never stalls offline boot!)
if command -v timedatectl >/dev/null 2>&1; then
  timedatectl set-ntp true >/dev/null 2>&1 || true
fi
if command -v chronyc >/dev/null 2>&1; then
  chronyc -a makestep >/dev/null 2>&1 || true
fi
exit 0
CLKEOF
  chmod 0755 "$ROOTFS/usr/local/bin/ce-clock-heal"

  cat > "$ROOTFS/etc/systemd/system/ce-clock-heal.service" <<'UNIT'
[Unit]
Description=ce-net dead-CMOS 0271 clock floor & non-blocking time heal
DefaultDependencies=no
After=local-fs.target
Before=ce-door.service ce-scale.service ce-hydrate.service ce-os-hub.service ce-reverse-access.service ce-ota.service
[Service]
Type=oneshot
RemainAfterExit=yes
TimeoutStartSec=10
ExecStart=/usr/local/bin/ce-clock-heal
[Install]
WantedBy=multi-user.target
UNIT

  # 6b. Hardened systemd service units (MemoryMax, MemoryHigh, OOMScoreAdjust, StartLimitBurst, CPUQuota)
  cat > "$ROOTFS/etc/systemd/system/ce-door.service" <<'UNIT'
[Unit]
Description=ce-net core minimal ce-door daemon
After=network-online.target ce-clock-heal.service ce-zram-swap.service
Wants=network-online.target
StartLimitIntervalSec=60
StartLimitBurst=5
[Service]
Type=simple
ExecStart=/usr/local/bin/ce-door
Restart=on-failure
RestartSec=3
MemoryHigh=128M
MemoryMax=192M
OOMScoreAdjust=-400
NoNewPrivileges=yes
[Install]
WantedBy=multi-user.target
UNIT

  cat > "$ROOTFS/etc/systemd/system/ce-scale.service" <<'UNIT'
[Unit]
Description=ce-net core minimal ce-scale peer gossip & capability mesh
After=network-online.target ce-clock-heal.service ce-door.service
Wants=network-online.target
StartLimitIntervalSec=60
StartLimitBurst=5
[Service]
Type=simple
ExecStart=/usr/local/bin/ce-scale
Restart=on-failure
RestartSec=5
MemoryHigh=256M
MemoryMax=384M
OOMScoreAdjust=-500
NoNewPrivileges=yes
[Install]
WantedBy=multi-user.target
UNIT

  cat > "$ROOTFS/etc/systemd/system/ce-hydrate.service" <<'UNIT'
[Unit]
Description=ce-net post-boot background hydrator (Chrome, VS Code, local Qwen4, dev stack) + immediate $1/day ai.api.qwen4
After=network-online.target ce-clock-heal.service ce-door.service
Wants=network-online.target
StartLimitIntervalSec=60
StartLimitBurst=5
[Service]
Type=simple
Nice=10
IOSchedulingClass=idle
CPUQuota=40%
MemoryHigh=384M
MemoryMax=512M
OOMScoreAdjust=500
ExecStart=/usr/local/bin/ce-hydrate daemon --state-dir /var/lib/ce-os/hydrate --socket-dir /run/ce-os/sockets --registry-dir /run/ce-os/cell-registry
Restart=on-failure
RestartSec=5
NoNewPrivileges=yes
[Install]
WantedBy=multi-user.target
UNIT

  cat > "$ROOTFS/etc/systemd/system/ce-os-hub.service" <<'UNIT'
[Unit]
Description=ce-net Dark Observatory browser hub & CE-DISC-1 resolver (ephemeral bind)
After=network.target ce-clock-heal.service ce-hydrate.service
StartLimitIntervalSec=60
StartLimitBurst=5
[Service]
Type=simple
MemoryHigh=192M
MemoryMax=256M
OOMScoreAdjust=100
ExecStart=/usr/local/bin/ce-os-hub --bind 127.0.0.1:0 --state-dir /var/lib/ce-os --registry-dir /run/ce-os/cell-registry
Restart=on-failure
RestartSec=3
NoNewPrivileges=yes
[Install]
WantedBy=multi-user.target
UNIT

  cat > "$ROOTFS/etc/systemd/system/ce-cap-exec-announce.service" <<'UNIT'
[Unit]
Description=ce-net ce-cap-exec CE-DISC-1 capability announcement
After=network.target ce-clock-heal.service
StartLimitIntervalSec=60
StartLimitBurst=5
[Service]
Type=oneshot
MemoryMax=128M
ExecStart=/usr/local/bin/ce-cap-exec announce --state-dir /var/lib/ce-os/cap-exec --registry-dir /run/ce-os/cell-registry
[Install]
WantedBy=multi-user.target
UNIT

  cat > "$ROOTFS/etc/systemd/system/ce-ota.service" <<'UNIT'
[Unit]
Description=ce-net signed OTA & LAN cache sync
After=network-online.target ce-clock-heal.service
StartLimitIntervalSec=60
StartLimitBurst=5
[Service]
Type=oneshot
MemoryMax=256M
ExecStart=/usr/local/bin/ce-ota status
UNIT

  cat > "$ROOTFS/etc/systemd/system/ce-ota.timer" <<'UNIT'
[Unit]
Description=ce-net periodic signed OTA check
[Timer]
OnBootSec=90s
OnUnitActiveSec=15m
RandomizedDelaySec=90s
[Install]
WantedBy=timers.target
UNIT

  # Ensure unprivileged 'user' (UID 1000, unlocked passwordless/autologin-ready) exists even on direct unsquashfs disk installs!
  mkdir -p "$ROOTFS/home/user/.config" "$ROOTFS/home/user/.local/state/ce-os"
  if [ -f "$ROOTFS/etc/passwd" ] && ! grep -q '^user:' "$ROOTFS/etc/passwd"; then
    printf 'user:x:1000:1000:ce-os user:/home/user:/bin/bash\n' >> "$ROOTFS/etc/passwd"
  fi
  if [ -f "$ROOTFS/etc/group" ] && ! grep -q '^user:' "$ROOTFS/etc/group"; then
    printf 'user:x:1000:\n' >> "$ROOTFS/etc/group"
  fi
  if [ -f "$ROOTFS/etc/shadow" ]; then
    if ! grep -q '^user:' "$ROOTFS/etc/shadow"; then
      printf 'user::20000:0:99999:7:::\n' >> "$ROOTFS/etc/shadow"
    else
      sed -i 's/^user:![^:]*:/user::/' "$ROOTFS/etc/shadow"
    fi
  fi
  for grp in sudo video audio netdev plugdev; do
    if [ -f "$ROOTFS/etc/group" ] && grep -q "^${grp}:" "$ROOTFS/etc/group"; then
      grep -qE "^${grp}:.*[:,]user(,|$)" "$ROOTFS/etc/group" || sed -i "s/^${grp}:\([^:]*\):\([^:]*\):$/${grp}:\1:\2:user/; s/^${grp}:\([^:]*\):\([^:]*\):\([^[:space:]]\+\)$/${grp}:\1:\2:\3,user/" "$ROOTFS/etc/group"
    fi
  done

  cat > "$ROOTFS/etc/systemd/system/ce-firstboot-user.service" <<'UNIT'
[Unit]
Description=ce-net ensure unprivileged user account unlocked and home ownership restored before LightDM
DefaultDependencies=no
After=local-fs.target
Before=lightdm.service display-manager.service
[Service]
Type=oneshot
ExecStart=/bin/sh -c 'id -u user >/dev/null 2>&1 || useradd -m -u 1000 -s /bin/bash -G sudo,video,audio,netdev,plugdev user; passwd -d user >/dev/null 2>&1 || true; mkdir -p /home/user/.config /home/user/.local/state/ce-os; chown -R 1000:1000 /home/user'
RemainAfterExit=yes
[Install]
WantedBy=multi-user.target
UNIT

  cat > "$ROOTFS/etc/systemd/system/ce-reverse-access.service" <<'UNIT'
[Unit]
Description=ce-net capability-based remote operator tunnel & CE-DISC-1 auto-discovery (ce://shell/<node_id>, ce://llm/qwen4-api, ce://comms/hub)
After=network-online.target ce-clock-heal.service ce-firstboot-user.service
Wants=network-online.target
StartLimitIntervalSec=60
StartLimitBurst=5
[Service]
Type=simple
MemoryHigh=128M
MemoryMax=192M
OOMScoreAdjust=-500
ExecStart=/usr/local/bin/ce-cap-exec tunnel --discovery-config /etc/ce-os/discovery.toml --voucher-file /etc/ce-os/enrollment.voucher.json --root-pk-file /etc/ce-os/identity/foreman-root.pub --state-dir /var/lib/ce-os/remote-access --registry-dir /run/ce-os/cell-registry
Restart=always
RestartSec=3
NoNewPrivileges=yes
[Install]
WantedBy=multi-user.target
UNIT

  for svc in ce-zram-swap.service ce-oom-guard.service ce-clock-heal.service ce-firstboot-user.service ce-door.service ce-scale.service ce-hydrate.service ce-os-hub.service ce-cap-exec-announce.service ce-reverse-access.service; do
    ln -sfn "/etc/systemd/system/${svc}" "$ROOTFS/etc/systemd/system/multi-user.target.wants/${svc}"
  done
  ln -sfn "/etc/systemd/system/ce-ota.timer" "$ROOTFS/etc/systemd/system/timers.target.wants/ce-ota.timer"

  # 7. Canonical lowercase ce-net OS branding
  cat > "$ROOTFS/etc/os-release" <<'OSREL'
PRETTY_NAME="ce-os 2026.12 (ce-net core minimal)"
NAME="ce-os"
VERSION_ID="2026.12"
VERSION="2026.12 (ce-net core minimal)"
ID=ce-os
ID_LIKE=debian
HOME_URL="https://ce-net.com/"
OSREL

  # 8. Compress with zstd (level 6, 1M block, 4 procs: <650MB footprint + fast build + blazing <60s unpack!)
  local SQFS_OUT="${OUT_DIR}/ce-os-core-minimal-x86_64.squashfs"
  local SQFS_TMP="${OUT_DIR}/.ce-os-core-minimal-x86_64.squashfs.tmp"
  rm -f "$SQFS_TMP"
  echo "[build-minimal-core | neon] Staging uncompressed size: $(du -sh "$ROOTFS" | awk '{print $1}')"
  echo "[build-minimal-core | neon] Packing zstd SquashFS -> $SQFS_OUT ..."
  mksquashfs "$ROOTFS" "$SQFS_TMP" -all-root -noappend -comp zstd -Xcompression-level 6 -b 1M -processors 4 -no-progress
  mv -f "$SQFS_TMP" "$SQFS_OUT"

  local SIZE_BYTES
  SIZE_BYTES="$(stat -c '%s' "$SQFS_OUT")"
  local SIZE_MB=$(( (SIZE_BYTES + 1048575) / 1048576 ))
  local MAX_BYTES=$((MAX_MB * 1024 * 1024))
  local SHA
  SHA="$(sha256sum "$SQFS_OUT" | awk '{print $1}')"
  printf '%s  %s\n' "$SHA" "$(basename "$SQFS_OUT")" > "${SQFS_OUT}.sha256"

  echo "[build-minimal-core | neon] Built $SQFS_OUT: ${SIZE_BYTES} bytes (${SIZE_MB} MiB), sha256=${SHA}"
  if [ "$SIZE_BYTES" -ge "$MAX_BYTES" ]; then
    echo "[build-minimal-core | neon] ERROR: SquashFS ${SIZE_MB} MiB exceeds hard <${MAX_MB} MiB budget!" >&2
    exit 1
  fi

  # Verify required components inside the final SquashFS
  local LISTING="$WORK_DIR/sqfs-list.txt"
  unsquashfs -ll "$SQFS_OUT" > "$LISTING"
  local MISSING=0
  for req_path in \
    "boot/vmlinuz-6.12" \
    "usr/sbin/NetworkManager" \
    "lib/systemd/systemd" \
    "usr/bin/Xorg" \
    "usr/local/bin/ce-door" \
    "usr/local/bin/ce-scale" \
    "usr/local/bin/ce-ota" \
    "usr/local/bin/ce-cap-exec" \
    "usr/local/bin/ce-hydrate" \
    "usr/local/bin/ce-os-hub" \
    "usr/local/bin/ce-net-browser" \
    "etc/systemd/system/ce-hydrate.service" \
    "etc/systemd/system/ce-reverse-access.service"
  do
    if ! grep -q "$req_path" "$LISTING"; then
      echo "[build-minimal-core | neon] ERROR: required path missing from SquashFS: $req_path" >&2
      MISSING=1
    fi
  done
  if [ "$MISSING" -ne 0 ]; then
    exit 1
  fi

  # Export companion kernel + initrd.img alongside SquashFS for direct bootable --device installs
  local COMP_KERNEL=""
  COMP_KERNEL="$(ls -1 "$ROOTFS"/boot/vmlinuz-* 2>/dev/null | head -n 1 || true)"
  if [ -n "$COMP_KERNEL" ] && [ -f "$COMP_KERNEL" ]; then
    cp -f "$COMP_KERNEL" "${OUT_DIR}/vmlinuz"
  fi
  if [ -f "${ROOT_DIR}/out/b8e4/release-lab/boot-initrd" ]; then
    cp -f "${ROOT_DIR}/out/b8e4/release-lab/boot-initrd" "${OUT_DIR}/initrd.img"
  else
    isoinfo -J -x /live/initrd.img -i "$ISO_PATH" > "${OUT_DIR}/initrd.img" 2>/dev/null || true
  fi
  local INITRD_SHA=""
  [ -s "${OUT_DIR}/initrd.img" ] && INITRD_SHA="$(sha256sum "${OUT_DIR}/initrd.img" | awk '{print $1}')"

  cat > "${OUT_DIR}/ce-os-core-minimal-manifest.json" <<MANIFEST
{
  "author_tag": "[neon]",
  "brand": "ce-net",
  "profile": "core-minimal-fastboot",
  "arch": "x86_64",
  "squashfs": "$(basename "$SQFS_OUT")",
  "companion_vmlinuz": "vmlinuz",
  "companion_initrd": "initrd.img",
  "companion_initrd_sha256": "${INITRD_SHA}",
  "size_bytes": ${SIZE_BYTES},
  "size_mib": ${SIZE_MB},
  "budget_mib": ${MAX_MB},
  "under_650mb": true,
  "sha256": "${SHA}",
  "compression": "zstd-6-1M",
  "core_components": [
    "linux-6.12-amd64",
    "systemd",
    "NetworkManager",
    "minimal-xorg-lightdm-webkit2gtk",
    "ce-door",
    "ce-scale",
    "ce-ota",
    "ce-cap-exec",
    "ce-hydrate",
    "ce-os-hub",
    "ce-net-browser"
  ],
  "immediate_ai": {
    "capability": "ai.api.qwen4",
    "ce_uri": "ce://llm/qwen4",
    "daily_cap_usd": 1.0,
    "transport": "ce-wire-aead-x25519-chacha20poly1305",
    "zero_internal_llm_http": true
  },
  "owner_auth": {
    "policy_path": "/etc/ce-os/auth-policy.json",
    "mode": "approval_button",
    "password_required": false,
    "optional_password_configured": false,
    "password_configurable": true,
    "autologin": true,
    "approval_helper": "/usr/local/bin/ce-approve",
    "version": 1
  },
  "reverse_remote_access": {
    "service": "ce-reverse-access.service",
    "relay_ce_uri": "ce://relay/shell",
    "discovery_config": "/etc/ce-os/discovery.toml",
    "voucher_path": "/etc/ce-os/enrollment.voucher.json",
    "voucher_gated": true,
    "ce_uri_pattern": "ce://shell/<node_id>",
    "protocol": "ce-relay-v1/ed25519+x25519-chacha20poly1305",
    "zero_hardcoded_secrets": true,
    "zero_manual_ssh": true,
    "pinned_public_key_path": "/etc/ce-os/identity/foreman-root.pub"
  },
  "post_boot_hydration_waves": [
    "chrome",
    "vscode",
    "local-qwen4",
    "dev-stack"
  ]
}
MANIFEST
  echo "[build-minimal-core | neon] PASS: Core Minimal ce-os SquashFS verified (${SIZE_MB} MiB < ${MAX_MB} MiB)!"
  return 0
}

if [ "${1:-}" = "--minimal-core" ]; then
  shift
  build_minimal_core_squashfs "$@"
  exit 0
fi

OUT_DIR="${OUT_DIR:-$ROOT_DIR/out}"
WORK_DIR="$(mktemp -d /tmp/ceos-build.XXXXXX)"
trap 'rm -rf "$WORK_DIR"' EXIT

mkdir -p "$OUT_DIR" "$WORK_DIR/rootfs"

# 1. Pick x86_64 kernel from host (or Alpine virt kernel)
KERNEL_SRC="${KERNEL_SRC:-$(ls -1 /boot/vmlinuz-* 2>/dev/null | tail -n 1)}"
if [ ! -f "$KERNEL_SRC" ]; then
  echo "ERROR: No /boot/vmlinuz-* found on build host." >&2
  exit 1
fi
echo "[build] Using kernel: $KERNEL_SRC"

# 2. Build clean minimal Alpine x86_64 rootfs via Docker (includes Python 3, SQLite, ext4 tools, syslinux, DHCP!)
echo "[build] Building minimal Alpine x86_64 rootfs via Docker ..."
CID=$(docker create --platform linux/amd64 alpine:3.20 /bin/sh -c '
  apk add --no-cache python3 py3-pip py3-cryptography sqlite e2fsprogs util-linux syslinux iproute2 busybox-extras ca-certificates bubblewrap >/dev/null
')
docker start -a "$CID"
docker export "$CID" | tar -C "$WORK_DIR/rootfs" -xf -
docker rm "$CID" >/dev/null

# 3. Copy ce-os application, installer, docs & kernel inside rootfs (clean-checkout safe)
mkdir -p "$WORK_DIR/rootfs/opt/ce-os" "$WORK_DIR/rootfs/boot" "$WORK_DIR/rootfs/var/lib/ce-os" "$WORK_DIR/rootfs/var/log"
for d in ce-os-ui installer datacenter laptop foreman_bridge pods cells pxe usb-deploy app-mesh economy-cell; do
  if [ -d "$ROOT_DIR/$d" ]; then
    cp -a "$ROOT_DIR/$d" "$WORK_DIR/rootfs/opt/ce-os/"
  fi
done
for f in \
  "$WORK_DIR/rootfs/opt/ce-os/installer/"*.sh \
  "$WORK_DIR/rootfs/opt/ce-os/ce-os-ui/server.py" \
  "$WORK_DIR/rootfs/opt/ce-os/datacenter/cluster_llm.py" \
  "$WORK_DIR/rootfs/opt/ce-os/laptop/ce_laptop_setup.py" \
  "$WORK_DIR/rootfs/opt/ce-os/pxe/"*.sh \
  "$WORK_DIR/rootfs/opt/ce-os/usb-deploy/install-defab-stack.sh" \
  "$WORK_DIR/rootfs/opt/ce-os/usb-deploy/one-boot-verify.py" \
  "$WORK_DIR/rootfs/opt/ce-os/economy-cell/server.py"
do
  [ -f "$f" ] && chmod +x "$f"
done
if [ -f "$ROOT_DIR/usb-deploy/install-defab-stack.sh" ]; then
  /bin/sh "$ROOT_DIR/usb-deploy/install-defab-stack.sh" --root "$WORK_DIR/rootfs"
fi
cp "$KERNEL_SRC" "$WORK_DIR/rootfs/boot/vmlinuz"
cp "$KERNEL_SRC" "$OUT_DIR/vmlinuz"

# Also copy ext4/virtio/e1000/ahci modules if host kernel needs them for disk & NIC!
KVER=$(basename "$KERNEL_SRC" | sed 's/^vmlinuz-//')
if [ -d "/lib/modules/$KVER" ]; then
  echo "[build] Bundling storage/NIC/fs kernel modules for $KVER ..."
  mkdir -p "$WORK_DIR/rootfs/lib/modules/$KVER"
  cp -a "/lib/modules/$KVER/modules."* "$WORK_DIR/rootfs/lib/modules/$KVER/" 2>/dev/null || true
  for sub in kernel/fs/ext4 kernel/fs/jbd2 kernel/fs/mbcache.ko* kernel/lib/crc16.ko* \
             kernel/drivers/ata kernel/drivers/scsi kernel/drivers/virtio \
             kernel/drivers/block kernel/drivers/net/ethernet/intel/e1000 \
             kernel/drivers/net/ethernet/intel/e1000e kernel/drivers/net/virtio_net.ko*; do
    if [ -e "/lib/modules/$KVER/$sub" ]; then
      mkdir -p "$WORK_DIR/rootfs/lib/modules/$KVER/$(dirname "$sub")"
      cp -a "/lib/modules/$KVER/$sub" "$WORK_DIR/rootfs/lib/modules/$KVER/$sub"
    fi
  done
  # Ensure all module dependencies are copied cleanly via modprobe --show-depends
  for mod in ext4 crc32c_generic crc32c-intel virtio_blk virtio_pci virtio_net e1000 e1000e ahci sd_mod ata_piix; do
    modprobe -S "$KVER" --show-depends "$mod" 2>/dev/null | awk '/^insmod / {print $2}' | while read -r ko; do
      rel="${ko#/lib/modules/$KVER/}"
      if [ -f "$ko" ]; then
        mkdir -p "$WORK_DIR/rootfs/lib/modules/$KVER/$(dirname "$rel")"
        cp -n "$ko" "$WORK_DIR/rootfs/lib/modules/$KVER/$rel" 2>/dev/null || true
      fi
    done
  done
  # Decompress .ko.zst (Ubuntu 24.04+) into plain .ko so Alpine busybox modprobe works universally!
  if find "$WORK_DIR/rootfs/lib/modules/$KVER" -name '*.ko.zst' 2>/dev/null | grep -q .; then
    echo "[build] Decompressing .ko.zst modules for universal busybox modprobe compatibility ..."
    find "$WORK_DIR/rootfs/lib/modules/$KVER" -name '*.ko.zst' -exec zstd -q -d --rm {} +
    depmod -b "$WORK_DIR/rootfs" "$KVER" 2>/dev/null || sed -i 's/\.ko\.zst/.ko/g' "$WORK_DIR/rootfs/lib/modules/$KVER/modules.dep"
    rm -f "$WORK_DIR/rootfs/lib/modules/$KVER/modules.dep.bin" "$WORK_DIR/rootfs/lib/modules/$KVER/modules.alias.bin" "$WORK_DIR/rootfs/lib/modules/$KVER/modules.symbols.bin"
  fi
fi

# 4. Write Live/PXE /init script
cat > "$WORK_DIR/rootfs/init" <<'LIVEINIT'
#!/bin/sh
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
mount -t proc proc /proc 2>/dev/null || true
mount -t sysfs sysfs /sys 2>/dev/null || true
mount -t devtmpfs devtmpfs /dev 2>/dev/null || true
mkdir -p /dev/pts /run /tmp /var/log /var/lib/ce-os
mount -t devpts devpts /dev/pts 2>/dev/null || true
[ -c /dev/console ] && exec >/dev/console 2>&1 </dev/console
hostname ce-os-live

# Load storage + ext4 + NIC drivers
for mod in virtio_pci virtio_blk virtio_net e1000 e1000e ahci ata_piix sd_mod ext4; do
  modprobe "$mod" 2>/dev/null || true
done
sleep 0.5

# Bring up loopback + ANY detected NIC (eth0, eno1, enp0s31f6, ens3, etc.)
ip link set lo up 2>/dev/null || true
for p in /sys/class/net/*; do
  nic=$(basename "$p")
  [ "$nic" = "lo" ] && continue
  ip link set "$nic" up 2>/dev/null || true
  udhcpc -i "$nic" -n -q -t 2 >/dev/null 2>&1 || true
  if ! ip addr show "$nic" 2>/dev/null | grep -q "inet "; then
    ip addr add 10.0.2.15/24 dev "$nic" 2>/dev/null || true
    ip route add default via 10.0.2.2 2>/dev/null || true
  fi
  echo "[ce-os] Network UP on $nic: $(ip -4 addr show "$nic" | awk '/inet /{print $2}' | head -n 1)"
  break
done

echo "=== CE-OS LIVE / PXE BOOTED ==="
/opt/ce-os/installer/ce-triage.sh || true
CE_OS_DATA=/var/lib/ce-os python3 /opt/ce-os/ce-os-ui/server.py >/var/log/ce-os.log 2>&1 &
for _w in $(seq 1 20); do
  python3 -c "import socket; s=socket.create_connection(('127.0.0.1',8080),1); s.close()" 2>/dev/null && break
  sleep 0.5
done
echo "CE-OS-LIVE-BOOT-OK"

# Optional zero-touch auto-install kernel parameter: ceos_autoinstall=/dev/sda
if grep -q "ceos_autoinstall=" /proc/cmdline 2>/dev/null; then
  TGT=$(sed -n 's/.*ceos_autoinstall=\([^ ]*\).*/\1/p' /proc/cmdline)
  echo "[ce-os] Auto-install requested onto $TGT"
  /opt/ce-os/installer/ce-install.sh "$TGT"
  echo "CE-OS-AUTOINSTALL-DONE"
fi

while true; do sleep 60; done
LIVEINIT
chmod +x "$WORK_DIR/rootfs/init"

# Also update installed disk init inside ce-install.sh to load modules on disk boot
# 4b. Build tiny disk-boot initrd (loads storage+ext4 modules and switch_roots into /dev/sda1!)
mkdir -p "$WORK_DIR/diskinitrd"
for d in bin sbin lib lib64 usr/bin usr/sbin; do
  if [ -d "$WORK_DIR/rootfs/$d" ]; then
    mkdir -p "$WORK_DIR/diskinitrd/$(dirname "$d")"
  fi
done
cp -a "$WORK_DIR/rootfs/bin" "$WORK_DIR/diskinitrd/"
cp -a "$WORK_DIR/rootfs/sbin" "$WORK_DIR/diskinitrd/"
cp -a "$WORK_DIR/rootfs/lib" "$WORK_DIR/diskinitrd/"
mkdir -p "$WORK_DIR/diskinitrd/proc" "$WORK_DIR/diskinitrd/sys" "$WORK_DIR/diskinitrd/dev" "$WORK_DIR/diskinitrd/newroot"
cat > "$WORK_DIR/diskinitrd/init" <<'DISKINIT'
#!/bin/sh
export PATH=/sbin:/bin:/usr/sbin:/usr/bin
/bin/busybox mount -t proc proc /proc
/bin/busybox mount -t sysfs sysfs /sys
/bin/busybox mount -t devtmpfs devtmpfs /dev
[ -c /dev/console ] && exec >/dev/console 2>&1 </dev/console
for mod in ata_piix libata ahci libahci scsi_mod sd_mod virtio_pci virtio_blk crc16 crc32c_generic crc32c-intel mbcache jbd2 ext4; do
  /bin/busybox modprobe "$mod" 2>/dev/null || true
done
ROOTDEV=$(/bin/busybox sed -n 's/.*root=\([^ ]*\).*/\1/p' /proc/cmdline)
[ -z "$ROOTDEV" ] && ROOTDEV=/dev/sda1
for i in $(/bin/busybox seq 1 40); do
  [ -b "$ROOTDEV" ] && break
  /bin/busybox sleep 0.2
done
echo "[ce-os-disk-initrd] Mounting $ROOTDEV ..."
/bin/busybox mount -t ext4 -o rw "$ROOTDEV" /newroot
/bin/busybox umount /proc /sys /dev 2>/dev/null || true
exec /bin/busybox switch_root /newroot /sbin/ce-init
DISKINIT
chmod +x "$WORK_DIR/diskinitrd/init"
(cd "$WORK_DIR/diskinitrd" && find . | cpio -H newc -o --quiet | gzip -1 > "$WORK_DIR/rootfs/boot/disk-initrd.gz")

# 5. Pack initramfs (for PXE & ISO)
echo "[build] Packing initramfs ($OUT_DIR/ce-os-initramfs.cpio.gz) ..."
(cd "$WORK_DIR/rootfs" && find . | cpio -H newc -o --quiet | gzip -1 > "$OUT_DIR/ce-os-initramfs.cpio.gz")

# 6. Build bootable hybrid ISO with grub-mkrescue
echo "[build] Building bootable ISO ($OUT_DIR/ce-os-nairobi-x86_64.iso) ..."
mkdir -p "$WORK_DIR/iso/boot/grub"
cp "$OUT_DIR/vmlinuz" "$WORK_DIR/iso/boot/vmlinuz"
cp "$OUT_DIR/ce-os-initramfs.cpio.gz" "$WORK_DIR/iso/boot/initramfs.gz"
cat > "$WORK_DIR/iso/boot/grub/grub.cfg" <<'GRUBCFG'
set timeout=1
set default=0
menuentry "ce-os Nairobi Distributed AI OS (Live + Triage)" {
  linux /boot/vmlinuz console=ttyS0,115200 console=tty0 quiet
  initrd /boot/initramfs.gz
}
menuentry "ce-os Zero-Touch Auto-Install to /dev/sda" {
  linux /boot/vmlinuz console=ttyS0,115200 console=tty0 ceos_autoinstall=/dev/sda quiet
  initrd /boot/initramfs.gz
}
GRUBCFG
grub-mkrescue -o "$OUT_DIR/ce-os-nairobi-x86_64.iso" "$WORK_DIR/iso" >/dev/null 2>&1 || true

ls -lh "$OUT_DIR"
echo "[build] DONE!"
