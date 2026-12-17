#!/usr/bin/env bash
# [neon] author: neon — ce-deploy: 1-Command Site & App Deployer for ce-os + ce-net
# Publishes EVERY agent-built website cleanly to:
#   1. https://<slug>.ce-net.com/  (Cloudflare wildcard *.ce-net.com with valid trusted TLS, verified HTTP 200!)
#   2. ce://site/<slug>            (local ce-market + cell-registry + optional sibling/Bluetooth mesh)
# Zero raw-IP / raw-port links.
#
# Usage:
#   ce-deploy [dir] --name <slug> [--title <title>] [--local-only] [--replicas <N>] [--bluetooth] [--comms] [--json]
set -euo pipefail

usage() {
  cat <<'EOF'
ce-deploy — 1-Command https://<slug>.ce-net.com + ce://site/<slug> Site Deployer (valid TLS, zero raw ports)

Usage:
  ce-deploy [source_dir] --name <slug> [OPTIONS]
  ce-deploy <source_dir> <slug> [OPTIONS]

Options:
  --name, -n <slug>       Site slug (3-40 lowercase a-z, 0-9, single hyphens, starting with a-z)
  --title, -t <title>     Human-readable site title (defaults to Title Case of slug)
  --local-only            Skip Cloudflare https://<slug>.ce-net.com/ publish (offline/local ce://site/<slug> only)
  --require-cloud         Fail if https://<slug>.ce-net.com/ cloud publish or TLS 200 verification fails
  --cloud-url <url>       Override cloud publish gateway (default: https://coms.ce-net.com/v1/cloud-publish)
  --replicas <N>          Replicate to up to N sibling laptops discovered in cluster-peers.json
  --bluetooth, --bt       Also host & advertise ce://site/<slug> over ce-scale Bluetooth (ce-bt-mesh / CEBT1)
  --to <peer-endpoint>    Deploy to a sibling laptop's ce-market endpoint (authenticated SHA-256)
  --token <mesh-token>    Shared mesh token or cecap1... token for --to remote deploy
  --comms                 Also register site in ce.comms (ce://comms/sites.register)
  --comms-url <url>       Override ce.comms /ce/call endpoint (default: https://coms.ce-net.com/ce/call)
  --no-verify             Skip post-deploy HTTP 200 / TLS verification
  --json                  Emit machine-readable JSON receipt
  -h, --help              Show this help and exit

Environment overrides:
  CE_SITES_DIR            Sites root directory (default: ~/Sites)
  CE_CELL_REGISTRY_DIR    Cell registry directory (default: /run/ce-os/cell-registry)
  CE_CLOUD_PUBLISH_URL    Cloudflare *.ce-net.com publisher URL (default: https://coms.ce-net.com/v1/cloud-publish)
  CE_NET_BROWSER_BIN      Path to ce-net-browser binary (default: auto-discover)
EOF
}

SRC_DIR="."
SLUG=""
TITLE=""
REPLICAS="1"
LOCAL_ONLY="0"
REQUIRE_CLOUD="0"
CLOUD_URL="${CE_CLOUD_PUBLISH_URL:-https://coms.ce-net.com/v1/cloud-publish}"
USE_BLUETOOTH="0"
TARGET_PEER=""
MESH_TOKEN="${CE_MESH_TOKEN:-}"
REGISTER_COMMS="${CE_COMMS_REGISTER:-0}"
COMMS_URL="${CE_COMMS_URL:-}"
DO_VERIFY=1
JSON_OUT=0
POSITIONALS=()

while [ $# -gt 0 ]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --name|-n)
      SLUG="${2:-}"
      shift 2
      ;;
    --title|-t)
      TITLE="${2:-}"
      shift 2
      ;;
    --local-only)
      LOCAL_ONLY="1"
      shift
      ;;
    --require-cloud)
      REQUIRE_CLOUD="1"
      shift
      ;;
    --cloud-url)
      CLOUD_URL="${2:-}"
      shift 2
      ;;
    --replicas|-r)
      REPLICAS="${2:-1}"
      shift 2
      ;;
    --bluetooth|--bt)
      USE_BLUETOOTH="1"
      shift
      ;;
    --to)
      TARGET_PEER="${2:-}"
      shift 2
      ;;
    --token)
      MESH_TOKEN="${2:-}"
      shift 2
      ;;
    --comms)
      REGISTER_COMMS=1
      shift
      ;;
    --comms-url)
      COMMS_URL="${2:-}"
      REGISTER_COMMS=1
      shift 2
      ;;
    --no-verify)
      DO_VERIFY=0
      shift
      ;;
    --json)
      JSON_OUT=1
      shift
      ;;
    --*)
      echo "[ce-deploy] ERROR: unknown option '$1' (run ce-deploy --help)" >&2
      exit 2
      ;;
    *)
      POSITIONALS+=("$1")
      shift
      ;;
  esac
done

if [ "${#POSITIONALS[@]}" -ge 1 ]; then
  SRC_DIR="${POSITIONALS[0]}"
fi
if [ -z "$SLUG" ] && [ "${#POSITIONALS[@]}" -ge 2 ]; then
  SLUG="${POSITIONALS[1]}"
fi

if [ -z "$SLUG" ]; then
  echo "[ce-deploy] ERROR: missing --name <slug> (run ce-deploy --help)" >&2
  exit 2
fi

# Honor Bluetooth internet tether proxy when direct Wi-Fi is down
if [ -r /etc/profile.d/ce-bt-proxy.sh ]; then
  # shellcheck disable=SC1091
  . /etc/profile.d/ce-bt-proxy.sh || true
fi

SITES_DIR="${CE_SITES_DIR:-${HOME}/Sites}"
REGISTRY_DIR="${CE_CELL_REGISTRY_DIR:-/run/ce-os/cell-registry}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BROWSER_BIN="${CE_NET_BROWSER_BIN:-}"
if [ -z "$BROWSER_BIN" ]; then
  if [ -x "${SCRIPT_DIR}/ce-net-browser.sh" ]; then
    BROWSER_BIN="${SCRIPT_DIR}/ce-net-browser.sh"
  elif [ -x /usr/local/bin/ce-net-browser ]; then
    BROWSER_BIN="/usr/local/bin/ce-net-browser"
  elif command -v ce-net-browser >/dev/null 2>&1; then
    BROWSER_BIN="$(command -v ce-net-browser)"
  fi
fi

python3 - "$SRC_DIR" "$SLUG" "$TITLE" "$SITES_DIR" "$REGISTRY_DIR" "$TARGET_PEER" "$MESH_TOKEN" "$REGISTER_COMMS" "$COMMS_URL" "$DO_VERIFY" "$BROWSER_BIN" "$JSON_OUT" "$USE_BLUETOOTH" "$LOCAL_ONLY" "$REQUIRE_CLOUD" "$CLOUD_URL" "$REPLICAS" <<'PYEOF'
import base64, hashlib, json, os, re, shutil, socket, ssl, subprocess, sys, time, urllib.error, urllib.request
from pathlib import Path

(
    src_arg, slug, title_arg, sites_dir_arg, reg_dir_arg,
    target_peer, mesh_token, reg_comms_str, comms_url_override,
    do_verify_str, browser_bin, json_out_str, use_bt_str,
    local_only_str, require_cloud_str, cloud_url, replicas_str
) = sys.argv[1:18]

register_comms = reg_comms_str == "1"
do_verify = do_verify_str == "1"
json_out = json_out_str == "1"
use_bluetooth = use_bt_str == "1"
local_only = local_only_str == "1"
require_cloud = require_cloud_str == "1"
try:
    replicas = max(1, int(replicas_str or "1"))
except ValueError:
    replicas = 1

slug = slug.strip().lower()
if not re.fullmatch(r"[a-z][a-z0-9-]{2,39}", slug) or "--" in slug or slug.endswith("-") or slug.startswith("xn--"):
    print(f"[ce-deploy] ERROR: invalid slug {slug!r} (must be 3-40 lowercase letters/digits/single-hyphens, starting with a-z)", file=sys.stderr)
    sys.exit(2)

src_root = Path(src_arg).resolve()
if not src_root.is_dir():
    print(f"[ce-deploy] ERROR: source directory not found: {src_root}", file=sys.stderr)
    sys.exit(2)

# Support direct index.html OR common build output dirs (dist/, build/, public/)
site_src = None
for cand in (src_root, src_root / "dist", src_root / "build", src_root / "public"):
    if (cand / "index.html").is_file():
        site_src = cand
        break
if site_src is None:
    print(f"[ce-deploy] ERROR: no index.html found in {src_root} (also checked dist/, build/, public/)", file=sys.stderr)
    sys.exit(2)

title = title_arg.strip() or " ".join(w.capitalize() for w in slug.split("-"))

def atomic_write(path: Path, data: bytes, mode: int = 0o644) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.parent / f".{path.name}.tmp.{os.getpid()}.{time.time_ns()}"
    fd = os.open(str(tmp), os.O_WRONLY | os.O_CREAT | os.O_EXCL, mode)
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        os.replace(tmp, path)
    except Exception:
        try:
            tmp.unlink(missing_ok=True)
        except Exception:
            pass
        raise

# Copy site assets safely (skip .git, node_modules, symlinks escaping src_root, hidden secret files)
SKIP_DIRS = {".git", "node_modules", "target", "__pycache__", ".venv", ".ce-deploy-tmp"}
ALLOWED_CLOUD_EXTS = {
    "html", "htm", "css", "js", "mjs", "json", "txt", "svg",
    "png", "jpg", "jpeg", "webp", "avif", "gif", "ico",
    "woff", "woff2", "wasm", "glb", "gltf",
}
NEVER_CLOUD_FILES = {"mesh-bridge.js", "sw.js", "service-worker.js", "_worker.js", "_routes.json", "_headers", "_redirects"}
CLOUD_MAX_FILES = 64
CLOUD_MAX_FILE = 256 * 1024
CLOUD_MAX_BYTES = 512 * 1024

sites_root = Path(sites_dir_arg).expanduser()
dest_dir = sites_root / slug
dest_dir.mkdir(parents=True, exist_ok=True)

copied_files = []
cloud_files = []
cloud_bytes = 0
total_bytes = 0
for dirpath, dirnames, filenames in os.walk(site_src, followlinks=False):
    dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS and not d.startswith(".")]
    rel_dir = Path(dirpath).relative_to(site_src)
    for fname in sorted(filenames):
        if fname.startswith(".") or fname.endswith((".key", ".pem", ".env")):
            continue
        sp = Path(dirpath) / fname
        if sp.is_symlink() or not sp.is_file():
            continue
        rel_path = rel_dir / fname if str(rel_dir) != "." else Path(fname)
        rel_posix = rel_path.as_posix()
        dp = dest_dir / rel_path
        data = sp.read_bytes()
        atomic_write(dp, data, 0o644)
        copied_files.append(rel_posix)
        total_bytes += len(data)
        base_low = fname.lower()
        ext = base_low.rsplit(".", 1)[-1] if "." in base_low else ""
        if ext in ALLOWED_CLOUD_EXTS and base_low not in NEVER_CLOUD_FILES:
            if len(data) <= CLOUD_MAX_FILE and len(cloud_files) < CLOUD_MAX_FILES and (cloud_bytes + len(data)) <= CLOUD_MAX_BYTES:
                cloud_files.append({"path": rel_posix, "base64": base64.b64encode(data).decode("ascii")})
                cloud_bytes += len(data)

index_bytes = (dest_dir / "index.html").read_bytes()
index_sha = hashlib.sha256(index_bytes).hexdigest()

# Sovereign Ed25519 node identity + signing key (for cryptographically authenticated cloud publish)
def load_or_create_ed25519():
    try:
        from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
        from cryptography.hazmat.primitives.serialization import Encoding, PrivateFormat, PublicFormat, NoEncryption
    except Exception:
        return None, ""

    key_candidates = [
        os.environ.get("CE_IDENTITY_KEY", ""),
        "/etc/ce-os/identity/sovereign.key",
        str(Path.home() / ".config/ce-os/identity/sovereign.key"),
    ]
    for kp in key_candidates:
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
    raw_seed = sk.private_bytes(Encoding.Raw, PrivateFormat.Raw, NoEncryption())
    dst = Path.home() / ".config/ce-os/identity/sovereign.key"
    try:
        dst.parent.mkdir(parents=True, exist_ok=True)
        atomic_write(dst, raw_seed.hex().encode("ascii"), 0o600)
        atomic_write(dst.with_suffix(".pub"), (pk_hex + "\n").encode("ascii"), 0o644)
    except Exception:
        pass
    return sk, pk_hex

ed25519_sk, sovereign_hex = load_or_create_ed25519()
if not sovereign_hex:
    for pub_p in ("/etc/ce-os/identity/sovereign.pub", str(Path.home() / ".config/ce-os/identity/sovereign.pub")):
        if os.path.isfile(pub_p):
            cand = Path(pub_p).read_text(encoding="utf-8", errors="ignore").strip().lower()
            if re.fullmatch(r"[0-9a-f]{64}", cand):
                sovereign_hex = cand
                break
if not sovereign_hex:
    sovereign_hex = hashlib.sha256(f"ce-deploy:{socket.gethostname()}".encode("utf-8")).hexdigest()

cloud_cap = os.environ.get("CE_CLOUD_CAP", "").strip()
if not cloud_cap:
    for cap_p in ("/etc/ce-os/identity/qwen4-cloud.cap", str(Path.home() / ".config/ce-os/qwen4-cloud.cap"), str(Path.home() / ".config/ce-hosting/qwen4-naming.cap")):
        if os.path.isfile(cap_p):
            cloud_cap = Path(cap_p).read_text(encoding="utf-8", errors="ignore").strip()
            break

# Discover local ce-market endpoint from cell-registry (zero hardcoded ports)
reg_dir = Path(reg_dir_arg)
market_ep = None
node_id = sovereign_hex
for fname in ("ui.market.cell.json", "market.catalog.cell.json"):
    p = reg_dir / fname
    if p.is_file():
        try:
            d = json.loads(p.read_text(encoding="utf-8"))
            ep = (d.get("local_endpoint") or d.get("endpoint") or "").strip().split("?", 1)[0].rstrip("/")
            if ep.startswith(("http://", "https://")):
                market_ep = ep
                if d.get("node_id"):
                    node_id = str(d["node_id"])
                break
        except Exception:
            pass

lan_ip = "127.0.0.1"
try:
    out = subprocess.check_output(["hostname", "-I"], text=True, timeout=2).strip().split()
    for ip in out:
        if ip and ip != "127.0.0.1" and ":" not in ip:
            lan_ip = ip
            break
except Exception:
    pass

local_url = f"{market_ep}/sites/{slug}/" if market_ep else ""
lan_url = local_url.replace("127.0.0.1", lan_ip) if local_url else ""
now = int(time.time())

# 1. Publish to Cloudflare wildcard *.ce-net.com (https://<slug>.ce-net.com/) with valid TLS!
public_url = ""
cloud_slug = slug
cloud_release = ""
tls_verified = False
cloud_http_status = None
cloud_error = ""

if not local_only and cloud_url:
    if not any(f["path"] == "index.html" for f in cloud_files):
        cloud_error = "index.html exceeds 256 KiB cloud file limit or bundle > 512 KiB"
    else:
        pub_body = json.dumps({
            "slug": slug,
            "title": title,
            "description": f"Hosted on ce-net via ce-deploy ({socket.gethostname()})",
            "node_id": sovereign_hex,
            "files": cloud_files,
        }).encode("utf-8")
        pub_ts = str(int(time.time()))
        pub_hdrs = {
            "Content-Type": "application/json",
            "User-Agent": "ce-deploy/2.0",
            "X-CE-Node-Id": sovereign_hex,
        }
        if ed25519_sk is not None:
            sig_msg = f"ce-cloud-publish-v1\n{pub_ts}\n{sovereign_hex}\n{slug}\n{hashlib.sha256(pub_body).hexdigest()}".encode("utf-8")
            pub_hdrs["X-CE-Ts"] = pub_ts
            pub_hdrs["X-CE-Sig"] = ed25519_sk.sign(sig_msg).hex()
        if cloud_cap:
            pub_hdrs["X-CE-Cap"] = cloud_cap
        try:
            req = urllib.request.Request(cloud_url, data=pub_body, headers=pub_hdrs, method="POST")
            with urllib.request.urlopen(req, timeout=30) as resp:
                pub_res = json.loads(resp.read().decode("utf-8", errors="replace"))
            if pub_res.get("ok") and pub_res.get("url"):
                public_url = str(pub_res["url"]).strip()
                cloud_slug = str(pub_res.get("slug") or slug)
                cloud_release = str(pub_res.get("release") or "")
            else:
                cloud_error = str(pub_res.get("error") or "cloud publisher returned non-ok")
        except urllib.error.HTTPError as e:
            cloud_error = f"HTTP {e.code}: {e.read().decode('utf-8', errors='replace')[:200]}"
        except Exception as e:
            cloud_error = str(e)

    # Verify live HTTPS 200 + valid TLS certificate + non-empty HTML on https://<slug>.ce-net.com/
    if public_url and do_verify:
        ssl_ctx = ssl.create_default_context()
        last_v_err = ""
        for _attempt in range(6):
            try:
                vreq = urllib.request.Request(public_url, headers={"User-Agent": "ce-deploy-tls-verify/2.0"})
                with urllib.request.urlopen(vreq, timeout=10, context=ssl_ctx) as vresp:
                    vbody = vresp.read()
                    cloud_http_status = vresp.status
                    x_rel = vresp.headers.get("x-ce-release", "")
                    if vresp.status == 200 and len(vbody) >= 16 and (not cloud_release or not x_rel or x_rel == cloud_release):
                        tls_verified = True
                        break
                    last_v_err = f"status={vresp.status} bytes={len(vbody)} x-ce-release={x_rel!r}"
            except Exception as e:
                last_v_err = str(e)
            time.sleep(0.8)
        if not tls_verified:
            cloud_error = f"TLS/HTTPS verification failed at {public_url}: {last_v_err}"

    if require_cloud and (not public_url or (do_verify and not tls_verified)):
        print(f"[ce-deploy] ERROR: cloud HTTPS publish failed: {cloud_error}", file=sys.stderr)
        sys.exit(5)

meta = {
    "slug": slug,
    "cloud_slug": cloud_slug,
    "title": title,
    "prompt": f"Deployed via ce-deploy from {site_src}",
    "ce_uri": f"ce://site/{slug}",
    "public_url": public_url,
    "tls_verified": tls_verified,
    "release": cloud_release,
    "live_path": f"/sites/{slug}/",
    "lan_url": lan_url,
    "disk_path": str(dest_dir / "index.html"),
    "generator": "ce-deploy",
    "created_unix": now,
    "sha256": index_sha,
    "owner_handle": os.environ.get("USER", "developer"),
    "owner_name": os.environ.get("USER", "developer"),
    "org": os.environ.get("CE_ORG", "ce-net"),
}
atomic_write(dest_dir / "site.json", (json.dumps(meta, indent=2) + "\n").encode("utf-8"), 0o644)

registry_written = None
if (market_ep or public_url) and reg_dir.is_dir() and os.access(reg_dir, os.W_OK):
    ann = {
        "schema": "ce-cell-registry/v1",
        "cell": f"site.{slug}",
        "capability": f"site.{slug}",
        "ce_uri": f"ce://site/{slug}",
        "cell_uri": f"ce://site/{slug}",
        "title": title,
        "public_url": public_url,
        "tls_verified": tls_verified,
        "endpoint": public_url or lan_url or local_url,
        "local_endpoint": local_url,
        "disk_path": str(dest_dir / "index.html"),
        "sha256": index_sha,
        "node_id": node_id,
        "pid": os.getpid(),
        "announced_unix": now,
        "capabilities": [f"ce://site/{slug}", "ce://sites/host"],
    }
    reg_file = reg_dir / f"site.{slug}.cell.json"
    atomic_write(reg_file, (json.dumps(ann, indent=2) + "\n").encode("utf-8"), 0o644)
    registry_written = str(reg_file)

# Verify local ce://site/<slug> resolution via ce-net-browser --resolve-only when local market is running
verified_url = public_url if tls_verified else None
verified_http = cloud_http_status if tls_verified else None
if do_verify and market_ep:
    local_check_url = local_url
    if browser_bin and os.access(browser_bin, os.X_OK):
        benv = dict(os.environ, CE_CELL_REGISTRY_DIR=str(reg_dir))
        r = subprocess.run([browser_bin, "--resolve-only", f"ce://site/{slug}"], env=benv, capture_output=True, text=True, timeout=8)
        if r.returncode != 0:
            print(f"[ce-deploy] ERROR: ce-net-browser --resolve-only ce://site/{slug} failed: {r.stderr.strip()}", file=sys.stderr)
            sys.exit(3)
        local_check_url = r.stdout.strip()

    # Check local endpoint SHA-256 only when resolved to local loopback/LAN HTTP
    if local_check_url.startswith("http://"):
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        req = urllib.request.Request(local_check_url, headers={"User-Agent": "ce-deploy/2.0"})
        try:
            with opener.open(req, timeout=6) as resp:
                body = resp.read()
                if not verified_url:
                    verified_url = local_check_url
                    verified_http = resp.status
                if hashlib.sha256(body).hexdigest() != index_sha:
                    print(f"[ce-deploy] ERROR: served HTML at {local_check_url} does not match deployed SHA-256!", file=sys.stderr)
                    sys.exit(3)
        except Exception as e:
            print(f"[ce-deploy] ERROR: failed local HTTP verification at {local_check_url}: {e}", file=sys.stderr)
            sys.exit(3)

# Optional cross-laptop remote deploy (--to <peer-endpoint> or --replicas > 1)
def push_to_peer(peer_base: str) -> dict:
    receive_url = f"{peer_base.strip().rstrip('/')}/api/site/receive"
    payload = json.dumps({
        "slug": slug,
        "title": title,
        "prompt": meta["prompt"],
        "html": index_bytes.decode("utf-8", errors="replace"),
        "sha256": index_sha,
        "public_url": public_url,
        "source_node_id": node_id,
        "owner_handle": meta["owner_handle"],
        "owner_name": meta["owner_name"],
        "org": meta["org"],
    }).encode("utf-8")
    hdrs = {"Content-Type": "application/json", "User-Agent": "ce-deploy/2.0"}
    if mesh_token:
        hdrs["Authorization"] = f"Bearer {mesh_token}"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    req = urllib.request.Request(receive_url, data=payload, headers=hdrs, method="POST")
    with opener.open(req, timeout=15) as resp:
        return json.loads(resp.read().decode("utf-8", errors="replace"))

remote_receipt = None
if target_peer:
    try:
        remote_receipt = push_to_peer(target_peer)
        if not remote_receipt.get("ok") or remote_receipt.get("sha256") != index_sha:
            print(f"[ce-deploy] ERROR: remote peer deploy verification failed: {remote_receipt}", file=sys.stderr)
            sys.exit(4)
    except urllib.error.HTTPError as e:
        err_body = e.read().decode("utf-8", errors="replace")
        print(f"[ce-deploy] ERROR: remote peer {target_peer} returned HTTP {e.code}: {err_body}", file=sys.stderr)
        sys.exit(4)
    except Exception as e:
        print(f"[ce-deploy] ERROR: remote peer {target_peer} unreachable: {e}", file=sys.stderr)
        sys.exit(4)

replica_receipts = []
if replicas > 1:
    peers_file = Path("/run/ce-os/cluster-peers.json")
    if peers_file.is_file():
        try:
            pdata = json.loads(peers_file.read_text(encoding="utf-8"))
            for p in (pdata.get("peers") or []):
                if len(replica_receipts) >= (replicas - 1):
                    break
                if p.get("self"):
                    continue
                pip, pport = p.get("ip"), p.get("port")
                if pip and pport:
                    try:
                        rec = push_to_peer(f"http://{pip}:{pport}")
                        if rec.get("ok"):
                            replica_receipts.append(rec)
                    except Exception:
                        pass
        except Exception:
            pass

# Optional ce.comms registration (--comms)
comms_receipt = None
if register_comms:
    tok = os.environ.get("CE_IRC_ADMIN_TOKEN", "").strip()
    if not tok:
        ce_key = shutil.which("ce-key") or str(Path.home() / ".local/bin/ce-key")
        if os.path.exists(ce_key):
            try:
                r = subprocess.run([ce_key, "get", "CE_IRC_ADMIN_TOKEN"], capture_output=True, text=True, timeout=5)
                if r.returncode == 0:
                    tok = r.stdout.strip()
            except Exception:
                pass
    comms_ep = comms_url_override.strip() or "https://coms.ce-net.com/ce/call"
    if not comms_ep.endswith("/ce/call"):
        comms_ep = comms_ep.rstrip("/") + "/ce/call"
    # ALWAYS register clean HTTPS subdomain or canonical capability URI (NEVER raw-IP ce://web/<ip>:<port>!)
    access_url = public_url or f"ce://site/{slug}"
    resolved_ep = public_url or (remote_receipt or {}).get("lan_url") or lan_url or local_url or ""
    host_node = (remote_receipt or {}).get("host_node_id") or node_id
    c_payload = json.dumps({
        "cap": "ce://comms/sites.register",
        "slug": slug,
        "title": title,
        "ce_uri": f"ce://site/{slug}",
        "public_url": public_url,
        "access_url": access_url,
        "resolved_endpoint": resolved_ep,
        "builder_handle": meta["owner_handle"],
        "builder_org": meta["org"],
        "host_node_id": host_node,
        "host_owner_handle": meta["owner_handle"],
        "host_org": meta["org"],
        "sha256": index_sha,
        "price_kes": 0,
    }).encode("utf-8")
    hdrs = {"Content-Type": "application/json", "User-Agent": "ce-deploy/2.0"}
    if tok:
        hdrs["Authorization"] = f"Bearer {tok}"
    req = urllib.request.Request(comms_ep, data=c_payload, headers=hdrs, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=8) as resp:
            comms_receipt = json.loads(resp.read().decode("utf-8", errors="replace"))
    except Exception as e:
        comms_receipt = {"ok": False, "error": str(e)}

bt_receipt = None
if use_bluetooth:
    bt_bin = os.environ.get("CE_BT_MESH_BIN") or shutil.which("ce-bt-mesh") or "/usr/local/bin/ce-bt-mesh"
    if not os.path.isfile(bt_bin) or not os.access(bt_bin, os.X_OK):
        print(f"[ce-deploy] ERROR: --bluetooth requested but ce-bt-mesh binary not found at {bt_bin}", file=sys.stderr)
        sys.exit(1)
    bt_env = os.environ.copy()
    bt_env["CE_CELL_REGISTRY_DIR"] = reg_dir_arg
    r_bt = subprocess.run(
        [bt_bin, "host", str(dest_dir), "--name", slug, "--title", title, "--json"],
        env=bt_env,
        capture_output=True,
        text=True,
    )
    if r_bt.returncode != 0:
        print(f"[ce-deploy] ERROR: ce-bt-mesh host failed: {r_bt.stderr or r_bt.stdout}", file=sys.stderr)
        sys.exit(1)
    try:
        bt_receipt = json.loads(r_bt.stdout)
    except Exception:
        bt_receipt = {"ok": True, "raw": r_bt.stdout.strip()}

result = {
    "ok": True,
    "slug": slug,
    "cloud_slug": cloud_slug,
    "title": title,
    "ce_uri": f"ce://site/{slug}",
    "public_url": public_url,
    "tls_verified": tls_verified,
    "cloud_http": cloud_http_status,
    "cloud_release": cloud_release,
    "cloud_error": cloud_error or None,
    "source_dir": str(site_src),
    "dest_dir": str(dest_dir),
    "files_copied": len(copied_files),
    "total_bytes": total_bytes,
    "sha256": index_sha,
    "registry_file": registry_written,
    "resolved_url": verified_url,
    "verified_http": verified_http,
    "remote_receipt": remote_receipt,
    "replica_receipts": replica_receipts,
    "comms_receipt": comms_receipt,
    "bluetooth_receipt": bt_receipt,
}
if json_out:
    print(json.dumps(result, indent=2))
else:
    print(f"[ce-deploy] Deployed {slug} ({len(copied_files)} file(s), {total_bytes}B, sha256={index_sha[:12]}...)")
    if public_url:
        tls_tag = f"HTTP {cloud_http_status}, valid Cloudflare TLS verified" if tls_verified else f"unverified ({cloud_error})"
        print(f"  Public HTTPS  : {public_url}  ({tls_tag})")
    elif cloud_error and not local_only:
        print(f"  Public HTTPS  : OFFLINE/SKIPPED ({cloud_error})")
    print(f"  Canonical URI : ce://site/{slug}  (open via: ce-browser ce://site/{slug})")
    if verified_url and not public_url:
        print(f"  Verified via  : net.uri.resolve -> HTTP {verified_http}, SHA-256 verified")
    if bt_receipt:
        print(f"  Bluetooth     : ce-scale CEBT1 active (bt_mac={bt_receipt.get('bt_mac')}, mac: ce-bt-open ce://site/{slug})")
    if remote_receipt:
        print(f"  Peer Replica  : host={remote_receipt.get('host_node_id')} (SHA-256 verified)")
    if replica_receipts:
        print(f"  LAN Replicas  : {len(replica_receipts)} sibling laptop(s)")
    if comms_receipt:
        print(f"  ce.comms      : ok={comms_receipt.get('ok')}")
PYEOF
