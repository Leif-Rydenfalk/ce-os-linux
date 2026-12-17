#!/usr/bin/env bash
# ce-device-heartbeat — Automatic multi-transport device registration & live telemetry heartbeat
# Reports EVERY onboarded ce-os laptop to ce.devices (LAN / Bluetooth / Tailscale / WAN)
# so it immediately appears in ce://devices with live IP/BT MAC, models, CPU/temp, earnings, OS version.
set -euo pipefail

DEVICES_URL="${CE_DEVICES_URL:-https://coms.ce-net.com/v1/devices/heartbeat}"
REG_DIR="${CE_REGISTRY_DIR:-/run/ce-os/cell-registry}"
STATE_DIR="${CE_DEVICE_STATE_DIR:-/run/ce-os}"
BT_BEACONS="${CE_BT_BEACONS_PATH:-/run/ce-os/bt-peer-beacons.json}"
LAST_OUT="${STATE_DIR}/device-heartbeat-last.json"

mkdir -p "$REG_DIR" "$STATE_DIR" 2>/dev/null || true

# Honor Bluetooth internet tether proxy transparently when direct Wi-Fi is down
if [ -r /etc/profile.d/ce-bt-proxy.sh ]; then
  # shellcheck disable=SC1091
  . /etc/profile.d/ce-bt-proxy.sh || true
fi

PAYLOAD="$(python3 - <<'PYEOF'
import hashlib, json, os, re, shutil, socket, subprocess, time
from pathlib import Path

def read_text(p):
    try:
        return Path(p).read_text(encoding="utf-8", errors="ignore").strip()
    except OSError:
        return ""

def run_out(cmd, timeout=2.0):
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, check=False)
        return r.stdout.strip() if r.returncode == 0 else ""
    except Exception:
        return ""

hostname = (os.environ.get("CE_DEVICE_HOSTNAME") or socket.gethostname() or "ce-os-node").strip()

# 64-hex Ed25519 sovereign public key when present; deterministic 64-hex fallback otherwise
node_id = ""
for pub_path in ("/etc/ce-os/identity/sovereign.pub", str(Path.home() / ".config/ce-os/identity/sovereign.pub")):
    raw = read_text(pub_path).lower()
    if re.fullmatch(r"[0-9a-f]{64}", raw):
        node_id = raw
        break
if not node_id:
    node_id = hashlib.sha256(f"ce-device:{hostname.lower()}".encode("utf-8")).hexdigest()

# LAN / WAN IP
lan_ip = ""
wan_ip = ""
def is_private_v4(ip):
    return bool(re.match(r"^(10\.|192\.168\.|172\.(1[6-9]|2[0-9]|3[01])\.)", ip))

rt = run_out(["ip", "-4", "route", "get", "1.1.1.1"])
m = re.search(r"\bsrc\s+(\d+\.\d+\.\d+\.\d+)", rt)
if m and not m.group(1).startswith(("127.", "100.")):
    cand = m.group(1)
    if is_private_v4(cand):
        lan_ip = cand
    else:
        wan_ip = cand
if not lan_ip:
    for line in run_out(["ip", "-4", "-o", "addr", "show", "scope", "global"]).splitlines():
        m2 = re.search(r"inet\s+(\d+\.\d+\.\d+\.\d+)/", line)
        if m2 and not m2.group(1).startswith(("127.", "100.", "172.17.", "172.18.")):
            cand = m2.group(1)
            if is_private_v4(cand):
                lan_ip = cand
                break
            elif not wan_ip:
                wan_ip = cand

# Tailscale IP
tailscale_ip = ""
ts_out = run_out(["tailscale", "ip", "-4"])
if ts_out:
    first = ts_out.splitlines()[0].strip()
    if re.match(r"^100\.\d+\.\d+\.\d+$", first):
        tailscale_ip = first

# Bluetooth HCI MAC
bt_mac = ""
for hci in sorted(Path("/sys/class/bluetooth").glob("hci*/address")) if Path("/sys/class/bluetooth").is_dir() else []:
    cand = read_text(hci).upper()
    if re.fullmatch(r"[0-9A-F]{2}(:[0-9A-F]{2}){5}", cand):
        bt_mac = cand
        break
if not bt_mac:
    bt_show = run_out(["bluetoothctl", "show"])
    m_bt = re.search(r"Controller\s+([0-9A-Fa-f]{2}(?::[0-9A-Fa-f]{2}){5})", bt_show)
    if m_bt:
        bt_mac = m_bt.group(1).upper()

transports = []
if lan_ip:
    transports.append("lan")
if bt_mac:
    transports.append("bluetooth")
if tailscale_ip:
    transports.append("tailscale")
if wan_ip or lan_ip or os.environ.get("https_proxy") or os.environ.get("HTTPS_PROXY"):
    transports.append("wan")

# Models
models = []
for mdir in ("/var/lib/ce-os/models", "/opt/ce-os/models", str(Path.home() / ".ce-os/models")):
    p = Path(mdir)
    if p.is_dir():
        for f in sorted(p.glob("*.gguf")):
            models.append(f.stem)
if Path("/etc/systemd/system/ce-openrouter-bridge.service").is_file() or Path("/etc/ce-os/identity/qwen4-cloud.cap").is_file():
    models.append("qwen4-35b-a3b")
models = list(dict.fromkeys(models))[:16]

# CPU cores, usage (load1 / cores), temp
cpu_cores = os.cpu_count() or 1
cpu_pct = None
try:
    l1 = os.getloadavg()[0]
    cpu_pct = round(min(100.0, (l1 / max(1, cpu_cores)) * 100.0), 1)
except OSError:
    pass

cpu_temp_c = None
temps = []
for tp in Path("/sys/class/thermal").glob("thermal_zone*/temp") if Path("/sys/class/thermal").is_dir() else []:
    val = read_text(tp)
    if val.isdigit():
        c = int(val) / 1000.0
        if 10.0 <= c <= 115.0:
            temps.append(c)
if temps:
    cpu_temp_c = round(max(temps), 1)

# RAM & Disk
ram_total_mb = None
ram_avail_mb = None
meminfo = read_text("/proc/meminfo")
mt = re.search(r"MemTotal:\s+(\d+)\s+kB", meminfo)
ma = re.search(r"MemAvailable:\s+(\d+)\s+kB", meminfo)
if mt:
    ram_total_mb = int(mt.group(1)) // 1024
if ma:
    ram_avail_mb = int(ma.group(1)) // 1024

disk_total_gb = None
disk_free_gb = None
try:
    du = shutil.disk_usage("/")
    disk_total_gb = round(du.total / (1024 ** 3), 1)
    disk_free_gb = round(du.free / (1024 ** 3), 1)
except OSError:
    pass

# Earnings (from local economy/corner-island ledger if present)
earnings_usd = 0.0
earnings_kes = 0.0
for epath in (
    "/var/lib/ce-os/economy/earnings.json",
    "/var/lib/ce-os/economy/wallet.json",
    "/run/ce-os/economy.json",
    str(Path.home() / ".local/state/ce-os/earnings.json"),
):
    txt = read_text(epath)
    if txt:
        try:
            ej = json.loads(txt)
            if isinstance(ej, dict):
                earnings_usd = float(ej.get("earnings_usd", ej.get("usd", earnings_usd)) or 0.0)
                earnings_kes = float(ej.get("earnings_kes", ej.get("kes", earnings_kes)) or 0.0)
                break
        except Exception:
            pass

# OS Version
os_ver = ""
ota_txt = read_text("/var/lib/ce-os/ota/state.json")
if ota_txt:
    try:
        oj = json.loads(ota_txt)
        v = oj.get("installed_version") or oj.get("version") or ""
        if v:
            os_ver = f"ce-os {v}"
    except Exception:
        pass
if not os_ver:
    os_rel = read_text("/etc/os-release")
    m_os = re.search(r'PRETTY_NAME="?([^"\n]+)"?', os_rel)
    os_ver = m_os.group(1) if m_os else "ce-os-linux"

# GPU
gpu = ""
lspci = run_out(["lspci"])
for line in lspci.splitlines():
    if "VGA" in line or "3D controller" in line:
        gpu = line.split(":", 2)[-1].strip()[:96]
        if "NVIDIA" in gpu.upper() or "AMD" in gpu.upper():
            break

# Capabilities from local cell registry
caps = ["ce://devices", "ce://market", "ce://sites/host"]
reg = Path(os.environ.get("CE_REGISTRY_DIR", "/run/ce-os/cell-registry"))
if reg.is_dir():
    for f in sorted(reg.glob("*.cell.json")):
        if f.stem != "device.self.cell":
            caps.append(f.stem.replace(".cell", ""))

payload = {
    "node_id": node_id,
    "device_id": hostname,
    "hostname": hostname,
    "name": hostname,
    "platform": "ce-os-linux",
    "os_version": os_ver,
    "arch": os.uname().machine,
    "lan_ip": lan_ip,
    "tailscale_ip": tailscale_ip,
    "wan_ip": wan_ip,
    "bt_mac": bt_mac,
    "transports": transports,
    "models": models,
    "cpu_cores": cpu_cores,
    "cpu_pct": cpu_pct,
    "cpu_temp_c": cpu_temp_c,
    "ram_total_mb": ram_total_mb,
    "ram_avail_mb": ram_avail_mb,
    "disk_total_gb": disk_total_gb,
    "disk_free_gb": disk_free_gb,
    "gpu": gpu,
    "earnings_usd": round(earnings_usd, 2),
    "earnings_kes": round(earnings_kes, 2),
    "capabilities": list(dict.fromkeys(caps))[:32],
    "source": "heartbeat",
    "last_seen": int(time.time()),
}
print(json.dumps(payload, separators=(",", ":")))
PYEOF
)"

# 1. Persist local device.self receipt for local/LAN discovery
printf '%s\n' "$PAYLOAD" > "$LAST_OUT" 2>/dev/null || true
printf '%s\n' "$PAYLOAD" > "${REG_DIR}/device.self.cell.json" 2>/dev/null || true

NODE_ID="$(printf '%s' "$PAYLOAD" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("node_id",""))' 2>/dev/null || true)"
CAP_HDR=""
for capf in /etc/ce-os/identity/qwen4-cloud.cap "${HOME:-/root}/.config/ce-os/qwen4-cloud.cap"; do
  if [ -r "$capf" ]; then
    CAP_HDR="$(tr -d '\r\n' < "$capf")"
    break
  fi
done

# 2. Send Ed25519-signed live heartbeat over WAN/Tailscale/LAN (or transparently over BT tether 127.0.0.1:8118)
python3 - "$PAYLOAD" "$DEVICES_URL" "$BT_BEACONS" <<'PYSEND' 2>/dev/null || true
import hashlib, json, os, re, sys, time, urllib.request
from pathlib import Path

payload_str, url, beacons_arg = sys.argv[1], sys.argv[2], sys.argv[3]
payload_bytes = payload_str.encode("utf-8")

def load_or_create_sk():
    try:
        from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
        from cryptography.hazmat.primitives.serialization import Encoding, PrivateFormat, PublicFormat, NoEncryption
    except Exception:
        return None, ""
    for kp in (
        os.environ.get("CE_IDENTITY_KEY", ""),
        "/etc/ce-os/identity/sovereign.key",
        str(Path.home() / ".config/ce-os/identity/sovereign.key"),
    ):
        if not kp or not os.path.isfile(kp):
            continue
        try:
            raw = Path(kp).read_bytes()
            if len(raw) == 32:
                sk = Ed25519PrivateKey.from_private_bytes(raw)
                return sk, sk.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex()
            txt = raw.decode("utf-8", errors="ignore").strip()
            if re.fullmatch(r"[0-9a-fA-F]{64}", txt):
                sk = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(txt))
                return sk, sk.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex()
            if "BEGIN PRIVATE KEY" in txt:
                from cryptography.hazmat.primitives.serialization import load_pem_private_key
                sk = load_pem_private_key(raw, password=None)
                if isinstance(sk, Ed25519PrivateKey):
                    return sk, sk.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex()
        except Exception:
            continue
    sk = Ed25519PrivateKey.generate()
    pk_hex = sk.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex()
    dst = Path.home() / ".config/ce-os/identity/sovereign.key"
    try:
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(sk.private_bytes(Encoding.Raw, PrivateFormat.Raw, NoEncryption()).hex(), encoding="ascii")
        os.chmod(dst, 0o600)
        dst.with_suffix(".pub").write_text(pk_hex + "\n", encoding="ascii")
    except Exception:
        pass
    return sk, pk_hex

sk, pk_hex = load_or_create_sk()
cap_hdr = ""
for capf in (
    "/etc/ce-os/identity/qwen4-cloud.cap",
    str(Path.home() / ".config/ce-os/qwen4-cloud.cap"),
    str(Path.home() / ".config/ce-hosting/qwen4-naming.cap"),
):
    if os.path.isfile(capf):
        cap_hdr = Path(capf).read_text(encoding="utf-8", errors="ignore").strip()
        break

def send_signed(body_bytes: bytes) -> bool:
    ts = str(int(time.time()))
    hdrs = {"Content-Type": "application/json", "User-Agent": "ce-device-heartbeat/2.0"}
    if sk is not None and pk_hex:
        sig = sk.sign(f"ce-devices-hb-v1\n{ts}\n{pk_hex}\n{hashlib.sha256(body_bytes).hexdigest()}".encode("utf-8")).hex()
        hdrs["X-CE-Node-Id"] = pk_hex
        hdrs["X-CE-Ts"] = ts
        hdrs["X-CE-Sig"] = sig
    if cap_hdr:
        hdrs["X-CE-Cap"] = cap_hdr
    req = urllib.request.Request(url, data=body_bytes, method="POST", headers=hdrs)
    try:
        with urllib.request.urlopen(req, timeout=8) as r:
            return 200 <= r.status < 300
    except Exception:
        return False

post_ok = send_signed(payload_bytes)
bpath = Path(beacons_arg)
if post_ok and bpath.is_file():
    try:
        raw = json.loads(bpath.read_text(encoding="utf-8"))
        items = raw if isinstance(raw, list) else raw.get("peers") or []
        for item in items[:16]:
            if not isinstance(item, dict) or not (item.get("device_id") or item.get("hostname")):
                continue
            item = dict(item)
            item.setdefault("source", "bluetooth-relay")
            transports = list(item.get("transports") or [])
            if "bluetooth" not in transports:
                transports.append("bluetooth")
            item["transports"] = transports
            send_signed(json.dumps(item, separators=(",", ":")).encode("utf-8"))
    except Exception:
        pass
PYSEND

# 3. Also broadcast Ed25519-signed self beacon to local ce-bt-mesh daemon if running
if command -v ce-bt-mesh >/dev/null 2>&1; then
  BEACON_JSON="$(python3 - "$PAYLOAD" <<'PYBEAC' 2>/dev/null || true
import json, os, re, sys
from pathlib import Path

d = json.loads(sys.argv[1])
d["node_name"] = d.get("device_id") or d.get("hostname") or "ce-os-node"
d["bt_tether_channel"] = 7
try:
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
    for kp in (os.environ.get("CE_IDENTITY_KEY", ""), "/etc/ce-os/identity/sovereign.key", str(Path.home() / ".config/ce-os/identity/sovereign.key")):
        if kp and os.path.isfile(kp):
            raw = Path(kp).read_bytes()
            sk = None
            if len(raw) == 32:
                sk = Ed25519PrivateKey.from_private_bytes(raw)
            else:
                txt = raw.decode("utf-8", errors="ignore").strip()
                if re.fullmatch(r"[0-9a-fA-F]{64}", txt):
                    sk = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(txt))
            if sk is not None:
                pk_hex = sk.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex()
                sig_hex = sk.sign(f"ce-bt-beacon-v1\n{d['node_name']}\n{pk_hex}".encode("utf-8")).hex()
                d["ed25519_pk_hex"] = pk_hex
                d["sig_hex"] = sig_hex
                break
except Exception:
    pass
print(json.dumps(d, separators=(",", ":")))
PYBEAC
)"
  [ -n "$BEACON_JSON" ] && ce-bt-mesh beacon --payload "$BEACON_JSON" >/dev/null 2>&1 || true
fi

if [ "${1:-}" = "--print" ]; then
  printf '%s\n' "$PAYLOAD"
fi
exit 0
