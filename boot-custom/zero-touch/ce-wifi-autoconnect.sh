#!/usr/bin/env bash
# [neon] author: neon — Zero-Touch Startup Wi-Fi & Ethernet Auto-Connect
# Reads Wi-Fi credentials from USB stick (CEBOOT/CEPAYLOAD) or /etc/ce-os/wifi.conf,
# writes chmod-600 NetworkManager profiles (autoconnect=true, priority=100), and brings
# Wi-Fi + Ethernet online before network-online.target with zero user interaction.
set -euo pipefail

LOG_TAG="ce-wifi-autoconnect"
log() {
  printf '[%s | neon] %s\n' "$LOG_TAG" "$*"
  command -v logger >/dev/null 2>&1 && logger -t "$LOG_TAG" "$*" || true
}

NM_CONN_DIR="/etc/NetworkManager/system-connections"
RUN_DIR="/run/ce-os"
mkdir -p "$NM_CONN_DIR" "$RUN_DIR"

# Unblock any soft-blocked Wi-Fi radio immediately
if command -v rfkill >/dev/null 2>&1; then
  rfkill unblock wifi 2>/dev/null || true
  rfkill unblock wlan 2>/dev/null || true
fi

# Ensure instant Ethernet DHCP profile exists
ETH_PROF="${NM_CONN_DIR}/ce-eth-auto.nmconnection"
if [ ! -f "$ETH_PROF" ]; then
  cat > "$ETH_PROF" <<'EOF'
[connection]
id=ce-eth-auto
uuid=c3050000-0000-4000-8000-000000000001
type=ethernet
autoconnect=true
autoconnect-priority=110

[ipv4]
method=auto

[ipv6]
method=auto
EOF
  chmod 0600 "$ETH_PROF"
fi

# Optionally mount CEPAYLOAD read-only into /run/ce-os/cepayload if not already mounted
CEPAYLOAD_TMP=""
if ! ls /media/*/CEPAYLOAD/ce-wifi.conf >/dev/null 2>&1 && [ ! -f /mnt/cepayload/ce-wifi.conf ]; then
  if command -v blkid >/dev/null 2>&1; then
    PAYLOAD_DEV="$(blkid -L CEPAYLOAD 2>/dev/null || true)"
    if [ -n "$PAYLOAD_DEV" ]; then
      CEPAYLOAD_TMP="${RUN_DIR}/cepayload"
      mkdir -p "$CEPAYLOAD_TMP"
      mount -o ro "$PAYLOAD_DEV" "$CEPAYLOAD_TMP" 2>/dev/null || CEPAYLOAD_TMP=""
    fi
  fi
fi

cleanup() {
  if [ -n "$CEPAYLOAD_TMP" ] && mountpoint -q "$CEPAYLOAD_TMP" 2>/dev/null; then
    umount "$CEPAYLOAD_TMP" 2>/dev/null || true
  fi
}
trap cleanup EXIT

# Collect candidate wifi.conf locations in priority order (USB stick first, then installed /etc)
CANDIDATES=(
  "/run/live/medium/ce-wifi.conf"
  "/lib/live/mount/medium/ce-wifi.conf"
  "/mnt/ceboot/ce-wifi.conf"
  "/mnt/cepayload/ce-wifi.conf"
  "${RUN_DIR}/cepayload/ce-wifi.conf"
  "/etc/ce-os/wifi.conf"
)

for m in /media/*/CEBOOT/ce-wifi.conf /media/*/CEPAYLOAD/ce-wifi.conf; do
  [ -f "$m" ] && CANDIDATES+=("$m")
done

WIFI_CONF=""
for c in "${CANDIDATES[@]}"; do
  if [ -f "$c" ] && [ -s "$c" ]; then
    WIFI_CONF="$c"
    break
  fi
done

# Helper: deterministic UUID v4-formatted from index + SSID
make_uuid() {
  local idx="$1"
  local ssid="$2"
  local hex
  hex="$(printf '%s:%s' "$idx" "$ssid" | sha256sum | awk '{print $1}')"
  printf '%s-%s-4%s-8%s-%s' \
    "${hex:0:8}" "${hex:8:4}" "${hex:13:3}" "${hex:17:3}" "${hex:20:12}"
}

write_wifi_profile() {
  local name="$1"
  local ssid="$2"
  local psk="$3"
  local prio="$4"
  local prof="${NM_CONN_DIR}/${name}.nmconnection"
  local uuid
  uuid="$(make_uuid "$name" "$ssid")"

  if [ -n "$psk" ]; then
    cat > "$prof" <<EOF
[connection]
id=${name}
uuid=${uuid}
type=wifi
autoconnect=true
autoconnect-priority=${prio}
autoconnect-retries=0

[wifi]
mode=infrastructure
ssid=${ssid}

[wifi-security]
key-mgmt=wpa-psk
psk=${psk}

[ipv4]
method=auto

[ipv6]
method=auto
EOF
  else
    cat > "$prof" <<EOF
[connection]
id=${name}
uuid=${uuid}
type=wifi
autoconnect=true
autoconnect-priority=${prio}
autoconnect-retries=0

[wifi]
mode=infrastructure
ssid=${ssid}

[ipv4]
method=auto

[ipv6]
method=auto
EOF
  fi
  chmod 0600 "$prof"
  log "Wrote NetworkManager profile ${prof} for SSID='${ssid}' (priority=${prio})"
}

PROFILES_WRITTEN=()

if [ -n "$WIFI_CONF" ]; then
  log "Loading Wi-Fi configuration from ${WIFI_CONF}"
  # Persist to /etc/ce-os/wifi.conf if writable (so installed systems keep it)
  mkdir -p /etc/ce-os
  if [ "$WIFI_CONF" != "/etc/ce-os/wifi.conf" ] && [ -w /etc/ce-os ]; then
    cp -f "$WIFI_CONF" /etc/ce-os/wifi.conf 2>/dev/null || true
    chmod 0600 /etc/ce-os/wifi.conf 2>/dev/null || true
  fi

  SSID=""
  PSK=""
  SSID_2=""
  PSK_2=""
  SSID_3=""
  PSK_3=""
  EXTRA_IDX=4

  while IFS= read -r raw_line || [ -n "$raw_line" ]; do
    line="${raw_line%$'\r'}"
    case "$line" in
      ""|\#*) continue ;;
      SSID=*)   SSID="${line#SSID=}"; SSID="${SSID#\"}"; SSID="${SSID%\"}" ;;
      PSK=*)    PSK="${line#PSK=}"; PSK="${PSK#\"}"; PSK="${PSK%\"}" ;;
      SSID_2=*) SSID_2="${line#SSID_2=}"; SSID_2="${SSID_2#\"}"; SSID_2="${SSID_2%\"}" ;;
      PSK_2=*)  PSK_2="${line#PSK_2=}"; PSK_2="${PSK_2#\"}"; PSK_2="${PSK_2%\"}" ;;
      SSID_3=*) SSID_3="${line#SSID_3=}"; SSID_3="${SSID_3#\"}"; SSID_3="${SSID_3%\"}" ;;
      PSK_3=*)  PSK_3="${line#PSK_3=}"; PSK_3="${PSK_3#\"}"; PSK_3="${PSK_3%\"}" ;;
      WIFI=*)
        pair="${line#WIFI=}"
        e_ssid="${pair%%:*}"
        e_psk="${pair#*:}"
        [ "$e_psk" = "$pair" ] && e_psk=""
        if [ -n "$e_ssid" ]; then
          pname="ce-auto-${EXTRA_IDX}"
          write_wifi_profile "$pname" "$e_ssid" "$e_psk" $((80 - EXTRA_IDX))
          PROFILES_WRITTEN+=("$pname")
          EXTRA_IDX=$((EXTRA_IDX + 1))
        fi
        ;;
    esac
  done < "$WIFI_CONF"

  if [ -n "$SSID" ]; then
    write_wifi_profile "ce-auto" "$SSID" "$PSK" 100
    PROFILES_WRITTEN=("ce-auto" "${PROFILES_WRITTEN[@]}")
  fi
  if [ -n "$SSID_2" ]; then
    write_wifi_profile "ce-auto-2" "$SSID_2" "$PSK_2" 90
    PROFILES_WRITTEN+=("ce-auto-2")
  fi
  if [ -n "$SSID_3" ]; then
    write_wifi_profile "ce-auto-3" "$SSID_3" "$PSK_3" 80
    PROFILES_WRITTEN+=("ce-auto-3")
  fi
else
  log "No ce-wifi.conf found on stick or /etc/ce-os/wifi.conf; Ethernet DHCP & existing NM profiles remain active."
fi

# Reload NetworkManager, enforce infinite autoconnect-retries=0 on ALL saved Wi-Fi profiles,
# and trigger non-blocking Wi-Fi + Ethernet activation (HIGH-01: zero 50s offline boot stall!)
if command -v nmcli >/dev/null 2>&1; then
  nmcli radio wifi on 2>/dev/null || true
  nmcli connection reload 2>/dev/null || true
  while IFS=: read -r uuid ctype; do
    [ -n "$uuid" ] || continue
    [ "$ctype" = "802-11-wireless" ] || continue
    cname="$(nmcli -g connection.id connection show uuid "$uuid" 2>/dev/null || true)"
    autoconn="$(nmcli -g connection.autoconnect connection show uuid "$uuid" 2>/dev/null || true)"
    if [ "$autoconn" = "yes" ] || [[ "$cname" == ce-auto* ]]; then
      nmcli connection modify uuid "$uuid" connection.autoconnect-retries 0 2>/dev/null || true
      if [[ "$cname" == ce-auto* ]] && [ "$autoconn" != "yes" ]; then
        nmcli connection modify uuid "$uuid" connection.autoconnect yes 2>/dev/null || true
      fi
    fi
  done < <(nmcli -t -f UUID,TYPE connection show 2>/dev/null || true)
  nmcli device wifi rescan 2>/dev/null || true

  for pname in "${PROFILES_WRITTEN[@]}"; do
    log "Activating NetworkManager profile '${pname}' (bounded 3s wait) ..."
    if nmcli -w 3 connection up "$pname" 2>/dev/null; then
      log "Connected Wi-Fi via '${pname}'!"
      printf '{"status":"connected","profile":"%s","source":"%s"}\n' "$pname" "$WIFI_CONF" > "${RUN_DIR}/wifi-status.json"
      exit 0
    fi
  done

  # Fallback: bounded 2s Ethernet auto profile activation; NM continues background auto-connect when offline
  nmcli -w 2 connection up ce-eth-auto 2>/dev/null || true
fi

printf '{"status":"configured","profiles":%d,"source":"%s"}\n' "${#PROFILES_WRITTEN[@]}" "$WIFI_CONF" > "${RUN_DIR}/wifi-status.json"
exit 0
