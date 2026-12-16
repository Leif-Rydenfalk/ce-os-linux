#!/usr/bin/env bash
# [neon] Automatic Crash, Browser-Resolve & Health Log Shipper over ce-net (ce://comms/send)
# Runs at boot and every 5 minutes via ce-crash-report.timer so operators & fix.wake ALWAYS get real device logs.
set -euo pipefail

REPORT_DIR="/var/log/ce-os/crash-reports"
mkdir -p "$REPORT_DIR"
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
HOST="$(hostname 2>/dev/null || echo unknown)"
BOOT_ID="$(cat /proc/sys/kernel/random/boot_id 2>/dev/null || echo unknown)"
OUT="${REPORT_DIR}/diag-${STAMP}-${BOOT_ID:0:8}.log"
FAILED="$(systemctl --failed --no-pager --no-legend 2>/dev/null | awk '{print $1}' | tr '\n' ',' | sed 's/,$//')"
[ -z "$FAILED" ] && FAILED="none"
ZRAM="$(/usr/sbin/swapon --show --noheadings 2>/dev/null | awk '{print $1":"$3}' | tr '\n' ' ' || echo none)"
DISK="$(df -h / | awk 'NR==2{print $4" free ("$5")"}')"
TEMP_C="$(awk '{printf "%.0fC", $1/1000}' /sys/class/thermal/thermal_zone0/temp 2>/dev/null || echo n/a)"
BROWSER_FAILS="$(grep -h '\[FAIL\]' /var/log/ce-os/browser-resolve.log /home/defab/.local/state/ce-os/browser-resolve.log 2>/dev/null | tail -n 2 | tr '\n' '; ' || true)"

{
  echo "=== CE-OS DEVICE LOG & HEALTH DIAGNOSTIC ==="
  echo "time_utc=${STAMP} host=${HOST} boot_id=${BOOT_ID} failed=${FAILED} zram=${ZRAM} disk=${DISK} temp=${TEMP_C}"
  echo "--- systemctl --failed ---"
  systemctl --failed --no-pager --no-legend 2>/dev/null || true
  echo "--- browser-resolve.log (tail 10) ---"
  tail -n 10 /var/log/ce-os/browser-resolve.log /home/defab/.local/state/ce-os/browser-resolve.log 2>/dev/null || true
  echo "--- previous boot errors (journalctl -b -1 -p err..emerg) ---"
  journalctl -b -1 -p err..emerg --no-pager -n 60 2>/dev/null || echo "(no previous boot journal)"
  echo "--- current boot errors (journalctl -b 0 -p err..emerg) ---"
  journalctl -b 0 -p err..emerg --no-pager -n 40 2>/dev/null || true
  echo "--- pstore panic dumps ---"
  ls -la /sys/fs/pstore 2>/dev/null || true
} > "$OUT"

# Keep last 30 diagnostic snapshots on disk
ls -1t "${REPORT_DIR}"/diag-*.log 2>/dev/null | tail -n +31 | xargs -r rm -f

# Ship structured log summary straight to ce://comms/send (#systems)
python3 - "$HOST" "$STAMP" "$FAILED" "$ZRAM" "$DISK" "$TEMP_C" "$BROWSER_FAILS" <<'PYEOF' || true
import json, os, sys, urllib.request
host, stamp, failed, zram, disk, temp, bfails = sys.argv[1:8]
tok = ""
hub = "https://coms.ce-net.com"
for p in ("/var/lib/ce-os/market/comms_config.json", "/var/lib/ce-os/market/user_profile.json"):
    if os.path.exists(p):
        try:
            d = json.load(open(p))
            tok = tok or d.get("cap_token") or d.get("mesh_token") or ""
            hub = d.get("hub_override") or hub
        except Exception:
            pass
if not tok:
    sys.exit(0)
msg = f"[device-log] host={host} utc={stamp} failed={failed} zram={zram.strip()} disk={disk} temp={temp}"
if bfails.strip():
    msg += f" | browser_fails={bfails.strip()[:220]}"
req = urllib.request.Request(
    hub.rstrip("/") + "/ce/call",
    data=json.dumps({"cap": "ce://comms/send", "channel": "#systems", "text": msg}).encode(),
    headers={"Authorization": f"Bearer {tok}", "Content-Type": "application/json", "User-Agent": "ce-os-log-shipper/1.0"},
)
with urllib.request.urlopen(req, timeout=8) as r:
    pass
PYEOF
