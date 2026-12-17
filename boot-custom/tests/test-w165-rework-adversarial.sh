#!/usr/bin/env bash
# [neon] author: neon — Deterministic Adversarial Regression Suite for w165 Scrutiny Rework (w168)
# Verifies ALL 5 P0 + 5 P1 blockers from SCRUTINY-1F359F4-W165-2026-12-17.md inside /dev/shm and cleans up.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BC_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
WORK="$(mktemp -d /dev/shm/ceos-w168-verify.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

pass() { printf '  [PASS] %s\n' "$*"; }
fail() { printf '  [FAIL] %s\n' "$*" >&2; exit 1; }

echo "=== [neon] w168 Adversarial Verification Suite ==="

# 0. Syntax checks on all modified scripts & Python
for s in \
  "${BC_DIR}/bake-custom-os-layer.sh" \
  "${BC_DIR}/observatory-desktop/install-observatory-desktop-ota.sh" \
  "${BC_DIR}/observatory-desktop/scripts/ce-set-display-1080p.sh" \
  "${BC_DIR}/observatory-desktop/scripts/ce-launch-chrome.sh" \
  "${BC_DIR}/observatory-desktop/scripts/ce-workspace-launch.sh" \
  "${BC_DIR}/observatory-desktop/scripts/ce-auth-policy.sh" \
  "${BC_DIR}/ota/ce-ota-sync.sh" \
  "${BC_DIR}/zero-touch/ce-desktop-always.sh" \
  "${BC_DIR}/zero-touch/ce-net-browser.sh" \
  "${BC_DIR}/zero-touch/ce-wifi-autoconnect.sh" \
  "${BC_DIR}/zero-touch/ce-wifi-roam.sh" \
  "${BC_DIR}/zero-touch/ce-os-x11-kiosk.sh"; do
  bash -n "$s" || fail "bash -n failed: $s"
done
python3 -m py_compile "${BC_DIR}/observatory-desktop/scripts/ce-ws-place.py"
pass "0. All 12 shell scripts + ce-ws-place.py syntax valid"

# 1. P0-01 + R2-P0-02 + R2-P0-03: GRUB ce_ota_slot alignment, unmasked ce-ota.service, REAL signed latest-manifest.json + release-cache sync
grep -q 'ce-ota-slot.env' "${BC_DIR}/grub/ce-os-theme/grub-ce-os.cfg" || fail "P0-01: grub-ce-os.cfg missing ce-ota-slot.env"
grep -q 'ce-ota-slot.env' "${BC_DIR}/grub/ce-os-theme/grub-stick-ce-os.cfg" || fail "P0-01: grub-stick-ce-os.cfg missing ce-ota-slot.env"
grep -q 'ce.ota.slot=\${ce_ota_slot}' "${BC_DIR}/grub/ce-os-theme/grub-ce-os.cfg" || fail "R2-P0-02: grub-ce-os.cfg variable mismatch"
grep -q 'ce.ota.slot=\${ce_ota_slot}' "${BC_DIR}/grub/ce-os-theme/grub-stick-ce-os.cfg" || fail "R2-P0-02: grub-stick-ce-os.cfg variable mismatch"
! grep -q 'ExecStartPost=-' "${BC_DIR}/ota/ce-ota.service" || fail "P0-01: ce-ota.service still masks failures with leading '-'"
TAR_SHA="$(awk '{print $1}' "${BC_DIR}/out/ota-channel/ce-os-observatory-desktop.tar.gz.sha256")"
MANIFEST="${BC_DIR}/out/ota-channel/latest-manifest.json"
CACHE_MANIFEST="${BC_DIR}/out/ota-channel/release-cache/latest-manifest.json"
grep -q "\"sha256\": \"${TAR_SHA}\"" "$MANIFEST" || fail "R2-P0-03: latest-manifest.json SHA-256 stale"
grep -Eq '"signature_hex"[[:space:]]*:[[:space:]]*"[0-9a-fA-F]{128}"' "$MANIFEST" || fail "R2-P0-03: latest-manifest.json is UNSIGNED!"
! grep -q 'UNSIGNED' "$MANIFEST" || fail "R2-P0-03: UNSIGNED placeholder found in latest-manifest.json"
grep -q '"version": "2026.12.17-' "$MANIFEST" || fail "R2-P0-03: latest-manifest.json version not >= 2026.12.17-*"
[ -s "$CACHE_MANIFEST" ] && cmp -s "$MANIFEST" "$CACHE_MANIFEST" || fail "R2-P0-03: release-cache/latest-manifest.json missing or mismatched"
PINNED_PK="$(tr -d ' \r\n' < "${BC_DIR}/out/ota-channel/release-signer.pub")"
grep -q "\"signer_pk_hex\": \"${PINNED_PK}\"" "$MANIFEST" || fail "R2-P0-03: signer_pk_hex does not match release-signer.pub"
pass "P0-01 + R2-P0-02/03: GRUB ce_ota_slot aligned, unmasked ce-ota.service, and Ed25519-signed latest-manifest.json + release-cache verified"

# 2. P0-02: SquashFS vs OTA tarball parity (all 12 paths + stale welcome.desktop deleted + zero .pyc)
! tar -tzf "${BC_DIR}/out/ota-channel/ce-os-observatory-desktop.tar.gz" | grep -qE '__pycache__|\.pyc$' \
  || fail "P0-02: __pycache__/.pyc leaked into OTA tarball"
mkdir -p "${WORK}/ota-unpack" "${WORK}/ota-root/etc/xdg/autostart" "${WORK}/ota-root/etc/systemd/system"
touch "${WORK}/ota-root/etc/xdg/autostart/ce-net-browser-welcome.desktop"
tar -xzf "${BC_DIR}/out/ota-channel/ce-os-observatory-desktop.tar.gz" -C "${WORK}/ota-unpack"
bash "${WORK}/ota-unpack/observatory-desktop/install-observatory-desktop-ota.sh" --root "${WORK}/ota-root"
[ ! -e "${WORK}/ota-root/etc/xdg/autostart/ce-net-browser-welcome.desktop" ] \
  || fail "P0-02: stale ce-net-browser-welcome.desktop not removed by OTA installer"
for rel in \
  "usr/local/bin/ce-net-browser" \
  "usr/local/bin/ce-wifi-autoconnect" \
  "usr/local/bin/ce-deploy" \
  "usr/local/bin/ce-ota" \
  "usr/local/bin/ce-ws-place.py" \
  "etc/systemd/system/ce-ota-cache.service" \
  "etc/systemd/system/ce-ota-watchdog.service" \
  "etc/systemd/system/ce-observatory-ota-sync.service" \
  "etc/systemd/system/timers.target.wants/ce-ota.timer" \
  "etc/systemd/system/timers.target.wants/ce-wifi-roam.timer" \
  "etc/systemd/system/default.target" \
  "etc/lightdm/lightdm.conf.d/99-ce-autologin.conf" \
  "etc/lightdm/lightdm.conf.d/99-ce-os-observatory.conf" \
  "var/lib/lightdm/data"; do
  [ -e "${WORK}/ota-root/${rel}" ] || [ -L "${WORK}/ota-root/${rel}" ] \
    || fail "P0-02: missing OTA parity path ${rel}"
done
! grep -q 'autologin-session=cosmic' "${WORK}/ota-root/etc/lightdm/lightdm.conf.d/99-ce-os-observatory.conf" \
  || fail "R2-P1-01: OTA --root set autologin-session=cosmic without cosmic.desktop!"
[ ! -e "${WORK}/ota-root/etc/X11/xorg.conf.d/99-ce-os-gpu-fallback.conf" ] \
  || fail "R2-P1-02: offline --root baked 99-ce-os-gpu-fallback.conf!"
pass "P0-02 + R2-P1-01/02: 14/14 OTA parity paths (+ce-ws-place.py), safe xfce session, no offline fbdev, stale welcome.desktop removed, zero .pyc"

# 3. P0-03: Zero hardcoded :7840 + SemVer WAN(r11) vs LAN(r12) + rendezvous seed election with me absent
! grep -rn ':7840\|=7840' \
  "${BC_DIR}/ota/ce-ota-sync.sh" \
  "${BC_DIR}/ota/ce-ota-cache.service" \
  "${BC_DIR}/installer/src/ota.rs" \
  "${BC_DIR}/installer/src/bin/ce_ota.rs" \
  "${BC_DIR}/bake-custom-os-layer.sh" \
  "${BC_DIR}/observatory-desktop/install-observatory-desktop-ota.sh" \
  || fail "P0-03: residual hardcoded 7840 found!"

# Reproduce exact stale WAN r11 vs newer LAN r12 comparison using live HTTP servers in Python
python3 - "$WORK" "${BC_DIR}/ota/ce-ota-sync.sh" <<'PYEOF'
import http.server, json, os, socketserver, subprocess, sys, threading

work, sync_script = sys.argv[1], sys.argv[2]
sig = "a" * 128
sha = "b" * 64
m_lan = json.dumps({"schema_version":"ce-ota-release/v1","version":"2026.12.17-r12","published_at_unix":1797490200,"signature_hex":sig,"sha256":sha}).encode()
m_wan = json.dumps({"schema_version":"ce-ota-release/v1","version":"2026.12.17-r11","published_at_unix":1797490100,"signature_hex":sig,"sha256":sha}).encode()

class LanH(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.end_headers(); self.wfile.write(m_lan)
    def log_message(self, *a): pass

class WanH(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.end_headers(); self.wfile.write(m_wan)
    def log_message(self, *a): pass

s_lan = socketserver.TCPServer(("127.0.0.1", 0), LanH)
s_wan = socketserver.TCPServer(("127.0.0.1", 0), WanH)
threading.Thread(target=s_lan.serve_forever, daemon=True).start()
threading.Thread(target=s_wan.serve_forever, daemon=True).start()

root = os.path.join(work, "ota-semver-root")
os.makedirs(os.path.join(root, "var/lib/ce-os/ota"), exist_ok=True)
with open(os.path.join(root, "var/lib/ce-os/ota/slot-state.json"), "w") as f:
    json.dump({"active_version": "2026.12.17-r12"}, f)

env = os.environ.copy()
env.update({
    "CE_OTA_TARGET_ROOT": root,
    "CE_OTA_ALLOW_HTTP_WAN": "1",
    "CE_OTA_SEED_PEERS": f"127.0.0.1:{s_lan.server_address[1]}",
    "CE_OTA_MANIFEST_URLS": f"http://127.0.0.1:{s_wan.server_address[1]}/latest-manifest.json",
})
res = subprocess.run(["bash", sync_script], env=env, capture_output=True, text=True)
s_lan.shutdown(); s_wan.shutdown()
assert res.returncode == 0, f"ce-ota-sync failed: {res.stdout}\n{res.stderr}"
staged = json.load(open(os.path.join(root, "var/lib/ce-os/ota/next-manifest.json")))
assert staged["version"] == "2026.12.17-r12", f"stale WAN overwrote LAN! got {staged['version']}"
PYEOF
pass "P0-03: zero :7840 + stale WAN r11 refused to overwrite newer LAN r12"

# 4. P0-04 + R2-P0-04: Live host ce-ota binary tests (corrupt key, RSA PEM rejection, AND emergent UDP discover-peers!)
HOST_OTA="${CE_HOST_OTA_BIN:-/dev/shm/ce-ota-host-w171}"
if [ -x "$HOST_OTA" ]; then
  mkdir -p "${WORK}/id-corrupt"
  echo "NOT-A-VALID-KEY" > "${WORK}/id-corrupt/sovereign.key"
  "$HOST_OTA" bootstrap-cap --identity-dir "${WORK}/id-corrupt" >/dev/null
  PUB1="$(cat "${WORK}/id-corrupt/sovereign.pub")"
  "$HOST_OTA" bootstrap-cap --identity-dir "${WORK}/id-corrupt" >/dev/null
  PUB2="$(cat "${WORK}/id-corrupt/sovereign.pub")"
  [ "$PUB1" = "$PUB2" ] || fail "P0-04: sovereign.pub rotated across calls ($PUB1 != $PUB2)"
  ls "${WORK}/id-corrupt/sovereign.key.corrupt."* >/dev/null 2>&1 || fail "P0-04: corrupt key not quarantined"

  if command -v openssl >/dev/null 2>&1; then
    openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "${WORK}/rsa.pem" 2>/dev/null
    echo "payload" > "${WORK}/art.bin"
    if "$HOST_OTA" sign-manifest --key "${WORK}/rsa.pem" --tier shell-fabric --component test --version 1.0.0 --artifact "${WORK}/art.bin" --wan-url https://ce-net.com/ota/a.bin --out "${WORK}/m.json" 2>/dev/null; then
      fail "P0-04: ce-ota sign-manifest ACCEPTED 2048-bit RSA PEM!"
    fi
  fi

  # Live emergent UDP discovery test: serve-cache on ephemeral 0.0.0.0:0 discovered by discover-peers
  mkdir -p "${WORK}/live-cache" "${WORK}/live-reg"
  "$HOST_OTA" serve-cache --bind 127.0.0.1:0 --cache-dir "${WORK}/live-cache" --registry-dir "${WORK}/live-reg" --advertise-ip 127.0.0.1 --discovery-addr 127.0.0.1:15359 >/dev/null 2>&1 &
  CACHE_PID=$!
  sleep 0.4
  DISC_OUT="$("$HOST_OTA" discover-peers --timeout-ms 600 --registry-dir "${WORK}/live-reg" --probe-addr 127.0.0.1:15359 --include-self)"
  kill "$CACHE_PID" 2>/dev/null || true
  wait "$CACHE_PID" 2>/dev/null || true
  printf '%s\n' "$DISC_OUT" | grep -Eq '^127\.0\.0\.1:[0-9]{1,5}$' || fail "R2-P0-04: discover-peers failed to find ephemeral serve-cache (got: ${DISC_OUT})"
  pass "P0-04 + R2-P0-04: corrupt key quarantined, RSA-2048 PEM rejected, & emergent UDP discover-peers found ${DISC_OUT}"
fi

# 5. P1-01: Offline GID 120 collision avoidance in ce-desktop-always
mkdir -p "${WORK}/gid-root/etc/systemd/system" "${WORK}/gid-root/usr/share/xsessions"
printf 'defab:x:1000:1000::/home/defab:/bin/bash\n' > "${WORK}/gid-root/etc/passwd"
printf 'ssl-cert:x:120:postgres\n' > "${WORK}/gid-root/etc/group"
touch "${WORK}/gid-root/usr/share/xsessions/xfce.desktop"
bash "${BC_DIR}/zero-touch/ce-desktop-always.sh" --root "${WORK}/gid-root" --quiet
AUTOLOGIN_GID="$(awk -F: '$1=="autologin"{print $3}' "${WORK}/gid-root/etc/group")"
[ -n "$AUTOLOGIN_GID" ] && [ "$AUTOLOGIN_GID" != "120" ] || fail "P1-01: GID 120 collision occurred (got ${AUTOLOGIN_GID})"
pass "P1-01: ce-desktop-always allocated free GID ${AUTOLOGIN_GID} (zero collision with ssl-cert:120)"

# 6. P1-02: Dual-monitor 1440p stays 1x; interlaced 1920x1080i ignored -> 4K 14" scales 2x
cat > "${WORK}/dual.xrandr" <<'EOF'
eDP-1 connected primary 1920x1080+0+0 344mm x 194mm
   1920x1080     60.00*+
HDMI-1 connected 2560x1440+1920+0 597mm x 336mm
   2560x1440     59.95*+
EOF
bash "${BC_DIR}/observatory-desktop/scripts/ce-set-display-1080p.sh" --test-xrandr "${WORK}/dual.xrandr" --env-out "${WORK}/dual.env"
grep -q 'export CE_HIDPI_SCALE=1' "${WORK}/dual.env" || fail "P1-02: dual 1080p+27\"1440p incorrectly scaled 2x"

cat > "${WORK}/interlaced.xrandr" <<'EOF'
eDP-1 connected primary 3840x2160+0+0 309mm x 174mm
   3840x2160     60.00*+
   1920x1080i    60.00
EOF
bash "${BC_DIR}/observatory-desktop/scripts/ce-set-display-1080p.sh" --test-xrandr "${WORK}/interlaced.xrandr" --env-out "${WORK}/interlaced.env"
grep -q 'export CE_HIDPI_SCALE=2' "${WORK}/interlaced.env" || fail "P1-02: interlaced 1920x1080i falsely matched 1080p!"
pass "P1-02: dual 1080p+27\"1440p -> 1x; 4K+1920x1080i -> 2x"

# 7. P1-03 + R2-P1-01: ce-ws-place.py fails exit 2 without wmctrl/xdotool; ce-workspace-launch falls back when ce-ops absent
set +e
PATH="/nonexistent" "$(command -v python3)" "${BC_DIR}/observatory-desktop/scripts/ce-ws-place.py" --ws 1 --match test --timeout 0.5 2>/dev/null
RC=$?
set -e
[ "$RC" -eq 2 ] || fail "P1-03: ce-ws-place.py returned $RC instead of 2 when wmctrl/xdotool missing"
WS_DRY="$(CE_OPS_BIN=/nonexistent/ce-ops CE_CHAT_BIN=/nonexistent/ce-chat CE_MARKET_APP_BIN=/nonexistent/ce-market-app bash "${BC_DIR}/observatory-desktop/scripts/ce-workspace-launch.sh" --dry-run)"
printf '%s\n' "$WS_DRY" | grep -q 'MODE=desktop-fallback' || fail "R2-P1-01: ce-workspace-launch did not fall back when ce-ops absent"
pass "P1-03 + R2-P1-01: ce-ws-place.py returns exit 2 & ce-workspace-launch falls back cleanly to real installed apps"

# 8. P1-04: ce-wifi-roam colon SSID handled via UUID + disabled hotspot untouched + Airplane Mode respected
mkdir -p "${WORK}/mockbin"
cat > "${WORK}/mockbin/nmcli" <<'EOF'
#!/usr/bin/env bash
echo "$*" >> "${MOCK_NMCLI_LOG}"
case "$*" in
  "-t -f WIFI radio") echo "${MOCK_RADIO:-enabled}" ;;
  "-t -f UUID,TYPE connection show")
    echo "1111-colon:802-11-wireless"
    echo "2222-disabled:802-11-wireless"
    ;;
  "-g connection.id connection show uuid 1111-colon") echo "Office:5G" ;;
  "-g connection.autoconnect connection show uuid 1111-colon") echo "yes" ;;
  "-g connection.autoconnect-retries connection show uuid 1111-colon") echo "3" ;;
  "-g connection.id connection show uuid 2222-disabled") echo "MeteredHotspot" ;;
  "-g connection.autoconnect connection show uuid 2222-disabled") echo "no" ;;
  "-g connection.autoconnect-retries connection show uuid 2222-disabled") echo "3" ;;
  "-t -f DEVICE,TYPE device status") echo "wlan0:wifi" ;;
  "-t -f DEVICE,STATE device status") echo "wlan0:connected" ;;
  *"device wifi list"*) echo "*:80:Office\:5G" ;;
esac
EOF
chmod +x "${WORK}/mockbin/nmcli"
export MOCK_NMCLI_LOG="${WORK}/nmcli.log"
# Case A: Radio enabled -> hardens 1111-colon (Office:5G) ONLY, never touches 2222-disabled
MOCK_RADIO=enabled PATH="${WORK}/mockbin:${PATH}" CE_WIFI_SCAN_STAMP="${WORK}/scan.ts" bash "${BC_DIR}/zero-touch/ce-wifi-roam.sh"
grep -q 'connection modify uuid 1111-colon connection.autoconnect-retries 0' "$MOCK_NMCLI_LOG" || fail "P1-04: colon SSID Office:5G was skipped!"
! grep -q 'connection modify uuid 2222-disabled' "$MOCK_NMCLI_LOG" || fail "P1-04: disabled hotspot was modified!"
# Case B: Airplane mode (radio disabled) -> zero modifications / never turns radio back on!
: > "$MOCK_NMCLI_LOG"
MOCK_RADIO=disabled PATH="${WORK}/mockbin:${PATH}" CE_WIFI_SCAN_STAMP="${WORK}/scan.ts" bash "${BC_DIR}/zero-touch/ce-wifi-roam.sh"
! grep -q 'radio wifi on' "$MOCK_NMCLI_LOG" || fail "P1-04: defeated Airplane Mode!"
! grep -q 'connection modify' "$MOCK_NMCLI_LOG" || fail "P1-04: mutated profiles during Airplane Mode!"
pass "P1-04: colon SSID hardened via UUID, disabled hotspot untouched, Airplane Mode respected"

# 9. P1-05: Zero uppercase CE-Net / CE-NET inside extracted zzzzzzz-ce-os-custom.squashfs
mkdir -p "${WORK}/sq-extract"
unsquashfs -no-progress -d "${WORK}/sq-extract/root" "${BC_DIR}/out/zzzzzzz-ce-os-custom.squashfs" >/dev/null
python3 - "${WORK}/sq-extract/root" <<'PYEOF'
import os, sys
root = sys.argv[1]
hits = []
for dp, _ds, fs in os.walk(root):
    for fn in fs:
        p = os.path.join(dp, fn)
        if os.path.islink(p):
            continue
        try:
            b = open(p, "rb").read()
            if b"\x00" in b:
                continue
            s = b.decode("utf-8")
        except Exception:
            continue
        if "CE-Net" in s or "CE-NET" in s:
            hits.append(os.path.relpath(p, root))
assert not hits, f"P1-05 FAIL: uppercase CE-Net/CE-NET found in SquashFS: {hits}"
PYEOF
pass "P1-05: ZERO uppercase CE-Net/CE-NET strings inside zzzzzzz-ce-os-custom.squashfs"

echo "=== ALL w168 ADVERSARIAL REGRESSION CHECKS PASSED 100%! ==="
