#!/usr/bin/env bash
# Auto-provisions "Geco Tribe" Wi-Fi over Bluetooth RFCOMM ch 4 as soon as either
# Lenovo laptop wakes up / powers on (stops automatically once both confirm wifi_applied!).
set -uo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
BIN="${DIR}/mac-bt-send"
SSID="Geco Tribe"
PSK="$("$HOME/.local/bin/ce-key" get WIFI_PSK_GECO_TRIBE 2>/dev/null)" || { echo "WIFI_PSK_GECO_TRIBE is not in ce-key" >&2; exit 1; }
PAYLOAD="$(python3 -c 'import json,sys; print(json.dumps({"kind":"wifi_provision","ssid":sys.argv[1],"psk":sys.argv[2]}))' "$SSID" "$PSK")"
DONE_1=0
DONE_2=0

for i in $(seq 1 60); do
  if [ "$DONE_1" -eq 0 ]; then
    OUT1="$("$BIN" "18-CC-18-D3-47-BB" "$PAYLOAD" 2>&1 || true)"
    echo "$(date +%H:%M:%S) [L1] $OUT1"
    echo "$OUT1" | grep -q 'wifi_applied' && DONE_1=1
  fi
  if [ "$DONE_2" -eq 0 ]; then
    OUT2="$("$BIN" "F8-5E-A0-2C-1A-5E" "$PAYLOAD" 2>&1 || true)"
    echo "$(date +%H:%M:%S) [L2] $OUT2"
    echo "$OUT2" | grep -q 'wifi_applied' && DONE_2=1
  fi
  [ "$DONE_1" -eq 1 ] && [ "$DONE_2" -eq 1 ] && echo "BOTH_LAPTOPS_PROVISIONED_OK" && exit 0
  sleep 10
done
