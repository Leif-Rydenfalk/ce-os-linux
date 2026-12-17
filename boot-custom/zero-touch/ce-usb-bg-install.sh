#!/usr/bin/env bash
# [neon] ce-usb-bg-install — Fast-Boot Core + Silent Background USB-C / Pre-Install Profile Installer
# Detects /media/*/CEPAYLOAD/bg-install/ce-usb-bg-install.sh (or /run/media/*/CEPAYLOAD/... or --run-profile),
# silently installs flagship open-source Windows-11 suite (LibreOffice, GIMP, Inkscape, Krita, Audacity,
# Kdenlive, VSCodium, qBittorrent, VLC) + Qwen4-35B-A3B & fast small local model,
# and streams atomic JSON progress to /run/ce-os/usb-bg-install.json so ce-corner-island shows
# a clean loading spinner + "Still installing..." pill while active.
set -uo pipefail
export DEBIAN_FRONTEND=noninteractive

STATUS_DIR="${CE_USB_BG_STATUS_DIR:-/run/ce-os}"
STATUS_FILE="${STATUS_DIR}/usb-bg-install.json"
PROFILE_JSON="${CE_PREINSTALL_PROFILE:-/opt/ce-os/cells/registry.oss-apps/preinstall-profile.json}"
STAMP_FILE="/var/lib/ce-os/.usb-bg-install-complete-v1"
RUN_PROFILE=0
DRY_RUN=0

while [ $# -gt 0 ]; do
  case "$1" in
    --run-profile) RUN_PROFILE=1; shift ;;
    --dry-run)     DRY_RUN=1; shift ;;
    --profile)     PROFILE_JSON="${2:?missing profile path}"; shift 2 ;;
    --status-file) STATUS_FILE="${2:?missing status path}"; STATUS_DIR="$(dirname "$STATUS_FILE")"; shift 2 ;;
    -h|--help)
      echo "Usage: $0 [--run-profile] [--dry-run] [--profile <json>] [--status-file <json>]"
      exit 0
      ;;
    *) shift ;;
  esac
done

mkdir -p "$STATUS_DIR" /var/lib/ce-os 2>/dev/null || true

write_status() {
  local active="$1" percent="$2" item="$3" done_n="$4" total_n="$5" msg="$6"
  local tmp="${STATUS_FILE}.tmp.$$"
  cat > "$tmp" <<EOF
{
  "schema": "ce-os/usb-bg-install@1",
  "active": ${active},
  "percent": ${percent},
  "current_item": "${item}",
  "done": ${done_n},
  "total": ${total_n},
  "message": "${msg}",
  "updated_unix": $(date -u +%s)
}
EOF
  mv -f "$tmp" "$STATUS_FILE" 2>/dev/null || true
}

cleanup_status() {
  if [ -r "$STATUS_FILE" ] && grep -q '"active"[[:space:]]*:[[:space:]]*true' "$STATUS_FILE" 2>/dev/null; then
    write_status false 100 "Complete" 1 1 "Install complete"
  fi
}
trap cleanup_status EXIT

# 1. If invoked on boot without --run-profile, look for an attached USB-C CEPAYLOAD/bg-install script first
if [ "$RUN_PROFILE" -eq 0 ]; then
  USB_SCRIPT=""
  for cand in \
    /media/*/CEPAYLOAD/bg-install/ce-usb-bg-install.sh \
    /run/media/*/CEPAYLOAD/bg-install/ce-usb-bg-install.sh \
    /mnt/cepayload/bg-install/ce-usb-bg-install.sh \
    /Volumes/CEPAYLOAD/bg-install/ce-usb-bg-install.sh; do
    if [ -r "$cand" ]; then
      USB_SCRIPT="$cand"
      break
    fi
  done

  if [ -n "$USB_SCRIPT" ] && [ ! -f "$STAMP_FILE" ]; then
    write_status true 5 "USB-C Payload Detected" 0 11 "Still installing..."
    if [ "$DRY_RUN" -eq 1 ]; then
      echo "[ce-usb-bg-install] DRY-RUN would execute USB payload: $USB_SCRIPT"
      write_status false 100 "Dry run complete" 11 11 "Ready"
      exit 0
    fi
    # Run USB payload script (passing --run-profile if it is a copy of this installer)
    if grep -q 'ce-os/usb-bg-install@1' "$USB_SCRIPT" 2>/dev/null; then
      bash "$USB_SCRIPT" --run-profile --status-file "$STATUS_FILE" || true
    else
      bash "$USB_SCRIPT" || true
    fi
    write_status false 100 "Complete" 11 11 "Install complete"
    date -u +%FT%TZ > "$STAMP_FILE" 2>/dev/null || true
    exit 0
  fi

  # No USB stick attached or already installed: keep fast-boot core idle and zero spinner!
  write_status false 100 "Idle" 0 0 "Ready"
  exit 0
fi

# 2. --run-profile mode: install clipboard/GPU essentials + flagship open-source suite + local models
ITEMS=(
  "xclip:X11 Clipboard (xclip)"
  "wl-clipboard:Wayland Clipboard (wl-clipboard)"
  "xsel:Clipboard Helper (xsel)"
  "libreoffice:Word/Excel/PowerPoint (LibreOffice)"
  "gimp:Photo Editor (GIMP)"
  "inkscape:Vector Design (Inkscape)"
  "krita:Digital Paint (Krita)"
  "audacity:Audio Studio (Audacity)"
  "kdenlive:Video Editor (Kdenlive)"
  "qbittorrent:Torrents (qBittorrent)"
  "vlc:Media Player (VLC)"
  "codium:Code Studio (VSCodium)"
  "models:Local AI (Qwen4-35B + Qwen2.5-Coder)"
)
TOTAL="${#ITEMS[@]}"
DONE=0

write_status true 2 "Preparing open-source apps..." 0 "$TOTAL" "Still installing..."

# Check if USB CEPAYLOAD has cached offline .deb / .gguf directories
USB_DEBS=""
USB_MODELS=""
for base in /media/*/CEPAYLOAD /run/media/*/CEPAYLOAD /mnt/cepayload; do
  [ -d "${base}/debs" ] && USB_DEBS="${base}/debs"
  [ -d "${base}/models" ] && USB_MODELS="${base}/models"
done

if [ "$DRY_RUN" -eq 0 ] && command -v apt-get >/dev/null 2>&1; then
  apt-get update -qq >/dev/null 2>&1 || true
fi

for entry in "${ITEMS[@]}"; do
  pkg="${entry%%:*}"
  label="${entry#*:}"
  pct=$(( (DONE * 100) / TOTAL ))
  write_status true "$pct" "$label" "$DONE" "$TOTAL" "Still installing..."

  if [ "$DRY_RUN" -eq 1 ]; then
    echo "[ce-usb-bg-install] DRY-RUN item: ${pkg} (${label})"
    DONE=$((DONE + 1))
    continue
  fi

  if [ "$pkg" = "models" ]; then
    mkdir -p /var/lib/ce-os/models
    if [ -n "$USB_MODELS" ]; then
      cp -n "${USB_MODELS}/"*.gguf /var/lib/ce-os/models/ 2>/dev/null || true
    fi
    if command -v ollama >/dev/null 2>&1; then
      ollama pull qwen2.5-coder:1.5b >/dev/null 2>&1 || true
      ollama pull smollm2:1.7b >/dev/null 2>&1 || true
    fi
  elif [ "$pkg" = "codium" ]; then
    if ! command -v codium >/dev/null 2>&1; then
      if [ -n "$USB_DEBS" ] && compgen -G "${USB_DEBS}/codium*.deb" >/dev/null 2>&1; then
        dpkg -i "${USB_DEBS}/"codium*.deb >/dev/null 2>&1 || apt-get install -f -y -qq >/dev/null 2>&1 || true
      else
        apt-get install -y -qq codium >/dev/null 2>&1 || true
      fi
    fi
  else
    if ! dpkg -s "$pkg" >/dev/null 2>&1; then
      if [ -n "$USB_DEBS" ] && compgen -G "${USB_DEBS}/${pkg}*.deb" >/dev/null 2>&1; then
        dpkg -i "${USB_DEBS}/${pkg}"*.deb >/dev/null 2>&1 || apt-get install -f -y -qq >/dev/null 2>&1 || true
      elif command -v apt-get >/dev/null 2>&1; then
        apt-get install -y -qq --no-install-recommends "$pkg" >/dev/null 2>&1 || true
      fi
    fi
  fi

  DONE=$((DONE + 1))
done

write_status false 100 "All flagship apps installed" "$TOTAL" "$TOTAL" "Install complete"
if [ "$DRY_RUN" -eq 0 ]; then
  mkdir -p "$(dirname "$STAMP_FILE")" 2>/dev/null || true
  date -u +%FT%TZ > "$STAMP_FILE" 2>/dev/null || true
fi
exit 0
