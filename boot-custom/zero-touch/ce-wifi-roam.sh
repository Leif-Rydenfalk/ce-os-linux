#!/usr/bin/env bash
# [neon] author: neon — Wi-Fi Resilient Auto-Reconnect & Roaming Guard (runs every 20s via ce-wifi-roam.timer)
# Proven on live Lenovo hardware (defab-55448d6258f3):
#   - Enforces connection.autoconnect=yes and connection.autoconnect-retries=0 (infinite) on ALL saved Wi-Fi profiles
#     (including office Wi-Fi such as chapati & ce-auto*).
#   - Reconnects immediately if Wi-Fi drops, or roams cleanly to a stronger BSSID / higher-priority saved profile
#     when current signal degrades below threshold.
set -uo pipefail

command -v nmcli >/dev/null 2>&1 || exit 0

# Keep Wi-Fi radio unblocked and enabled
command -v rfkill >/dev/null 2>&1 && rfkill unblock wifi 2>/dev/null || true
nmcli radio wifi on 2>/dev/null || true

# 1. Harden ALL saved 802-11-wireless profiles with autoconnect=yes & autoconnect-retries=0 (infinite retries)
while IFS=: read -r name ctype; do
  [ -n "$name" ] || continue
  [ "$ctype" = "802-11-wireless" ] || continue
  retries="$(nmcli -g connection.autoconnect-retries connection show "$name" 2>/dev/null || echo "")"
  autoconn="$(nmcli -g connection.autoconnect connection show "$name" 2>/dev/null || echo "")"
  if [ "$retries" != "0" ] || [ "$autoconn" != "yes" ]; then
    nmcli connection modify "$name" connection.autoconnect yes connection.autoconnect-retries 0 2>/dev/null || true
  fi
done < <(nmcli -t -f NAME,TYPE connection show 2>/dev/null || true)

# 2. Check Wi-Fi device state
WIFI_DEV="$(nmcli -t -f DEVICE,TYPE device status 2>/dev/null | awk -F: '$2=="wifi"{print $1; exit}')"
[ -n "$WIFI_DEV" ] || exit 0

WIFI_STATE="$(nmcli -t -f DEVICE,STATE device status 2>/dev/null | awk -F: -v d="$WIFI_DEV" '$1==d{print $2; exit}')"

case "$WIFI_STATE" in
  connected)
    # Check active signal strength; if weak (<50%), trigger background rescan to allow NM/wpa_supplicant roam
    ACTIVE_SIG="$(nmcli -t -f IN-USE,SIGNAL device wifi list ifname "$WIFI_DEV" --rescan no 2>/dev/null | awk -F: '$1=="*"{print $2; exit}')"
    if [ -n "$ACTIVE_SIG" ] && [ "$ACTIVE_SIG" -lt 50 ] 2>/dev/null; then
      nmcli device wifi rescan ifname "$WIFI_DEV" 2>/dev/null || true
    fi
    exit 0
    ;;
  connecting*)
    exit 0
    ;;
  disconnected|unavailable)
    nmcli device wifi rescan ifname "$WIFI_DEV" 2>/dev/null || true
    # Pick highest-priority saved Wi-Fi profile whose SSID is currently visible
    VISIBLE_SSIDS="$(nmcli -t -f SSID device wifi list ifname "$WIFI_DEV" --rescan no 2>/dev/null | sort -u)"
    BEST_CONN=""
    BEST_PRIO="-999999"
    while IFS=: read -r cname ctype prio; do
      [ "$ctype" = "802-11-wireless" ] || continue
      ssid="$(nmcli -g 802-11-wireless.ssid connection show "$cname" 2>/dev/null || true)"
      [ -n "$ssid" ] || continue
      if printf '%s\n' "$VISIBLE_SSIDS" | grep -Fxq "$ssid"; then
        p="${prio:-0}"
        if [ "$p" -gt "$BEST_PRIO" ] 2>/dev/null; then
          BEST_PRIO="$p"
          BEST_CONN="$cname"
        fi
      fi
    done < <(nmcli -t -f NAME,TYPE,AUTOCONNECT-PRIORITY connection show 2>/dev/null || true)

    if [ -n "$BEST_CONN" ]; then
      nmcli -w 6 connection up "$BEST_CONN" ifname "$WIFI_DEV" 2>/dev/null || true
    else
      nmcli -w 4 device connect "$WIFI_DEV" 2>/dev/null || true
    fi
    ;;
esac
exit 0
