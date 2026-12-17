#!/usr/bin/env bash
# [neon] author: neon — ce-ota Hybrid Cloud + 10 Designated Seed Laptops + Opportunistic LAN Cache Sync
# Resilient 3-tier signed OTA topology (ZERO single-point-of-failure, ZERO hardcoded ports):
#   Tier 1: Up to 10 Designated Seed Laptops (/etc/ce-os/ota/seed-laptops.conf + deterministic top-10 LAN seeds),
#           discovered emergently via cell.registry (ce://ota/cache) / ce-scale peer adverts.
#   Tier 2: Opportunistic LAN Cache Peers (RFC1918/link-local peers advertising ota.cache), shuffled.
#   Tier 3: Hybrid Cloud WAN HTTPS (https://ce-net.com/ota/latest-manifest.json,
#           https://releases.ce-net.com/ota/latest-manifest.json) with TLS 1.2+ & --proto-redir =https.
# Compares manifests strictly by SemVer/CalVer + published_at_unix (never raw '!=' so stale WAN never overwrites newer LAN).
# Calls `ce-ota bootstrap-cap` unconditionally (idempotent + auto-heals corrupt keys/caps) before fail-closed `ce-ota apply`.
set -euo pipefail

TARGET_ROOT="${CE_OTA_TARGET_ROOT:-/}"
R="${TARGET_ROOT%/}"
[ -z "$R" ] && R=""

OTA_BIN="${CE_OTA_BIN:-/usr/local/bin/ce-ota}"
CHANNELS_CONF="${CE_OTA_CHANNELS_CONF:-${R}/etc/ce-os/ota/channels.conf}"
SEED_CONF="${CE_OTA_SEED_CONF:-${R}/etc/ce-os/ota/seed-laptops.conf}"
SIGNER_PUB_FILE="${CE_OTA_SIGNER_PUB:-${R}/etc/ce-os/ota/release-signer.pub}"
ID_DIR="${CE_OTA_ID_DIR:-${R}/etc/ce-os/identity}"
REGISTRY_DIR="${CE_CELL_REGISTRY_DIR:-${R}/run/ce-os/cell-registry}"
STATE_DIR="${R}/var/lib/ce-os/ota"
CACHE_DIR="${R}/var/cache/ce-os/release-cache"
NEXT_MANIFEST="${STATE_DIR}/next-manifest.json"
CACHE_MANIFEST="${CACHE_DIR}/latest-manifest.json"
SLOT_STATE="${STATE_DIR}/slot-state.json"

ALLOW_HTTP_WAN="${CE_OTA_ALLOW_HTTP_WAN:-0}"
CONNECT_TIMEOUT="${CE_OTA_CONNECT_TIMEOUT:-6}"
MAX_TIME="${CE_OTA_MAX_TIME:-20}"
SEED_COUNT="${CE_OTA_SEED_COUNT:-10}"
# Optional operator override port (blank by default — emergent ce://ota/cache discovery preferred!)
LAN_PORT="${CE_OTA_LAN_PORT:-}"

log() {
  printf '[ce-ota-sync | neon] %s\n' "$*"
  command -v logger >/dev/null 2>&1 && logger -t ce-ota-sync "$*" 2>/dev/null || true
}

mkdir -p "$STATE_DIR" "$CACHE_DIR" "${R}/etc/ce-os/ota" "$ID_DIR"

# 1. Load channel configuration (/etc/ce-os/ota/channels.conf)
MANIFEST_URLS="${CE_OTA_MANIFEST_URLS:-${CE_OTA_WAN_MANIFEST_URLS:-}}"
SEED_PEERS_CONF="${CE_OTA_SEED_PEERS:-}"
LAN_PEERS_CONF="${CE_OTA_LAN_PEERS:-}"
if [ -r "$CHANNELS_CONF" ]; then
  while IFS= read -r raw || [ -n "$raw" ]; do
    line="${raw%$'\r'}"
    case "$line" in
      ""|\#*) continue ;;
      MANIFEST_URLS=*)
        val="${line#MANIFEST_URLS=}"; val="${val#\"}"; val="${val%\"}"
        [ -z "$MANIFEST_URLS" ] && MANIFEST_URLS="$val"
        ;;
      CE_OTA_WAN_MANIFEST_URLS=*)
        val="${line#CE_OTA_WAN_MANIFEST_URLS=}"; val="${val#\"}"; val="${val%\"}"
        [ -z "$MANIFEST_URLS" ] && MANIFEST_URLS="$val"
        ;;
      SEED_PEERS=*)
        val="${line#SEED_PEERS=}"; val="${val#\"}"; val="${val%\"}"
        [ -z "$SEED_PEERS_CONF" ] && SEED_PEERS_CONF="$val"
        ;;
      LAN_PEERS=*)
        val="${line#LAN_PEERS=}"; val="${val#\"}"; val="${val%\"}"
        [ -z "$LAN_PEERS_CONF" ] && LAN_PEERS_CONF="$val"
        ;;
      CE_OTA_SEED_COUNT=*)
        val="${line#CE_OTA_SEED_COUNT=}"; val="${val#\"}"; val="${val%\"}"
        [ -n "$val" ] && SEED_COUNT="$val"
        ;;
      CE_OTA_LAN_PORT=*)
        val="${line#CE_OTA_LAN_PORT=}"; val="${val#\"}"; val="${val%\"}"
        [ -n "$val" ] && LAN_PORT="$val"
        ;;
    esac
  done < "$CHANNELS_CONF"
fi

if [ -z "$MANIFEST_URLS" ]; then
  MANIFEST_URLS="https://github.com/Leif-Rydenfalk/ce-os-linux/releases/download/ota-latest/latest-manifest.json https://ce-net.com/ota/latest-manifest.json"
fi

# 2. Build 2 LAN tiers: up to 10 Designated Seed Laptops + Opportunistic LAN Cache Peers
declare -a SEED_PEERS=()
declare -a OPP_PEERS=()
IS_DESIGNATED_SEED=0

normalize_hp() {
  local hp="$1"
  # Strictly reject whitespace, JSON braces, quotes, or control characters (prevents JSON/arg injection!)
  case "$hp" in
    ""|*"{"*|*"}"*|*"\""*|*" "*|*$'\t'*|*$'\n'*) return 0 ;;
  esac
  hp="${hp#http://}"
  hp="${hp#https://}"
  hp="${hp%%/*}"
  if [[ "$hp" =~ ^[A-Za-z0-9._-]+:[0-9]{1,5}$ ]]; then
    local port="${hp##*:}"
    if [ "$port" -ge 1 ] 2>/dev/null && [ "$port" -le 65535 ] 2>/dev/null; then
      printf '%s' "$hp"
    fi
  elif [[ "$hp" =~ ^[A-Za-z0-9._-]+$ ]] && [ -n "$LAN_PORT" ] && [[ "$LAN_PORT" =~ ^[0-9]{1,5}$ ]]; then
    if [ "$LAN_PORT" -ge 1 ] 2>/dev/null && [ "$LAN_PORT" -le 65535 ] 2>/dev/null; then
      printf '%s:%s' "$hp" "$LAN_PORT"
    fi
  fi
}

add_unique_seed() {
  local hp
  hp="$(normalize_hp "$1")"
  [ -n "$hp" ] || return 0
  local existing
  for existing in "${SEED_PEERS[@]:-}"; do
    [ "$existing" = "$hp" ] && return 0
  done
  if [ "${#SEED_PEERS[@]}" -lt "$SEED_COUNT" ]; then
    SEED_PEERS+=("$hp")
  else
    add_unique_opp "$hp"
  fi
}

add_unique_opp() {
  local hp
  hp="$(normalize_hp "$1")"
  [ -n "$hp" ] || return 0
  local existing
  for existing in "${SEED_PEERS[@]:-}" "${OPP_PEERS[@]:-}"; do
    [ "$existing" = "$hp" ] && return 0
  done
  OPP_PEERS+=("$hp")
}

# 2a. Explicit designated seed laptops (channels.conf + /etc/ce-os/ota/seed-laptops.conf)
for p in $SEED_PEERS_CONF; do
  add_unique_seed "$p"
done

if [ -r "$SEED_CONF" ]; then
  while IFS= read -r p || [ -n "$p" ]; do
    p="${p%$'\r'}"
    p="${p%%#*}"
    p="$(printf '%s' "$p" | xargs 2>/dev/null || printf '%s' "$p")"
    [ -n "$p" ] && add_unique_seed "$p"
  done < "$SEED_CONF"
fi

# 2b. Static opportunistic LAN peers + emergent cell.registry ce://ota/cache discovery
for p in $LAN_PEERS_CONF; do
  add_unique_opp "$p"
done

if [ -r "${R}/etc/ce-os/ota/lan-peers" ]; then
  while IFS= read -r p || [ -n "$p" ]; do
    p="${p%$'\r'}"
    case "$p" in ""|\#*) continue ;; esac
    add_unique_opp "$p"
  done < "${R}/etc/ce-os/ota/lan-peers"
fi

# Emergent LAN UDP multicast + local cell.registry discovery for ce://ota/cache peers
if [ -x "$OTA_BIN" ]; then
  while IFS= read -r disc_hp; do
    [ -n "$disc_hp" ] && add_unique_seed "$disc_hp"
  done < <("$OTA_BIN" discover-peers --timeout-ms 1200 --registry-dir "$REGISTRY_DIR" 2>/dev/null || true)
fi

# 2c. Dynamic LAN fleet discovery via ce-scale status:
#     - Always includes `me` in the deterministic rendezvous ring so self_is_seed works even if >10 peers & me absent from peers[].
#     - Filters remote peer HTTP probing strictly to LAN-local RFC1918/link-local peers or peers explicitly advertising an ota_cache endpoint/port (NEVER sprays remote WAN Tailscale IPs over plaintext HTTP!).
if [ -z "$R" ] && command -v ce-scale >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1; then
  while IFS=' ' read -r role val; do
    case "$role" in
      SELF_IS_SEED) [ "$val" = "1" ] && IS_DESIGNATED_SEED=1 ;;
      SEED)         [ -n "$val" ] && add_unique_seed "$val" ;;
      OPP)          [ -n "$val" ] && add_unique_opp "$val" ;;
    esac
  done < <(timeout 4 ce-scale status 2>/dev/null | python3 - "$SEED_COUNT" "$LAN_PORT" <<'PYEOF' 2>/dev/null || true
import hashlib, ipaddress, json, sys

seed_n = int(sys.argv[1]) if len(sys.argv) > 1 else 10
fallback_port = sys.argv[2].strip() if len(sys.argv) > 2 else ""

def is_lan_local(ip_str):
    try:
        addr = ipaddress.ip_address(ip_str)
        # RFC1918 private LAN or link-local only (excludes CGNAT 100.64.0.0/10 Tailscale WAN & public WAN IPs)
        if addr.version == 4:
            if addr in ipaddress.ip_network("100.64.0.0/10"):
                return False
        return addr.is_private or addr.is_link_local
    except Exception:
        return False

try:
    d = json.load(sys.stdin)
except Exception:
    sys.exit(0)

me = (d.get("node_name") or "").strip()
seen = set()
online = []

for p in d.get("peers", []):
    if not p.get("online"):
        continue
    name = (p.get("name") or "").strip()
    if not name or name in seen:
        continue
    seen.add(name)
    # Prefer explicit emergent ota_cache_endpoint / ota_cache_port advertisement
    ep = (p.get("ota_cache_endpoint") or "").strip()
    port = str(p.get("ota_cache_port") or "").strip()
    ip = (p.get("lan_ip") or p.get("real_ip") or "").strip()
    target = ""
    if ep:
        target = ep
    elif ip and is_lan_local(ip):
        if port:
            target = f"{ip}:{port}"
        elif fallback_port:
            target = f"{ip}:{fallback_port}"
    score = hashlib.sha256(f"ce-ota-seed-ring:{name}".encode()).hexdigest()
    online.append((score, name, target))

# Always include self in the rendezvous candidate set so self_is_seed is accurate even when me is omitted from peers[]
if me and me not in seen:
    score = hashlib.sha256(f"ce-ota-seed-ring:{me}".encode()).hexdigest()
    online.append((score, me, ""))

online.sort(key=lambda x: x[0])
seeds = online[:seed_n]
opps = online[seed_n:]
self_is_seed = (not me) or any(name == me for _, name, _ in seeds) or len(online) <= seed_n
print(f"SELF_IS_SEED {1 if self_is_seed else 0}")
for _, name, target in seeds:
    if name != me and target:
        print(f"SEED {target}")
for _, name, target in opps:
    if name != me and target:
        print(f"OPP {target}")
PYEOF
  )
fi

shuffle_lines() {
  if command -v shuf >/dev/null 2>&1; then
    shuf
  else
    awk 'BEGIN{srand()} {printf "%09d %s\n", int(rand()*100000000), $0}' | sort | cut -d' ' -f2-
  fi
}

declare -a ORDERED_PEERS=()
if [ "${#SEED_PEERS[@]}" -gt 0 ]; then
  while IFS= read -r p; do [ -n "$p" ] && ORDERED_PEERS+=("$p"); done < <(printf '%s\n' "${SEED_PEERS[@]}" | shuffle_lines)
fi
if [ "${#OPP_PEERS[@]}" -gt 0 ]; then
  while IFS= read -r p; do [ -n "$p" ] && ORDERED_PEERS+=("$p"); done < <(printf '%s\n' "${OPP_PEERS[@]}" | shuffle_lines)
fi

# 3. Validate JSON manifest structure (must be ce-ota-release/v1 <= 64 KiB)
validate_manifest_file() {
  local f="$1"
  [ -s "$f" ] || return 1
  local sz
  sz="$(wc -c < "$f" | tr -d ' ')"
  [ "$sz" -le 65536 ] || return 1
  grep -q '"schema_version"[[:space:]]*:[[:space:]]*"ce-ota-release/v1"' "$f" || return 1
  grep -q '"signature_hex"[[:space:]]*:[[:space:]]*"[0-9a-fA-F]\{128\}"' "$f" || return 1
  grep -q '"sha256"[[:space:]]*:[[:space:]]*"[0-9a-fA-F]\{64\}"' "$f" || return 1
  return 0
}

extract_json_field() {
  local f="$1" key="$2"
  sed -n "s/.*\"${key}\"[[:space:]]*:[[:space:]]*\"\([^\"]*\)\".*/\1/p" "$f" | head -n 1
}

# Compare two manifest versions (SemVer/CalVer + published_at_unix tie-breaker):
# prints "1" if file A is strictly newer than file B, "0" if equal, "-1" if A is older than B.
compare_manifests() {
  local a="$1" b="$2"
  if command -v python3 >/dev/null 2>&1; then
    python3 - "$a" "$b" <<'PYEOF'
import json, re, sys

def ver_key(v):
    # Parse numeric/CalVer/SemVer tokens cleanly (e.g. "2026.12.17-r12" -> [(0,2026),(0,12),(0,17),(0,12)])
    toks = re.findall(r'\d+|[a-zA-Z]+', str(v or ''))
    out = []
    for t in toks:
        if t.isdigit():
            out.append((1, int(t), ""))
        else:
            out.append((0, 0, t.lower()))
    return out

def load_m(p):
    with open(p, "r", encoding="utf-8") as fh:
        d = json.load(fh)
    return (ver_key(d.get("version", "")), int(d.get("published_at_unix", 0) or 0))

ka = load_m(sys.argv[1])
kb = load_m(sys.argv[2])
if ka > kb:
    print(1)
elif ka < kb:
    print(-1)
else:
    print(0)
PYEOF
  else
    local va vb
    va="$(extract_json_field "$a" "version")"
    vb="$(extract_json_field "$b" "version")"
    if [ "$va" = "$vb" ]; then
      echo 0
    elif [ "$(printf '%s\n%s\n' "$va" "$vb" | sort -V | tail -n 1)" = "$va" ]; then
      echo 1
    else
      echo -1
    fi
  fi
}

compare_ver_str() {
  local va="$1" vb="$2"
  if [ "$va" = "$vb" ]; then
    echo 0
    return 0
  fi
  if command -v python3 >/dev/null 2>&1; then
    python3 - "$va" "$vb" <<'PYEOF'
import re, sys
def ver_key(v):
    toks = re.findall(r'\d+|[a-zA-Z]+', str(v or ''))
    return [(1, int(t), "") if t.isdigit() else (0, 0, t.lower()) for t in toks]
ka, kb = ver_key(sys.argv[1]), ver_key(sys.argv[2])
print(1 if ka > kb else (-1 if ka < kb else 0))
PYEOF
  else
    if [ "$(printf '%s\n%s\n' "$va" "$vb" | sort -V | tail -n 1)" = "$va" ]; then
      echo 1
    else
      echo -1
    fi
  fi
}

CUR_VER=""
if [ -r "$SLOT_STATE" ]; then
  CUR_VER="$(extract_json_field "$SLOT_STATE" "active_version")"
fi

# 4. Pull latest signed manifest:
#    - Tier 1 (10 Designated Seed Laptops, shuffled)
#    - Tier 2 (Opportunistic LAN Cache Peers, shuffled)
#    - Tier 3 (Hybrid Cloud WAN HTTPS: ce-net.com/ota) — strictly SemVer-compared against LAN!
TMP_LAN="${STATE_DIR}/.fetched-lan.tmp.$$"
TMP_WAN="${STATE_DIR}/.fetched-wan.tmp.$$"
trap 'rm -f "$TMP_LAN" "$TMP_WAN"' EXIT

FETCHED_FROM=""
FETCHED_FILE=""

if command -v curl >/dev/null 2>&1; then
  for peer in "${ORDERED_PEERS[@]:-}"; do
    [ -n "$peer" ] || continue
    if curl -fsSL --proto =http --connect-timeout 3 --max-time 8 --max-filesize 65536 \
         "http://${peer}/release-cache/latest-manifest.json" -o "$TMP_LAN" 2>/dev/null; then
      if validate_manifest_file "$TMP_LAN"; then
        FETCHED_FROM="lan:${peer}"
        FETCHED_FILE="$TMP_LAN"
        break
      fi
    fi
    rm -f "$TMP_LAN"
  done

  LAN_VER=""
  [ -n "$FETCHED_FILE" ] && LAN_VER="$(extract_json_field "$FETCHED_FILE" "version")"

  NEED_WAN=0
  if [ -z "$FETCHED_FILE" ]; then
    NEED_WAN=1
  elif [ -n "$CUR_VER" ] && [ "$LAN_VER" = "$CUR_VER" ]; then
    NEED_WAN=1
  elif [ "$IS_DESIGNATED_SEED" -eq 1 ]; then
    NEED_WAN=1
  fi

  if [ "$NEED_WAN" -eq 1 ]; then
    for url in $MANIFEST_URLS; do
      proto_flag="--proto =https --proto-redir =https --tlsv1.2"
      if [ "$ALLOW_HTTP_WAN" = "1" ]; then
        proto_flag="--proto =http,https --proto-redir =http,https"
      fi
      # shellcheck disable=SC2086
      if curl -fsSL ${proto_flag} --connect-timeout "$CONNECT_TIMEOUT" --max-time "$MAX_TIME" --max-filesize 65536 \
           "$url" -o "$TMP_WAN" 2>/dev/null; then
        if validate_manifest_file "$TMP_WAN"; then
          if [ -z "$FETCHED_FILE" ]; then
            FETCHED_FROM="wan:${url}"
            FETCHED_FILE="$TMP_WAN"
          else
            # Strict SemVer + published_at_unix check: NEVER let stale WAN overwrite a newer LAN manifest!
            cmp="$(compare_manifests "$TMP_WAN" "$FETCHED_FILE")"
            if [ "$cmp" = "1" ]; then
              FETCHED_FROM="wan:${url}"
              FETCHED_FILE="$TMP_WAN"
            else
              log "Keeping newer/equal LAN manifest (${LAN_VER}) over WAN (${url})"
            fi
          fi
          break
        fi
      fi
      rm -f "$TMP_WAN"
    done
  fi
fi

if [ -n "$FETCHED_FILE" ] && [ -s "$FETCHED_FILE" ]; then
  mv -f "$FETCHED_FILE" "$NEXT_MANIFEST"
  chmod 0644 "$NEXT_MANIFEST"
  log "Fetched signed manifest from ${FETCHED_FROM} -> ${NEXT_MANIFEST} (seeds=${#SEED_PEERS[@]}, opp_lan=${#OPP_PEERS[@]}, self_seed=${IS_DESIGNATED_SEED})"
elif [ -f "$NEXT_MANIFEST" ] && validate_manifest_file "$NEXT_MANIFEST"; then
  FETCHED_FROM="local:${NEXT_MANIFEST}"
  log "No newer remote manifest reachable; using locally staged ${NEXT_MANIFEST}"
else
  log "No remote or staged OTA manifest available (offline or up-to-date)."
  exit 0
fi

# 5. Anti-rollback / no-op guard (skip if candidate <= active_version; keep local LAN cache manifest fresh)
NEW_VER="$(extract_json_field "$NEXT_MANIFEST" "version")"
if [ -n "$NEW_VER" ] && [ -n "$CUR_VER" ]; then
  ver_cmp="$(compare_ver_str "$NEW_VER" "$CUR_VER")"
  if [ "$ver_cmp" != "1" ]; then
    cp -f "$NEXT_MANIFEST" "$CACHE_MANIFEST" 2>/dev/null || true
    log "Already running equal or newer OTA version (active=${CUR_VER}, candidate=${NEW_VER}); skipping apply."
    exit 0
  fi
fi

# 6. Verify release-signer.pub is pinned & ALWAYS run idempotent bootstrap-cap (heals corrupt/expired/mismatched caps)
if [ ! -s "$SIGNER_PUB_FILE" ]; then
  log "SKIP: pinned release signer public key missing at ${SIGNER_PUB_FILE} (fail-closed)"
  exit 0
fi

if [ ! -x "$OTA_BIN" ]; then
  log "ERROR: ce-ota binary not found at ${OTA_BIN}"
  exit 1
fi

"$OTA_BIN" bootstrap-cap --identity-dir "$ID_DIR" >/dev/null

CAP_FILE="${ID_DIR}/root-install.cap.json"
CAP_ROOT_PK="$(tr -d ' \r\n' < "${ID_DIR}/sovereign.pub")"
SIGNER_PK="$(tr -d ' \r\n' < "$SIGNER_PUB_FILE")"
NODE_ID="$(tr -d ' \r\n' < "${ID_DIR}/node-id")"

declare -a APPLY_ARGS=(
  apply
  --manifest "$NEXT_MANIFEST"
  --cap "$CAP_FILE"
  --cap-root-pk "$CAP_ROOT_PK"
  --signer-pk "$SIGNER_PK"
  --node-id "$NODE_ID"
  --target-root "${TARGET_ROOT}"
)
for peer in "${ORDERED_PEERS[@]:-}"; do
  [ -n "$peer" ] && APPLY_ARGS+=(--lan-peer "$peer")
done

log "Applying signed OTA version ${NEW_VER:-unknown} via ce-ota (seeds=${#SEED_PEERS[@]}, opp_lan=${#OPP_PEERS[@]}) ..."
"$OTA_BIN" "${APPLY_ARGS[@]}"

# 7. Mirror verified manifest to local LAN release-cache (ce://ota/cache) so nearby laptops fetch over LAN!
cp -f "$NEXT_MANIFEST" "${CACHE_MANIFEST}.tmp.$$"
mv -f "${CACHE_MANIFEST}.tmp.$$" "$CACHE_MANIFEST"
chmod 0644 "$CACHE_MANIFEST"
log "Verified OTA ${NEW_VER:-unknown} applied & mirrored to LAN release-cache (${CACHE_MANIFEST})."

# 8. Re-run desktop autologin guard & Dark Observatory theme sync after OTA
if [ -z "$R" ]; then
  [ -x /usr/local/bin/ce-desktop-always ] && /usr/local/bin/ce-desktop-always --quiet || true
  [ -x /usr/local/bin/ce-apply-observatory-desktop ] && /usr/local/bin/ce-apply-observatory-desktop --all-users --force --quiet || true
fi
exit 0
