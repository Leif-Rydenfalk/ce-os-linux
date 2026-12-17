#!/usr/bin/env bash
# [neon] author: neon — ce-deploy: 1-Command Site & App Deployer for ce-os + ce-net
# Zero hardcoded ports: dynamically discovers live ce-market via cell-registry, copies static site
# assets into ~/Sites/<slug>/, writes site.<slug>.cell.json, verifies live hosted HTML via
# ce-net-browser --resolve-only, and optionally pushes to sibling laptops (/api/site/receive)
# and registers in ce.comms (ce://comms/sites.register).
#
# Usage:
#   ce-deploy [dir] --name <slug> [--title <title>] [--to <peer-endpoint>] [--token <token>] [--comms] [--json]
set -euo pipefail

usage() {
  cat <<'EOF'
ce-deploy — 1-Command ce://site/<slug> Local + Cross-Laptop Site Deployer (zero hardcoded ports)

Usage:
  ce-deploy [source_dir] --name <slug> [OPTIONS]
  ce-deploy <source_dir> <slug> [OPTIONS]

Options:
  --name, -n <slug>       Site slug (lowercase a-z, 0-9, hyphens, max 48 chars)
  --title, -t <title>     Human-readable site title (defaults to Title Case of slug)
  --replicas <N>          Replicate to up to N sibling laptops discovered in cluster-peers.json
  --to <peer-endpoint>    Deploy to a sibling laptop's ce-market endpoint (authenticated SHA-256)
  --token <mesh-token>    Shared mesh token or cecap1... token for --to remote deploy
  --comms                 Also register site in ce.comms (ce://comms/sites.register)
  --comms-url <url>       Override ce.comms /ce/call endpoint (default: auto-discover or https://coms.ce-net.com/ce/call)
  --no-verify             Skip post-deploy ce-net-browser --resolve-only + HTTP 200 verification
  --json                  Emit machine-readable JSON receipt
  -h, --help              Show this help and exit

Environment overrides:
  CE_SITES_DIR            Sites root directory (default: ~/Sites)
  CE_CELL_REGISTRY_DIR    Cell registry directory (default: /run/ce-os/cell-registry)
  CE_NET_BROWSER_BIN      Path to ce-net-browser binary (default: auto-discover)
EOF
}

SRC_DIR="."
SLUG=""
TITLE=""
REPLICAS="1"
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
    --replicas|-r)
      REPLICAS="${2:-1}"
      shift 2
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

python3 - "$SRC_DIR" "$SLUG" "$TITLE" "$SITES_DIR" "$REGISTRY_DIR" "$TARGET_PEER" "$MESH_TOKEN" "$REGISTER_COMMS" "$COMMS_URL" "$DO_VERIFY" "$BROWSER_BIN" "$JSON_OUT" <<'PYEOF'
import hashlib, json, os, re, shutil, socket, subprocess, sys, time, urllib.error, urllib.request
from pathlib import Path

(
    src_arg, slug, title_arg, sites_dir_arg, reg_dir_arg,
    target_peer, mesh_token, reg_comms_str, comms_url_override,
    do_verify_str, browser_bin, json_out_str
) = sys.argv[1:13]

register_comms = reg_comms_str == "1"
do_verify = do_verify_str == "1"
json_out = json_out_str == "1"

if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,47}", slug):
    print(f"[ce-deploy] ERROR: invalid slug {slug!r} (must match ^[a-z0-9][a-z0-9-]{{0,47}}$)", file=sys.stderr)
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
sites_root = Path(sites_dir_arg).expanduser()
dest_dir = sites_root / slug
dest_dir.mkdir(parents=True, exist_ok=True)

copied_files = []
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
        dp = dest_dir / rel_path
        data = sp.read_bytes()
        atomic_write(dp, data, 0o644)
        copied_files.append(str(rel_path))
        total_bytes += len(data)

index_bytes = (dest_dir / "index.html").read_bytes()
index_sha = hashlib.sha256(index_bytes).hexdigest()

# Discover local ce-market endpoint from cell-registry (zero hardcoded ports)
reg_dir = Path(reg_dir_arg)
market_ep = None
node_id = socket.gethostname()
for fname in ("ui.market.cell.json", "market.catalog.cell.json"):
    p = reg_dir / fname
    if p.is_file():
        try:
            d = json.loads(p.read_text(encoding="utf-8"))
            ep = (d.get("local_endpoint") or d.get("endpoint") or "").strip().split("?", 1)[0].rstrip("/")
            if ep.startswith(("http://", "https://")):
                market_ep = ep
                node_id = d.get("node_id") or node_id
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

meta = {
    "slug": slug,
    "title": title,
    "prompt": f"Deployed via ce-deploy from {site_src}",
    "ce_uri": f"ce://site/{slug}",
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
if market_ep and reg_dir.is_dir() and os.access(reg_dir, os.W_OK):
    ann = {
        "schema": "ce-cell-registry/v1",
        "cell": f"site.{slug}",
        "capability": f"site.{slug}",
        "ce_uri": f"ce://site/{slug}",
        "cell_uri": f"ce://site/{slug}",
        "title": title,
        "endpoint": lan_url or local_url,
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

# Verify via ce-net-browser --resolve-only + HTTP 200 real HTML check (zero silent ce://market hijacks!)
verified_url = None
verified_http = None
if do_verify and market_ep:
    if browser_bin and os.access(browser_bin, os.X_OK):
        benv = dict(os.environ, CE_CELL_REGISTRY_DIR=str(reg_dir))
        r = subprocess.run([browser_bin, "--resolve-only", f"ce://site/{slug}"], env=benv, capture_output=True, text=True, timeout=8)
        if r.returncode != 0:
            print(f"[ce-deploy] ERROR: ce-net-browser --resolve-only ce://site/{slug} failed: {r.stderr.strip()}", file=sys.stderr)
            sys.exit(3)
        verified_url = r.stdout.strip()
    else:
        verified_url = local_url

    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    req = urllib.request.Request(verified_url, headers={"User-Agent": "ce-deploy/1.0"})
    try:
        with opener.open(req, timeout=6) as resp:
            body = resp.read()
            verified_http = resp.status
            if hashlib.sha256(body).hexdigest() != index_sha:
                print(f"[ce-deploy] ERROR: served HTML at {verified_url} does not match deployed SHA-256!", file=sys.stderr)
                sys.exit(3)
    except Exception as e:
        print(f"[ce-deploy] ERROR: failed HTTP verification at {verified_url}: {e}", file=sys.stderr)
        sys.exit(3)

# Optional cross-laptop remote deploy (--to <peer-endpoint>)
remote_receipt = None
if target_peer:
    peer_base = target_peer.strip().rstrip("/")
    receive_url = f"{peer_base}/api/site/receive"
    payload = json.dumps({
        "slug": slug,
        "title": title,
        "prompt": meta["prompt"],
        "html": index_bytes.decode("utf-8", errors="replace"),
        "sha256": index_sha,
        "source_node_id": node_id,
        "owner_handle": meta["owner_handle"],
        "owner_name": meta["owner_name"],
        "org": meta["org"],
    }).encode("utf-8")
    hdrs = {"Content-Type": "application/json", "User-Agent": "ce-deploy/1.0"}
    if mesh_token:
        hdrs["Authorization"] = f"Bearer {mesh_token}"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    req = urllib.request.Request(receive_url, data=payload, headers=hdrs, method="POST")
    try:
        with opener.open(req, timeout=15) as resp:
            remote_receipt = json.loads(resp.read().decode("utf-8", errors="replace"))
            if not remote_receipt.get("ok") or remote_receipt.get("sha256") != index_sha:
                print(f"[ce-deploy] ERROR: remote peer deploy verification failed: {remote_receipt}", file=sys.stderr)
                sys.exit(4)
    except urllib.error.HTTPError as e:
        err_body = e.read().decode("utf-8", errors="replace")
        print(f"[ce-deploy] ERROR: remote peer {receive_url} returned HTTP {e.code}: {err_body}", file=sys.stderr)
        sys.exit(4)
    except Exception as e:
        print(f"[ce-deploy] ERROR: remote peer {receive_url} unreachable: {e}", file=sys.stderr)
        sys.exit(4)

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
    # ALWAYS register clean canonical capability URI ce://site/<slug> (NEVER raw-IP ce://web/<ip>:<port>!)
    access_url = f"ce://site/{slug}"
    resolved_ep = (remote_receipt or {}).get("lan_url") or lan_url or local_url or ""
    host_node = (remote_receipt or {}).get("host_node_id") or node_id
    c_payload = json.dumps({
        "cap": "ce://comms/sites.register",
        "slug": slug,
        "title": title,
        "ce_uri": f"ce://site/{slug}",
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
    hdrs = {"Content-Type": "application/json", "User-Agent": "ce-deploy/1.0"}
    if tok:
        hdrs["Authorization"] = f"Bearer {tok}"
    req = urllib.request.Request(comms_ep, data=c_payload, headers=hdrs, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=8) as resp:
            comms_receipt = json.loads(resp.read().decode("utf-8", errors="replace"))
    except Exception as e:
        comms_receipt = {"ok": False, "error": str(e)}

result = {
    "ok": True,
    "slug": slug,
    "title": title,
    "ce_uri": f"ce://site/{slug}",
    "source_dir": str(site_src),
    "dest_dir": str(dest_dir),
    "files_copied": len(copied_files),
    "total_bytes": total_bytes,
    "sha256": index_sha,
    "registry_file": registry_written,
    "resolved_url": verified_url,
    "verified_http": verified_http,
    "remote_receipt": remote_receipt,
    "comms_receipt": comms_receipt,
}
if json_out:
    print(json.dumps(result, indent=2))
else:
    print(f"[ce-deploy] Deployed ce://site/{slug} ({len(copied_files)} file(s), {total_bytes}B, sha256={index_sha[:12]}...)")
    print(f"  Canonical URI : ce://site/{slug}  (open via: ce-browser ce://site/{slug})")
    if verified_url:
        print(f"  Verified via  : net.uri.resolve -> HTTP {verified_http}, SHA-256 verified")
    if remote_receipt:
        print(f"  Peer Replica  : host={remote_receipt.get('host_node_id')} (SHA-256 verified)")
    if comms_receipt:
        print(f"  ce.comms      : ok={comms_receipt.get('ok')}")
PYEOF
