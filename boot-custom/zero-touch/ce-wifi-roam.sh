#!/usr/bin/env bash
# [neon] author: neon — Wi-Fi Resilient Auto-Reconnect & Roaming Guard
#   - Respects user Airplane Mode / Wi-Fi radio-off (NEVER overrides rfkill soft-block or nmcli radio off!).
#   - Parses NetworkManager profiles by UUID (UUIDs never contain colons -> safe for colon SSIDs like "Office:5G").
#   - Only sets connection.autoconnect-retries=0 on profiles where autoconnect=yes (or ce-auto* profiles);
#     NEVER re-enables disabled/metered hotspots.
#   - Rate-limits rescans (>=120s backoff) to avoid 20s iwlwifi latency spikes and switches ONLY when
#     a materially stronger (+15 signal) saved autoconnect=yes SSID is visible.
set -uo pipefail

command -v nmcli >/dev/null 2>&1 || exit 0

SCAN_INTERVAL_SECS="${CE_WIFI_RESCAN_INTERVAL_SECS:-120}"
SCAN_STAMP="${CE_WIFI_SCAN_STAMP:-/tmp/ce-wifi-roam-last-scan}"
ROAM_DELTA="${CE_WIFI_ROAM_DELTA:-15}"

# 0. Respect user Airplane Mode / Wi-Fi radio-off
if command -v rfkill >/dev/null 2>&1; then
  if rfkill list wifi 2>/dev/null | grep -qi 'Soft blocked:[[:space:]]*yes'; then
    exit 0
  fi
fi
RADIO_STATE="$(nmcli -t -f WIFI radio 2>/dev/null | head -n 1 | tr '[:upper:]' '[:lower:]' || true)"
if [ "$RADIO_STATE" = "disabled" ]; then
  exit 0
fi

# 1. Harden saved 802-11-wireless profiles by UUID (safe for SSIDs/names containing colons!)
#    Only enforce infinite retries (0) on profiles the user/OS has autoconnect=yes (or ce-auto*), never disabled hotspots!
while IFS=: read -r uuid ctype; do
  [ -n "$uuid" ] || continue
  [ "$ctype" = "802-11-wireless" ] || continue
  cname="$(nmcli -g connection.id connection show uuid "$uuid" 2>/dev/null || true)"
  autoconn="$(nmcli -g connection.autoconnect connection show uuid "$uuid" 2>/dev/null || true)"
  retries="$(nmcli -g connection.autoconnect-retries connection show uuid "$uuid" 2>/dev/null || true)"
  if [ "$autoconn" = "yes" ] || [[ "$cname" == ce-auto* ]]; then
    if [ "$retries" != "0" ]; then
      nmcli connection modify uuid "$uuid" connection.autoconnect-retries 0 2>/dev/null || true
    fi
    if [[ "$cname" == ce-auto* ]] && [ "$autoconn" != "yes" ]; then
      nmcli connection modify uuid "$uuid" connection.autoconnect yes 2>/dev/null || true
    fi
  fi
done < <(nmcli -t -f UUID,TYPE connection show 2>/dev/null || true)

# 2. Check Wi-Fi device state
WIFI_DEV="$(nmcli -t -f DEVICE,TYPE device status 2>/dev/null | awk -F: '$2=="wifi"{print $1; exit}')"
[ -n "$WIFI_DEV" ] || exit 0

WIFI_STATE="$(nmcli -t -f DEVICE,STATE device status 2>/dev/null | awk -F: -v d="$WIFI_DEV" '$1==d{print $2; exit}')"

maybe_rescan() {
  local now last=0
  now="$(date +%s 2>/dev/null || echo 0)"
  [ -r "$SCAN_STAMP" ] && last="$(cat "$SCAN_STAMP" 2>/dev/null || echo 0)"
  if [ $((now - last)) -ge "$SCAN_INTERVAL_SECS" ]; then
    printf '%s\n' "$now" > "$SCAN_STAMP" 2>/dev/null || true
    nmcli device wifi rescan ifname "$WIFI_DEV" 2>/dev/null || true
    return 0
  fi
  return 1
}

case "$WIFI_STATE" in
  connected)
    # Check active signal; only rescan after >=120s backoff and roam if a saved autoconnect=yes SSID is >= +15 stronger
    ACTIVE_INFO="$(nmcli -t -f IN-USE,SIGNAL,SSID device wifi list ifname "$WIFI_DEV" --rescan no 2>/dev/null | awk -F: '$1=="*"{print $2; exit}')"
    if [ -n "$ACTIVE_INFO" ] && [ "$ACTIVE_INFO" -lt 50 ] 2>/dev/null; then
      if maybe_rescan; then
        BEST_UUID=""
        BEST_SIG=$((ACTIVE_INFO + ROAM_DELTA))
        while IFS=: read -r uuid ctype; do
          [ "$ctype" = "802-11-wireless" ] || continue
          autoconn="$(nmcli -g connection.autoconnect connection show uuid "$uuid" 2>/dev/null || true)"
          [ "$autoconn" = "yes" ] || continue
          ssid="$(nmcli -g 802-11-wireless.ssid connection show uuid "$uuid" 2>/dev/null || true)"
          [ -n "$ssid" ] || continue
          sig="$(nmcli -t -f IN-USE,SIGNAL,SSID device wifi list ifname "$WIFI_DEV" --rescan no 2>/dev/null \
            | awk -F: -v s="$ssid" '
                {
                  inuse=$1; sg=$2;
                  sub(/^[^:]*:[^:]*:/, "");
                  gsub(/\\:/, ":");
                  if (inuse != "*" && $0 == s && sg+0 > best) best = sg+0;
                }
                END { if (best > 0) print best }
              ')"
          if [ -n "$sig" ] && [ "$sig" -ge "$BEST_SIG" ] 2>/dev/null; then
            BEST_SIG="$sig"
            BEST_UUID="$uuid"
          fi
        done < <(nmcli -t -f UUID,TYPE connection show 2>/dev/null || true)
        if [ -n "$BEST_UUID" ]; then
          nmcli -w 6 connection up uuid "$BEST_UUID" ifname "$WIFI_DEV" 2>/dev/null || true
        fi
      fi
    fi
    exit 0
    ;;
  connecting*)
    exit 0
    ;;
  disconnected)
    maybe_rescan || true
    # Pick highest-priority saved autoconnect=yes Wi-Fi profile (by UUID!) whose SSID is currently visible
    VISIBLE_SSIDS="$(nmcli -t -f SSID device wifi list ifname "$WIFI_DEV" --rescan no 2>/dev/null | sed 's/\\:/:/g' | sort -u)"
    BEST_UUID=""
    BEST_PRIO="-999999"
    while IFS=: read -r uuid ctype; do
      [ "$ctype" = "802-11-wireless" ] || continue
      autoconn="$(nmcli -g connection.autoconnect connection show uuid "$uuid" 2>/dev/null || true)"
      [ "$autoconn" = "yes" ] || continue
      ssid="$(nmcli -g 802-11-wireless.ssid connection show uuid "$uuid" 2>/dev/null || true)"
      [ -n "$ssid" ] || continue
      if printf '%s\n' "$VISIBLE_SSIDS" | grep -Fxq "$ssid"; then
        prio="$(nmcli -g connection.autoconnect-priority connection show uuid "$uuid" 2>/dev/null || echo 0)"
        p="${prio:-0}"
        if [ "$p" -gt "$BEST_PRIO" ] 2>/dev/null; then
          BEST_PRIO="$p"
          BEST_UUID="$uuid"
        fi
      fi
    done < <(nmcli -t -f UUID,TYPE connection show 2>/dev/null || true)

    if [ -n "$BEST_UUID" ]; then
      nmcli -w 6 connection up uuid "$BEST_UUID" ifname "$WIFI_DEV" 2>/dev/null || true
    else
      nmcli -w 4 device connect "$WIFI_DEV" 2>/dev/null || true
    fi
    ;;
esac
exit 0
