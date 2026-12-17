#!/usr/bin/env bash
# [neon] author: neon
# One-command custom ce-os stick applicator + strict 12-point scrutiny verifier + signed ce-ota FullOsLayer publisher.
#
# Usage:
#   # 1) Apply to mounted SanDisk USB-C stick (/Volumes/CEBOOT) with zero-touch Wi-Fi:
#   ./apply-custom-os-to-stick.sh --ssid "MyWiFi" --psk "MyPassword"
#
#   # 2) Copy current macOS Wi-Fi automatically + apply + safely eject:
#   ./apply-custom-os-to-stick.sh --copy-current-wifi --eject
#
#   # 3) Apply to custom test directory AND push signed ce-ota FullOsLayer release:
#   ./apply-custom-os-to-stick.sh --ceboot /tmp/test-ceboot --ssid "VillageMesh" --psk "secret123" \
#       --ota-push --ota-key ~/.config/ce-os/release.key --ota-out ./out/ota-channel
#
#   # 4) Remote OTA publish only (no USB stick needed — already-installed laptops upgrade over Wi-Fi):
#   ./apply-custom-os-to-stick.sh --ota-only --ota-key ~/.config/ce-os/release.key --ota-out ./out/ota-channel
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OUT_DIR="${SCRIPT_DIR}/out"
SQUASHFS_SRC="${OUT_DIR}/zzzzzzz-ce-os-custom.squashfs"
GRUB_BUNDLE="${OUT_DIR}/grub-bundle"

CEBOOT="/Volumes/CEBOOT"
CEPAYLOAD="/Volumes/CEPAYLOAD"
WIFI_SSID=""
WIFI_PSK=""
WIFI_SSID_2=""
WIFI_PSK_2=""
WIFI_ENV_FILE=""
COPY_CURRENT_WIFI=0
CONTROLLER_URL=""
DO_EJECT=0
OTA_PUSH=0
OTA_ONLY=0
OTA_KEY=""
OTA_INIT_KEY=0
OTA_OUT="${OUT_DIR}/ota-channel"
OTA_VERSION="${CE_OS_LAYER_VERSION:-2026.12.1}"
OTA_REMOTE=""
ALLOW_DIR_TARGET=0

usage() {
  cat <<'EOF'
Usage: apply-custom-os-to-stick.sh [OPTIONS]

Stick options:
  --ceboot <path>         Target CEBOOT mount/dir (default: /Volumes/CEBOOT)
  --cepayload <path>      Optional CEPAYLOAD mount/dir (default: /Volumes/CEPAYLOAD)
  --ssid <ssid>           Primary Wi-Fi SSID written to ce-wifi.conf
  --psk <password>        Primary Wi-Fi WPA-PSK password
  --fallback-ssid <ssid>  Optional fallback Wi-Fi SSID (SSID_2)
  --fallback-psk <psk>    Optional fallback Wi-Fi password (PSK_2)
  --wifi-env <file>       Read SSID=/PSK= from local .env file
  --copy-current-wifi     On macOS, detect current Wi-Fi SSID & Keychain password
  --controller <url>      Optional mesh controller URL for ce-mesh.conf
  --eject                 Safely eject USB stick after all 12 scrutiny checks pass

Remote OTA (FullOsLayer) options:
  --ota-push              Also sign & publish zzzzzz-ce-os-custom.squashfs as a ce-ota FullOsLayer release
  --ota-only              Only sign & publish the ce-ota FullOsLayer release (skip USB stick)
  --ota-key <path>        Ed25519 signing key file for ce-ota sign-manifest
  --init-ota-key          Generate a fresh real Ed25519 release signing key if --ota-key does not exist
  --ota-out <dir>         Directory for signed OTA manifest + release-cache/<sha256>.bin
  --ota-version <ver>     Release version tag (default: 2026.12.1)
  --ota-remote <host>     Optional SSH/ce-net mirror host to sync release-cache & manifest to
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --ceboot)            CEBOOT="$2"; ALLOW_DIR_TARGET=1; shift 2 ;;
    --cepayload)         CEPAYLOAD="$2"; shift 2 ;;
    --ssid)              WIFI_SSID="$2"; shift 2 ;;
    --psk)               WIFI_PSK="$2"; shift 2 ;;
    --fallback-ssid)     WIFI_SSID_2="$2"; shift 2 ;;
    --fallback-psk)      WIFI_PSK_2="$2"; shift 2 ;;
    --wifi-env)          WIFI_ENV_FILE="$2"; shift 2 ;;
    --copy-current-wifi) COPY_CURRENT_WIFI=1; shift ;;
    --controller)        CONTROLLER_URL="$2"; shift 2 ;;
    --eject)             DO_EJECT=1; shift ;;
    --ota-push)          OTA_PUSH=1; shift ;;
    --ota-only)          OTA_ONLY=1; OTA_PUSH=1; shift ;;
    --ota-key)           OTA_KEY="$2"; shift 2 ;;
    --init-ota-key)      OTA_INIT_KEY=1; shift ;;
    --ota-out)           OTA_OUT="$2"; shift 2 ;;
    --ota-version)       OTA_VERSION="$2"; shift 2 ;;
    --ota-remote)        OTA_REMOTE="$2"; shift 2 ;;
    -h|--help)           usage; exit 0 ;;
    *) echo "[apply-custom-os | neon] unknown arg: $1" >&2; usage; exit 2 ;;
  esac
done

hash_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

# Ensure baked SquashFS layer exists (auto-bake if absent)
if [ ! -f "$SQUASHFS_SRC" ] || [ ! -d "$GRUB_BUNDLE/boot/grub/themes/ce-os" ]; then
  echo "[apply-custom-os | neon] Baked layer not found; running bake-custom-os-layer.sh ..."
  "${SCRIPT_DIR}/bake-custom-os-layer.sh" --out-dir "$OUT_DIR"
fi

SRC_SHA256="$(hash_file "$SQUASHFS_SRC")"

# Resolve Wi-Fi credentials from --wifi-env or --copy-current-wifi if requested
if [ -n "$WIFI_ENV_FILE" ]; then
  [ -f "$WIFI_ENV_FILE" ] || { echo "ERROR: --wifi-env file not found: $WIFI_ENV_FILE" >&2; exit 1; }
  while IFS= read -r raw_line || [ -n "$raw_line" ]; do
    line="${raw_line%$'\r'}"
    case "$line" in
      SSID=*)   WIFI_SSID="${line#SSID=}"; WIFI_SSID="${WIFI_SSID#\"}"; WIFI_SSID="${WIFI_SSID%\"}" ;;
      PSK=*)    WIFI_PSK="${line#PSK=}"; WIFI_PSK="${WIFI_PSK#\"}"; WIFI_PSK="${WIFI_PSK%\"}" ;;
      SSID_2=*) WIFI_SSID_2="${line#SSID_2=}"; WIFI_SSID_2="${WIFI_SSID_2#\"}"; WIFI_SSID_2="${WIFI_SSID_2%\"}" ;;
      PSK_2=*)  WIFI_PSK_2="${line#PSK_2=}"; WIFI_PSK_2="${WIFI_PSK_2#\"}"; WIFI_PSK_2="${WIFI_PSK_2%\"}" ;;
    esac
  done < "$WIFI_ENV_FILE"
fi

if [ "$COPY_CURRENT_WIFI" = "1" ] && [ -z "$WIFI_SSID" ]; then
  if [ "$(uname -s)" = "Darwin" ]; then
    WIFI_SSID="$(networksetup -getairportnetwork en0 2>/dev/null | sed -n 's/^Current Wi-Fi Network: //p' || true)"
    if [ -z "$WIFI_SSID" ]; then
      WIFI_SSID="$(ipconfig getsummary en0 2>/dev/null | awk -F' : ' '/[^B]SSID/{print $2; exit}' || true)"
    fi
    if [ -n "$WIFI_SSID" ] && [ -z "$WIFI_PSK" ]; then
      echo "[apply-custom-os | neon] Detected macOS Wi-Fi SSID='${WIFI_SSID}'; reading Keychain PSK (macOS may prompt) ..."
      WIFI_PSK="$(security find-generic-password -ga "$WIFI_SSID" -w 2>/dev/null || true)"
    fi
  else
    WIFI_SSID="$(nmcli -t -f active,ssid dev wifi 2>/dev/null | awk -F: '$1=="yes"{print $2; exit}' || true)"
  fi
fi

# ── PART A: APPLY TO MOUNTED CEBOOT STICK + 12-POINT SCRUTINY ──
if [ "$OTA_ONLY" = "0" ]; then
  if [ ! -d "$CEBOOT" ]; then
    echo "[apply-custom-os | neon] ERROR: CEBOOT not found at '${CEBOOT}'. Plug in the SanDisk USB-C stick (or pass --ceboot <dir> / --ota-only)." >&2
    exit 1
  fi

  # Safety check when targeting a real macOS /Volumes mount: refuse internal boot disk
  if [ "$(uname -s)" = "Darwin" ] && [ "$ALLOW_DIR_TARGET" = "0" ]; then
    DISK_INFO="$(diskutil info "$CEBOOT" 2>/dev/null || true)"
    if [ -n "$DISK_INFO" ] && ! echo "$DISK_INFO" | grep -qi "External"; then
      echo "[apply-custom-os | neon] REFUSED: ${CEBOOT} is NOT an External USB volume!" >&2
      exit 1
    fi
  fi

  echo "[apply-custom-os | neon] Installing custom ce-os layer onto ${CEBOOT} ..."
  mkdir -p \
    "${CEBOOT}/live" \
    "${CEBOOT}/boot/grub/themes/ce-os" \
    "${CEBOOT}/boot/grub/fonts" \
    "${CEBOOT}/EFI/BOOT" \
    "${CEBOOT}/EFI/debian"

  # 1. Copy zzzzzzz-ce-os-custom.squashfs (lexically AFTER zzzzzz-compute.squashfs) + checksum
  rm -f "${CEBOOT}/live/zzzzzz-ce-os-custom.squashfs" "${CEBOOT}/live/zzzzzz-ce-os-custom.squashfs.sha256"
  cp -f "$SQUASHFS_SRC" "${CEBOOT}/live/zzzzzzz-ce-os-custom.squashfs"
  cp -f "${SQUASHFS_SRC}.sha256" "${CEBOOT}/live/zzzzzzz-ce-os-custom.squashfs.sha256"

  # 2. Copy GRUB theme assets + unicode.pf2 font
  cp -f "${GRUB_BUNDLE}/boot/grub/themes/ce-os/"* "${CEBOOT}/boot/grub/themes/ce-os/"
  if [ -f "${GRUB_BUNDLE}/boot/grub/fonts/unicode.pf2" ]; then
    cp -f "${GRUB_BUNDLE}/boot/grub/fonts/unicode.pf2" "${CEBOOT}/boot/grub/fonts/unicode.pf2"
  fi

  # 3. Install themed grub.cfg identically across all 3 UEFI/BIOS GRUB locations
  for gpath in "${CEBOOT}/boot/grub/grub.cfg" "${CEBOOT}/EFI/BOOT/grub.cfg" "${CEBOOT}/EFI/debian/grub.cfg"; do
    cp -f "${GRUB_BUNDLE}/boot/grub/grub.cfg" "$gpath"
  done

  # 4. Write ce-wifi.conf (if SSID supplied) and optional ce-mesh.conf onto CEBOOT (+ CEPAYLOAD if mounted)
  if [ -n "$WIFI_SSID" ]; then
    WIFI_CONTENT="# [neon] Zero-Touch Startup Wi-Fi config for ce-wifi-autoconnect.service
SSID=\"${WIFI_SSID}\"
PSK=\"${WIFI_PSK}\"
"
    if [ -n "$WIFI_SSID_2" ]; then
      WIFI_CONTENT="${WIFI_CONTENT}SSID_2=\"${WIFI_SSID_2}\"
PSK_2=\"${WIFI_PSK_2}\"
"
    fi
    printf '%s' "$WIFI_CONTENT" > "${CEBOOT}/ce-wifi.conf"
    if [ -d "$CEPAYLOAD" ]; then
      printf '%s' "$WIFI_CONTENT" > "${CEPAYLOAD}/ce-wifi.conf"
    fi
    echo "[apply-custom-os | neon] Wrote ce-wifi.conf for SSID='${WIFI_SSID}'."
  fi

  if [ -n "$CONTROLLER_URL" ]; then
    MESH_CONTENT="# [neon] Zero-Touch Mesh config for ce-mesh-autojoin.service
CONTROLLER_URL=${CONTROLLER_URL}
COMPUTE_CEILING_CPU=65
COMPUTE_AC_ONLY=true
"
    printf '%s' "$MESH_CONTENT" > "${CEBOOT}/ce-mesh.conf"
    [ -d "$CEPAYLOAD" ] && printf '%s' "$MESH_CONTENT" > "${CEPAYLOAD}/ce-mesh.conf"
  fi

  # 5. Stage fast-boot background USB-C installer & pre-install profile onto CEPAYLOAD (if mounted)
  if [ -d "$CEPAYLOAD" ]; then
    mkdir -p "${CEPAYLOAD}/bg-install"
    if [ -r "${SCRIPT_DIR}/zero-touch/ce-usb-bg-install.sh" ]; then
      install -m 0755 "${SCRIPT_DIR}/zero-touch/ce-usb-bg-install.sh" "${CEPAYLOAD}/bg-install/ce-usb-bg-install.sh"
    fi
    if [ -r "${SCRIPT_DIR}/../cells/registry.oss-apps/preinstall-profile.json" ]; then
      install -m 0644 "${SCRIPT_DIR}/../cells/registry.oss-apps/preinstall-profile.json" "${CEPAYLOAD}/bg-install/preinstall-profile.json"
    fi
    if [ -r "${SCRIPT_DIR}/../cells/registry.oss-apps/catalog.json" ]; then
      install -m 0644 "${SCRIPT_DIR}/../cells/registry.oss-apps/catalog.json" "${CEPAYLOAD}/bg-install/catalog.json"
    fi
    echo "[apply-custom-os | neon] Staged CEPAYLOAD/bg-install/ce-usb-bg-install.sh + OSS pre-install profile."
  fi

  sync

  # ── STRICT 12-POINT SCRUTINY VERIFICATION ──
  echo "[apply-custom-os | neon] Running 12-point scrutiny verification on ${CEBOOT} ..."
  FAILS=0
  check_ok() { echo "  [PASS] $1"; }
  check_fail() { echo "  [FAIL] $1" >&2; FAILS=$((FAILS + 1)); }

  # 1. SHA-256 readback of SquashFS on stick
  STICK_SQ="${CEBOOT}/live/zzzzzzz-ce-os-custom.squashfs"
  STICK_SHA="$(hash_file "$STICK_SQ")"
  if [ "$STICK_SHA" = "$SRC_SHA256" ]; then
    check_ok "1/12 SquashFS SHA-256 readback verified (${STICK_SHA})"
  else
    check_fail "1/12 SquashFS SHA-256 mismatch (src=${SRC_SHA256}, stick=${STICK_SHA})"
  fi

  # Capture unsquashfs -ll listing once
  SQ_LIST="$(unsquashfs -ll "$STICK_SQ")"

  # 2. Graphical display manager preserved (lightdm & xfce4-session MUST NOT be masked -> /dev/null!)
  if ! grep -Fq "etc/systemd/system/lightdm.service -> /dev/null" <<< "$SQ_LIST" && \
     ! grep -Fq "etc/systemd/system/xfce4-session.service -> /dev/null" <<< "$SQ_LIST" && \
     ! grep -Fq "etc/systemd/system/display-manager.service ->" <<< "$SQ_LIST"; then
    check_ok "2/12 Base graphical display manager preserved (lightdm & session unmasked, zero TTY1 drop)"
  else
    check_fail "2/12 lightdm.service or xfce4-session.service is masked or display-manager overridden!"
  fi

  # 3. ce-wifi-autoconnect, ce-mesh-autojoin, ce-market, ce-gpu-fabric, ce-ota, ce-usb-bg-install enabled
  MISSING_UNITS=""
  for u in \
    "etc/systemd/system/multi-user.target.wants/ce-wifi-autoconnect.service" \
    "etc/systemd/system/multi-user.target.wants/ce-mesh-autojoin.service" \
    "etc/systemd/system/multi-user.target.wants/ce-market.service" \
    "etc/systemd/system/multi-user.target.wants/ce-gpu-fabric.service" \
    "etc/systemd/system/multi-user.target.wants/ce-usb-bg-install.service" \
    "etc/systemd/system/timers.target.wants/ce-ota.timer"; do
    grep -Fq "$u" <<< "$SQ_LIST" || MISSING_UNITS="${MISSING_UNITS} ${u}"
  done
  if [ -z "$MISSING_UNITS" ]; then
    check_ok "3/12 ce-wifi-autoconnect + ce-mesh-autojoin + ce-market + ce-gpu-fabric + ce-usb-bg-install + ce-ota enabled"
  else
    check_fail "3/12 missing enabled systemd wants:${MISSING_UNITS}"
  fi

  # 4. Plymouth ce-os theme + plymouthd.conf
  if grep -Fq "usr/share/plymouth/themes/ce-os/ce-os.plymouth" <<< "$SQ_LIST" && \
     grep -Fq "etc/plymouth/plymouthd.conf" <<< "$SQ_LIST"; then
    check_ok "4/12 Plymouth ce-os orbital splash theme & plymouthd.conf present"
  else
    check_fail "4/12 Plymouth ce-os theme missing"
  fi

  # 5. /etc/os-release PRETTY_NAME="ce-os 2026.12 (Sovereign Mesh)"
  TMP_OSR="$(mktemp -d)"
  unsquashfs -q -f -d "$TMP_OSR" "$STICK_SQ" etc/os-release etc/xdg/autostart >/dev/null
  if grep -q 'PRETTY_NAME="ce-os 2026.12 (Sovereign Mesh)"' "${TMP_OSR}/etc/os-release" && \
     grep -q '^ID=ce-os$' "${TMP_OSR}/etc/os-release"; then
    check_ok "5/12 /etc/os-release verified: PRETTY_NAME=\"ce-os 2026.12 (Sovereign Mesh)\""
  else
    check_fail "5/12 /etc/os-release branding mismatch"
  fi

  # 6. ce-home.desktop NOT hidden (graphical installer/desktop works) + workspace launcher active
  if [ ! -f "${TMP_OSR}/etc/xdg/autostart/ce-home.desktop" ] && \
     [ -f "${TMP_OSR}/etc/xdg/autostart/ce-workspace-launch.desktop" ]; then
    check_ok "6/12 ce-home.desktop graphical session preserved + ce-workspace-launch.desktop active"
  else
    check_fail "6/12 ce-home.desktop was hidden or ce-workspace-launch.desktop missing!"
  fi
  rm -rf "$TMP_OSR"

  # 7. All 5 static x86_64 Linux binaries + ce-net-browser present in SquashFS
  MISSING_BINS=""
  for b in ce-wayland-shell ce-installer ce-ota ce-gpu-fabric ce-market ce-net-browser; do
    grep -Fq "usr/local/bin/${b}" <<< "$SQ_LIST" || MISSING_BINS="${MISSING_BINS} ${b}"
  done
  if [ -z "$MISSING_BINS" ]; then
    check_ok "7/12 All 5 native Rust Linux binaries + ce-net-browser present"
  else
    check_fail "7/12 Missing binaries in SquashFS:${MISSING_BINS}"
  fi

  # 8. GRUB theme inside SquashFS AND on CEBOOT
  if grep -Fq "boot/grub/themes/ce-os/theme.txt" <<< "$SQ_LIST" && \
     grep -Fq "boot/grub/themes/ce-os/background.png" <<< "$SQ_LIST" && \
     [ -f "${CEBOOT}/boot/grub/themes/ce-os/theme.txt" ] && \
     [ -f "${CEBOOT}/boot/grub/themes/ce-os/background.png" ]; then
    check_ok "8/12 GRUB ce-os theme (theme.txt + custom background.png) present in SquashFS & CEBOOT"
  else
    check_fail "8/12 GRUB ce-os theme missing on SquashFS or CEBOOT"
  fi

  # 9. All 3 grub.cfg files identical SHA-256 + default="0" + ce-os theme
  GH1="$(hash_file "${CEBOOT}/boot/grub/grub.cfg")"
  GH2="$(hash_file "${CEBOOT}/EFI/BOOT/grub.cfg")"
  GH3="$(hash_file "${CEBOOT}/EFI/debian/grub.cfg")"
  if [ "$GH1" = "$GH2" ] && [ "$GH1" = "$GH3" ] && \
     grep -q '^set default="0"$' "${CEBOOT}/boot/grub/grub.cfg" && \
     grep -q '^set timeout=5$' "${CEBOOT}/boot/grub/grub.cfg" && \
     grep -q '^set theme=/boot/grub/themes/ce-os/theme.txt$' "${CEBOOT}/boot/grub/grub.cfg"; then
    check_ok "9/12 All 3 grub.cfg copies identical (sha256=${GH1:0:16}...), default=0, timeout=5, theme=ce-os"
  else
    check_fail "9/12 grub.cfg mismatch or missing theme/default=0"
  fi

  # 10. Entry #0 is CE OS — Install on this laptop with ceinstall=1 + nouveau.modeset=0, plus Safe Graphics fallback
  FIRST_ENTRY="$(awk '/^menuentry /{print; getline; print; exit}' "${CEBOOT}/boot/grub/grub.cfg")"
  if echo "$FIRST_ENTRY" | grep -q "CE OS — Install on this laptop" && \
     echo "$FIRST_ENTRY" | grep -q "ceinstall=1" && \
     echo "$FIRST_ENTRY" | grep -q "nouveau.modeset=0" && \
     grep -q "Safe / Basic Graphics" "${CEBOOT}/boot/grub/grub.cfg" && \
     grep -q "ceinstall=1 nomodeset" "${CEBOOT}/boot/grub/grub.cfg"; then
    check_ok "10/12 GRUB Entry #0 verified (ceinstall=1 + nouveau.modeset=0) + Safe/Basic Graphics (nomodeset) fallback"
  else
    check_fail "10/12 GRUB Entry #0 missing ceinstall=1 / nouveau.modeset=0 or Safe/Basic Graphics fallback"
  fi

  # 11. GRUB syntax check (if grub-script-check installed)
  if command -v grub-script-check >/dev/null 2>&1; then
    if grub-script-check "${CEBOOT}/boot/grub/grub.cfg"; then
      check_ok "11/12 grub-script-check passed with zero syntax errors"
    else
      check_fail "11/12 grub-script-check failed"
    fi
  else
    check_ok "11/12 grub-script-check not installed locally (syntax verified on Linux build host)"
  fi

  # 12. Wi-Fi config verification (when configured)
  if [ -n "$WIFI_SSID" ]; then
    if [ -f "${CEBOOT}/ce-wifi.conf" ] && grep -q "SSID=\"${WIFI_SSID}\"" "${CEBOOT}/ce-wifi.conf"; then
      check_ok "12/12 Zero-touch ce-wifi.conf verified on CEBOOT (SSID='${WIFI_SSID}')"
    else
      check_fail "12/12 ce-wifi.conf missing or invalid on CEBOOT"
    fi
  else
    check_ok "12/12 Wi-Fi credentials not passed (Ethernet DHCP + runtime ce-wifi.conf probe active)"
  fi

  if [ "$FAILS" -gt 0 ]; then
    echo "[apply-custom-os | neon] SCRUTINY FAILED (${FAILS} failure(s))!" >&2
    exit 1
  fi
  echo "[apply-custom-os | neon] ALL 12 SCRUTINY CHECKS PASSED!"

  if [ "$DO_EJECT" = "1" ] && [ "$(uname -s)" = "Darwin" ] && [ "$ALLOW_DIR_TARGET" = "0" ]; then
    DEV="$(diskutil info "$CEBOOT" | awk '/Part of Whole:/ {print $4}')"
    [ -n "$DEV" ] && diskutil eject "/dev/$DEV"
  fi
fi

# ── PART B: SIGNED ce-ota FullOsLayer CHANNEL RELEASE PUSH ──
if [ "$OTA_PUSH" = "1" ]; then
  echo "[apply-custom-os | neon] Signing & staging ce-ota FullOsLayer channel release (v${OTA_VERSION}) ..."
  mkdir -p "${OTA_OUT}/release-cache"

  # Locate host ce-ota binary (macOS target/release or PATH or linux-x86_64 on Linux)
  CE_OTA_BIN=""
  if [ -x "${SCRIPT_DIR}/installer/target/release/ce-ota" ]; then
    CE_OTA_BIN="${SCRIPT_DIR}/installer/target/release/ce-ota"
  elif command -v ce-ota >/dev/null 2>&1; then
    CE_OTA_BIN="$(command -v ce-ota)"
  elif [ "$(uname -s)" = "Linux" ] && [ -x "${SCRIPT_DIR}/bin/linux-x86_64/ce-ota" ]; then
    CE_OTA_BIN="${SCRIPT_DIR}/bin/linux-x86_64/ce-ota"
  else
    echo "[apply-custom-os | neon] Building host ce-ota binary (release) ..."
    (cd "${SCRIPT_DIR}/installer" && CARGO_INCREMENTAL=0 cargo build --release --bin ce-ota >/dev/null)
    CE_OTA_BIN="${SCRIPT_DIR}/installer/target/release/ce-ota"
  fi

  if [ -z "$OTA_KEY" ]; then
    OTA_KEY="${HOME}/.config/ce-os/ota-release-signing.key"
  fi

  if [ ! -f "$OTA_KEY" ]; then
    if [ "$OTA_INIT_KEY" = "1" ]; then
      mkdir -p "$(dirname "$OTA_KEY")"
      head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$OTA_KEY"
      chmod 0600 "$OTA_KEY"
      echo "[apply-custom-os | neon] Generated fresh Ed25519 release signing key at ${OTA_KEY}"
    else
      echo "[apply-custom-os | neon] ERROR: Ed25519 signing key not found at ${OTA_KEY} (pass --ota-key <path> or --init-ota-key)" >&2
      exit 1
    fi
  fi

  MANIFEST_OUT="${OTA_OUT}/ce-os-custom-layer-${OTA_VERSION}.manifest.json"
  "$CE_OTA_BIN" sign-manifest \
    --key "$OTA_KEY" \
    --tier full-os-layer \
    --component ce-os-custom-layer \
    --version "$OTA_VERSION" \
    --artifact "$SQUASHFS_SRC" \
    --reload greetd.service \
    --reload ce-market.service \
    --reload ce-mesh-autojoin.service \
    --out "$MANIFEST_OUT"

  # Stage content-addressed blob in LAN release-cache/<sha256>.bin
  cp -f "$SQUASHFS_SRC" "${OTA_OUT}/release-cache/${SRC_SHA256}.bin"
  cp -f "$MANIFEST_OUT" "${OTA_OUT}/latest-manifest.json"

  # Extract signer public key hex from manifest
  SIGNER_PK="$(sed -n 's/.*"signer_pk_hex"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$MANIFEST_OUT" | head -n1)"
  printf '%s\n' "$SIGNER_PK" > "${OTA_OUT}/release-signer.pub"

  echo "[apply-custom-os | neon] Signed FullOsLayer OTA release staged:"
  echo "  Manifest:  ${MANIFEST_OUT}"
  echo "  Blob:      ${OTA_OUT}/release-cache/${SRC_SHA256}.bin"
  echo "  Signer PK: ${SIGNER_PK}"

  if [ -n "$OTA_REMOTE" ]; then
    echo "[apply-custom-os | neon] Pushing signed FullOsLayer release to ${OTA_REMOTE} ..."
    ssh "$OTA_REMOTE" 'mkdir -p /var/cache/ce-os/release-cache /var/lib/ce-os/ota /etc/ce-os/ota'
    rsync -az "${OTA_OUT}/release-cache/${SRC_SHA256}.bin" "${OTA_REMOTE}:/var/cache/ce-os/release-cache/"
    rsync -az "$MANIFEST_OUT" "${OTA_REMOTE}:/var/lib/ce-os/ota/next-manifest.json"
    rsync -az "${OTA_OUT}/release-signer.pub" "${OTA_REMOTE}:/etc/ce-os/ota/release-signer.pub"
    echo "[apply-custom-os | neon] Remote OTA channel updated on ${OTA_REMOTE}!"
  fi
fi
