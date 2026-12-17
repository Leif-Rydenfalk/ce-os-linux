#!/usr/bin/env bash
# [neon] author: neon — ce-net Browser Launcher (Zero Hardcoded Ports / Strict Hosted-App Resolution)
# Resolves ce://site/<slug>, ce://comms/hub, ce://home, ce://market, and peer ce://<capability> URIs
# directly to the ACTUAL hosted app endpoint — NEVER silently hijacking a hosted app back to ce://market!
#
# Usage:
#   ce-net-browser [--resolve-only] <ce://uri | http://url>
set -euo pipefail

RESOLVE_ONLY=0
if [ "${1:-}" = "--resolve-only" ]; then
  RESOLVE_ONLY=1
  shift
fi

RAW_TARGET="${1:-ce://market}"
case "$RAW_TARGET" in
  cell://*) RAW_TARGET="ce://${RAW_TARGET#cell://}" ;;
  CELL://*) RAW_TARGET="ce://${RAW_TARGET#CELL://}" ;;
  CE://*)   RAW_TARGET="ce://${RAW_TARGET#CE://}" ;;
esac

REGISTRY_DIR="${CE_CELL_REGISTRY_DIR:-/run/ce-os/cell-registry}"
LOG_DIR="/var/log/ce-os"
if [ ! -w "$LOG_DIR" ]; then
  LOG_DIR="${HOME:-/tmp}/.local/state/ce-os"
  mkdir -p "$LOG_DIR" 2>/dev/null || LOG_DIR="/tmp"
fi
LOG_FILE="${LOG_DIR}/browser-resolve.log"

log_event() {
  local level="$1"
  shift
  printf '%s [%s] target=%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$level" "$RAW_TARGET" "$*" >>"$LOG_FILE" 2>/dev/null || true
}

# Reject or auto-canonicalize broken raw-IP ce://web/<ip>:<port>/ links!
# AIs & apps MUST host via `ce-deploy --name <slug>` and open clean `ce://site/<slug>` URIs.
canonicalize_raw_ip_target() {
  local target="$1"
  command -v python3 >/dev/null 2>&1 || { printf '%s' "$target"; return 0; }
  python3 - "$REGISTRY_DIR" "$target" <<'PYEOF'
import glob, ipaddress, json, os, re, sys

reg_dir, raw = sys.argv[1], sys.argv[2].strip()
if not raw.startswith("ce://web/"):
    print(raw)
    sys.exit(0)

base, q = (raw.split("?", 1) + [""])[:2]
rest = base[len("ce://web/"):]
for pfx in ("http://", "https://"):
    if rest.startswith(pfx):
        rest = rest[len(pfx):]
auth, path = (rest.split("/", 1) + [""])[:2]
host_port = auth.rsplit("@", 1)[-1]
if host_port.startswith("[") and "]" in host_port:
    host = host_port[1:host_port.index("]")]
    port_part = host_port[host_port.index("]") + 1:].lstrip(":")
else:
    host, _, port_part = host_port.partition(":")
host_lo = host.strip().lower()

is_raw_ip = (
    host_lo in ("localhost", "0.0.0.0")
    or host_lo.endswith(".localhost")
    or host_lo.endswith(".local")
    or "." not in host_lo
    or (port_part.isdigit() and int(port_part) != 443)
)
if not is_raw_ip:
    try:
        ipaddress.ip_address(host_lo)
        is_raw_ip = True
    except ValueError:
        is_raw_ip = False

if not is_raw_ip:
    print(raw)
    sys.exit(0)

# 1. Direct /sites/<slug> recovery -> ce://site/<slug>
m = re.match(r"^sites/([a-z0-9][a-z0-9-]{0,47})(?:/(.*))?$", path.strip("/"))
if m:
    slug, tail = m.group(1), (m.group(2) or "").strip("/")
    out = f"ce://site/{slug}" + (f"/{tail}" if tail else "")
    if q:
        out += f"?{q}"
    print(out)
    sys.exit(0)

# 2. Reverse-map against live cell-registry endpoints
needle = f"http://{auth}/{path}".rstrip("/")
origin = f"http://{auth}"
for p in sorted(glob.glob(os.path.join(reg_dir, "*.json"))):
    try:
        d = json.load(open(p, "r", encoding="utf-8"))
    except Exception:
        continue
    if not isinstance(d, dict):
        continue
    ce_uri = (d.get("ce_uri") or d.get("cell_uri") or "").strip().rstrip("/")
    if not ce_uri or ce_uri.startswith("ce://web/"):
        continue
    for k in ("endpoint", "local_endpoint", "door_addr"):
        ep = (d.get(k) or "").strip().rstrip("/")
        if not ep:
            continue
        if not ep.startswith(("http://", "https://")) and ":" in ep:
            ep = "http://" + ep
        if needle == ep:
            print(ce_uri + (f"?{q}" if q else ""))
            sys.exit(0)
        if needle.startswith(ep + "/"):
            suf = needle[len(ep) + 1:]
            print(f"{ce_uri}/{suf}" + (f"?{q}" if q else ""))
            sys.exit(0)
        if ep == origin:
            out = f"{ce_uri}/{path}" if path else ce_uri
            print(out + (f"?{q}" if q else ""))
            sys.exit(0)

sys.stderr.write(
    f"[ce-net-browser] REFUSED broken raw-IP URI '{raw}'. "
    "Host apps with `ce-deploy <dir> --name <slug>` and open clean `ce://site/<slug>` via net.uri.resolve.\n"
)
sys.exit(4)
PYEOF
}

if [[ "$RAW_TARGET" == ce://web/* ]]; then
  CANON_TARGET="$(canonicalize_raw_ip_target "$RAW_TARGET")" || {
    log_event "FAIL" "resolved=REFUSED reason=raw_ip_ce_web_uri"
    exit 4
  }
  if [ "$CANON_TARGET" != "$RAW_TARGET" ]; then
    log_event "REWRITE" "canonical=${CANON_TARGET}"
    RAW_TARGET="$CANON_TARGET"
  fi
fi

http_alive() {
  local url="$1"
  command -v curl >/dev/null 2>&1 || return 0
  curl -sf --noproxy '*' -A 'ce-net-browser/1.0' --max-time 2 -o /dev/null "$url" 2>/dev/null
}

# Python-assisted exact JSON registry scanner (handles site.<slug>, ce_uri, local_endpoint, and stale rotated ports)
resolve_from_registry_json() {
  local target="$1"
  command -v python3 >/dev/null 2>&1 || return 1
  python3 - "$REGISTRY_DIR" "$target" <<'PYEOF'
import glob, json, os, sys, urllib.request

reg_dir, target = sys.argv[1], sys.argv[2].strip()
query_str = ""
if "?" in target:
    target, query_str = target.split("?", 1)
norm = target.rstrip("/")
body = norm[len("ce://"):] if norm.startswith("ce://") else norm
parts = body.split("/")
head = parts[0] if parts else ""
slug = parts[1] if len(parts) > 1 else ""
tail = "/".join(parts[2:]) if len(parts) > 2 else ""

def attach_query(url, extra_q):
    if not extra_q:
        return url
    sep = "&" if "?" in url else "?"
    return f"{url}{sep}{extra_q}"

opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
def is_live(url):
    try:
        req = urllib.request.Request(
            url,
            method="GET",
            headers={"User-Agent": "ce-net-browser/1.0"},
        )
        with opener.open(req, timeout=1.5) as r:
            return 200 <= r.status < 400
    except Exception:
        return False

def normalize_ep(raw):
    s = (raw or "").strip()
    if not s:
        return ""
    if s.startswith(("http://", "https://")):
        return s
    if "://" not in s and ":" in s:
        return f"http://{s}"
    return ""

# Map well-known ce:// URIs to canonical capability names
aliases = {norm, body}
default_view_q = ""
if head == "site" and slug:
    aliases.add(f"site.{slug}")
    aliases.add(f"ce://site/{slug}")
elif head == "devices" or (head == "cap" and slug == "devices"):
    aliases.update({"ce.devices", "ce://devices", "ce://cap/devices"})
elif head == "comms":
    aliases.update({"ce.comms", "ce://comms/hub", "comms.hub"})
elif head == "ops":
    aliases.update({"ops.dashboard", "ce://ops/dashboard", "ui.ops", "ui.home", "ce://home"})
    default_view_q = "view=ops"
elif head == "home":
    aliases.update({"ui.home", "ce://home"})
    default_view_q = "view=home"
elif head == "market":
    aliases.update({"ui.market", "market.catalog", "ce://market"})
elif head == "qwen4":
    aliases.update({"ui.market", "market.catalog", "ce://market"})
    default_view_q = "view=qwen4"
elif head == "games":
    aliases.update({"games.launcher", "ce://games"})
    default_view_q = "view=games"
else:
    aliases.add(head)
    aliases.add(body.replace("/", "."))

effective_q = query_str if query_str else default_view_q

candidates = []
market_ep = None
for path in sorted(glob.glob(os.path.join(reg_dir, "*.json"))):
    try:
        with open(path, "r", encoding="utf-8") as f:
            d = json.load(f)
    except Exception:
        continue
    if not isinstance(d, dict):
        continue
    door_ep = normalize_ep(d.get("door_addr"))
    ep = normalize_ep(d.get("local_endpoint") or d.get("endpoint") or door_ep)
    lan_ep = normalize_ep(d.get("endpoint"))
    ce_uri = (d.get("ce_uri") or d.get("cell_uri") or d.get("uri") or "").strip().rstrip("/")
    cap = (d.get("capability") or d.get("cap") or d.get("cell") or d.get("name") or "").strip()
    caps = set(d.get("capabilities") or [])
    if cap in ("ui.market", "market.catalog") and ep.startswith(("http://", "https://")):
        market_ep = ep.rstrip("/")

    matched = (
        ce_uri in aliases
        or cap in aliases
        or any(c.rstrip("/") in aliases for c in caps if isinstance(c, str))
    )
    if matched:
        pub_ep = normalize_ep(d.get("public_url"))
        for cand in (pub_ep, ep, lan_ep, door_ep):
            if cand and cand.startswith(("http://", "https://")) and cand not in candidates:
                candidates.append(cand)

# If target is ce://site/<slug>, also add live ui.market /sites/<slug>/ fallback in case site.<slug>.cell.json port rotated
if head == "site" and slug and market_ep:
    site_url = f"{market_ep}/sites/{slug}/"
    if tail:
        site_url += tail
    if site_url not in candidates:
        candidates.append(site_url)

# Prefer a live endpoint!
for cand in candidates:
    url = cand
    if tail and head == "site" and not url.rstrip("/").endswith(tail.rstrip("/")):
        url = url.rstrip("/") + "/" + tail
    if is_live(url):
        final_url = attach_query(url.rstrip("/") + "/" if url.count("/") < 3 else url, effective_q)
        print(final_url)
        sys.exit(0)

# Second pass: for ce://ops/dashboard, ce://home, ce://market, ce://qwen4, ce://games add view/query cleanly if alive
if head in ("ops", "home", "market", "qwen4", "games") and market_ep and is_live(market_ep + "/"):
    print(attach_query(market_ep + "/", effective_q))
    sys.exit(0)
if head == "devices" or (head == "cap" and slug == "devices"):
    print(attach_query("https://coms.ce-net.com/v1/devices/ui", effective_q))
    sys.exit(0)
if head == "site" and slug:
    import re as _re
    if _re.fullmatch(r"[a-z][a-z0-9-]{2,39}", slug) and "--" not in slug and not slug.endswith("-"):
        pub_url = f"https://{slug}.ce-net.com/" + (tail if tail else "")
        if is_live(pub_url):
            print(attach_query(pub_url, effective_q))
            sys.exit(0)
if head == "comms":
    # Fall back to global ce.comms hub if local daemon is down
    print("https://coms.ce-net.com/")
    sys.exit(0)

sys.exit(1)
PYEOF
}

resolve_uri() {
  local u="$1"
  case "$u" in
    http://*|https://*)
      printf '%s' "$u"
      return 0
      ;;
  esac

  # 1. Exact local cell-registry resolution (checks liveness; never silently dumps ce://site/<slug> to ce://market!)
  local ep=""
  ep="$(resolve_from_registry_json "$u" 2>/dev/null || true)"
  if [ -n "$ep" ]; then
    printf '%s' "$ep"
    return 0
  fi

  # 2. Installed net.uri.resolve cell or /usr/local/bin/ce-resolve (peer-synced LAN/mesh sites)
  local resolver_bin=""
  if [ -x /opt/ce-os/cells/net.uri.resolve/run ]; then
    resolver_bin="/opt/ce-os/cells/net.uri.resolve/run"
  elif [ -x /usr/local/bin/ce-resolve ]; then
    resolver_bin="/usr/local/bin/ce-resolve"
  elif command -v ce-resolve >/dev/null 2>&1; then
    resolver_bin="$(command -v ce-resolve)"
  fi
  if [ -n "$resolver_bin" ]; then
    ep="$(CE_CELL_REGISTRY_DIR="$REGISTRY_DIR" "$resolver_bin" "$u" 2>/dev/null | grep -Eo 'https?://[^"[:space:]]+' | head -n1 || true)"
    if [ -n "$ep" ] && http_alive "$ep"; then
      printf '%s' "$ep"
      return 0
    fi
  fi

  # 3. Mesh-wide ce-scale / ce cell resolution
  if command -v ce-scale >/dev/null 2>&1; then
    ep="$(ce-scale resolve "$u" 2>/dev/null | grep -Eo 'https?://[^"[:space:]]+' | head -n1 || true)"
    if [ -n "$ep" ] && http_alive "$ep"; then
      printf '%s' "$ep"
      return 0
    fi
  fi

  # 4. Wake on-demand for known core services ONLY when NOT in --resolve-only mode
  #    (prevents polkit/pkttyagent side-effects during --dry-run / --resolve-only checks!)
  if [ "$RESOLVE_ONLY" -eq 0 ]; then
    case "$u" in
      ce://market|ce://market/*|ce://home|ce://home/*|ce://ops|ce://ops/*)
        command -v systemctl >/dev/null 2>&1 && systemctl start ce-market.service 2>/dev/null || true
        sleep 1
        ep="$(resolve_from_registry_json "$u" 2>/dev/null || true)"
        [ -n "$ep" ] && { printf '%s' "$ep"; return 0; }
        ;;
      ce://comms|ce://comms/*)
        command -v systemctl >/dev/null 2>&1 && systemctl start ce-comms.service 2>/dev/null || true
        sleep 1
        ep="$(resolve_from_registry_json "$u" 2>/dev/null || true)"
        [ -n "$ep" ] && { printf '%s' "$ep"; return 0; }
        ;;
    esac
  fi

  return 1
}

URL="$(resolve_uri "$RAW_TARGET" || true)"
if [ -z "$URL" ]; then
  log_event "FAIL" "resolved=NONE reason=unreachable_or_unregistered"
  echo "[ce-net-browser] ERROR: Hosted app '${RAW_TARGET}' could not be resolved to a live endpoint (refusing to silently redirect to ce://market). See ${LOG_FILE}." >&2
  exit 1
fi

log_event "OK" "resolved=${URL}"
if [ "$RESOLVE_ONLY" -eq 1 ]; then
  printf '%s\n' "$URL"
  exit 0
fi

[ -r /etc/profile.d/ce-bt-proxy.sh ] && . /etc/profile.d/ce-bt-proxy.sh || true
if [ -r "${HOME:-/root}/.config/ce-os/hidpi-scale.env" ]; then
  . "${HOME:-/root}/.config/ce-os/hidpi-scale.env" || true
elif [ -r /run/ce-os/hidpi-scale.env ]; then
  . /run/ce-os/hidpi-scale.env || true
fi
SCALE_ARGS=()
[ -n "${CE_CHROME_SCALE_FLAG:-}" ] && SCALE_ARGS+=("${CE_CHROME_SCALE_FLAG}")
PAC_URL="http://127.0.0.1:8118/proxy.pac"

for bin in google-chrome-stable google-chrome chromium chromium-browser brave-browser firefox-esr firefox epiphany; do
  if command -v "$bin" >/dev/null 2>&1; then
    case "$bin" in
      google-chrome-stable|google-chrome|chromium|chromium-browser|brave-browser)
        exec "$bin" --enable-gpu-rasterization --enable-zero-copy --ignore-gpu-blocklist --ozone-platform-hint=auto --proxy-pac-url="$PAC_URL" --no-first-run "${SCALE_ARGS[@]}" --app="$URL"
        ;;
      firefox|firefox-esr)
        MOZ_ENABLE_WAYLAND=1 exec "$bin" "$URL"
        ;;
      *)
        exec "$bin" "$URL"
        ;;
    esac
  fi
done

echo "[ce-net-browser] Resolved ${RAW_TARGET} -> ${URL}"
