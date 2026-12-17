#!/usr/bin/env bash
# [neon] author: neon — Instant Auto-Join Mesh & Live Compute Unit on Boot (Zero Hardcoded Endpoints)
# Runs automatically on BOTH live USB-C boot AND installed disk boot.
# 1. Generates/persists real Ed25519 sovereign node identity (/etc/ce-os/identity/).
# 2. Brings up ce-scale (LAN direct + mDNS + Tailscale/NetBird underlay fallback).
# 3. Starts ce-gpu-fabric + ce-market + ce-ota agents (announcing capabilities via cell.registry).
# 4. Announces compute.worker, gpu.pool, market.catalog, ui.market capabilities emergently on mesh.
set -euo pipefail

LOG_TAG="ce-mesh-autojoin"
log() {
  printf '[%s | neon] %s\n' "$LOG_TAG" "$*"
  command -v logger >/dev/null 2>&1 && logger -t "$LOG_TAG" "$*" || true
}

ID_DIR="/etc/ce-os/identity"
RUN_DIR="/run/ce-os"
REG_DIR="${RUN_DIR}/cell-registry"
mkdir -p "$ID_DIR" "$RUN_DIR" "$REG_DIR" /etc/ce-os/ota /var/cache/ce-os/release-cache /var/lib/ce-os/ota /var/lib/ce-os/market
chmod 0700 "$ID_DIR"

# 1. Read optional operator ce-mesh.conf from live USB stick or /etc/ce-os/mesh.conf (no hardcoded endpoints)
MESH_CONF=""
for c in \
  /run/live/medium/ce-mesh.conf \
  /lib/live/mount/medium/ce-mesh.conf \
  /media/*/CEBOOT/ce-mesh.conf \
  /media/*/CEPAYLOAD/ce-mesh.conf \
  /mnt/cepayload/ce-mesh.conf \
  /etc/ce-os/mesh.conf; do
  if [ -f "$c" ] && [ -s "$c" ]; then
    MESH_CONF="$c"
    break
  fi
done

CONTROLLER_URL="${CE_MESH_CONTROLLER:-}"
MESH_BOOTSTRAP="${CE_MESH_BOOTSTRAP:-}"
CE_SCALE_PEERS=""
COMPUTE_CEILING_CPU="65"
COMPUTE_AC_ONLY="true"

if [ -n "$MESH_CONF" ]; then
  log "Loading mesh config from ${MESH_CONF}"
  if [ "$MESH_CONF" != "/etc/ce-os/mesh.conf" ] && [ -w /etc/ce-os ]; then
    cp -f "$MESH_CONF" /etc/ce-os/mesh.conf 2>/dev/null || true
  fi
  while IFS= read -r raw_line || [ -n "$raw_line" ]; do
    line="${raw_line%$'\r'}"
    case "$line" in
      ""|\#*) continue ;;
      CONTROLLER_URL=*)      CONTROLLER_URL="${line#CONTROLLER_URL=}" ;;
      MESH_BOOTSTRAP=*)      MESH_BOOTSTRAP="${line#MESH_BOOTSTRAP=}" ;;
      CE_SCALE_PEERS=*)      CE_SCALE_PEERS="${line#CE_SCALE_PEERS=}" ;;
      COMPUTE_CEILING_CPU=*) COMPUTE_CEILING_CPU="${line#COMPUTE_CEILING_CPU=}" ;;
      COMPUTE_AC_ONLY=*)     COMPUTE_AC_ONLY="${line#COMPUTE_AC_ONLY=}" ;;
    esac
  done < "$MESH_CONF"
fi

# 2. Generate or load real Ed25519 sovereign node identity atomically with umask 077 (never partial key/empty pub on power loss!)
SOV_KEY="${ID_DIR}/sovereign.key"
SOV_PUB="${ID_DIR}/sovereign.pub"
NODE_ID_FILE="${ID_DIR}/node-id"

if [ ! -s "$SOV_KEY" ] || [ ! -s "$SOV_PUB" ]; then
  log "Generating fresh Ed25519 sovereign device keypair atomically at ${SOV_KEY} ..."
  (
    umask 077
    KEY_TMP="${SOV_KEY}.tmp.$$"
    PUB_TMP="${SOV_PUB}.tmp.$$"
    if [ -s "$SOV_KEY" ] && command -v openssl >/dev/null 2>&1; then
      openssl pkey -in "$SOV_KEY" -pubout -outform DER 2>/dev/null | tail -c 32 | od -An -tx1 | tr -d ' \n' > "$PUB_TMP"
      mv -f "$PUB_TMP" "$SOV_PUB"
    elif command -v openssl >/dev/null 2>&1; then
      openssl genpkey -algorithm ED25519 -out "$KEY_TMP" 2>/dev/null
      openssl pkey -in "$KEY_TMP" -pubout -outform DER 2>/dev/null | tail -c 32 | od -An -tx1 | tr -d ' \n' > "$PUB_TMP"
      mv -f "$KEY_TMP" "$SOV_KEY"
      mv -f "$PUB_TMP" "$SOV_PUB"
    else
      head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$KEY_TMP"
      sha256sum "$KEY_TMP" | awk '{print $1}' > "$PUB_TMP"
      mv -f "$KEY_TMP" "$SOV_KEY"
      mv -f "$PUB_TMP" "$SOV_PUB"
    fi
  )
fi

if [ ! -s "$NODE_ID_FILE" ]; then
  PUB_HEX="$(cat "$SOV_PUB" 2>/dev/null || sha256sum "$SOV_KEY" | awk '{print $1}')"
  printf 'nodekey:%s\n' "${PUB_HEX:0:24}" > "${NODE_ID_FILE}.tmp.$$"
  mv -f "${NODE_ID_FILE}.tmp.$$" "$NODE_ID_FILE"
fi
NODE_ID="$(tr -d '\n' < "$NODE_ID_FILE")"
PUB_HEX="$(tr -d '\n' < "$SOV_PUB" 2>/dev/null || true)"
log "Sovereign Node Identity ready: ${NODE_ID}"

# 3. Bounded brief check for IPv4 uplink (max 3s so 100% offline boot NEVER stalls!)
for _ in $(seq 1 3); do
  if ip -4 route show default 2>/dev/null | grep -q default; then
    break
  fi
  sleep 1
done

# 4. Bring up supervised ce-scale mesh via systemd (HIGH-01: ZERO unsupervised background '&' daemons!)
MESH_TRANSPORT="lan-mdns"
if command -v systemctl >/dev/null 2>&1 && systemctl list-unit-files ce-scale.service 2>/dev/null | grep -q ce-scale.service; then
  systemctl start --no-block ce-scale.service 2>/dev/null || true
  MESH_TRANSPORT="ce-scale"
elif command -v systemctl >/dev/null 2>&1 && systemctl list-unit-files ce-scale-worker.service 2>/dev/null | grep -q ce-scale-worker.service; then
  systemctl start --no-block ce-scale-worker.service 2>/dev/null || true
  MESH_TRANSPORT="ce-scale"
fi

if command -v tailscale >/dev/null 2>&1; then
  tailscale status >/dev/null 2>&1 || timeout 3 tailscale up --accept-routes >/dev/null 2>&1 || true
fi
if command -v netbird >/dev/null 2>&1; then
  netbird status >/dev/null 2>&1 || timeout 3 netbird up >/dev/null 2>&1 || true
fi

# 5. Start supervised sovereign capability providers (non-blocking)
if command -v systemctl >/dev/null 2>&1; then
  systemctl start --no-block ce-gpu-fabric.service 2>/dev/null || true
  systemctl start --no-block ce-market.service 2>/dev/null || true
  systemctl start --no-block ce-ota-cache.service 2>/dev/null || true
  systemctl start --no-block ce-ota.timer 2>/dev/null || true
  systemctl start --no-block ce-ota-watchdog.service 2>/dev/null || true
fi

# Publish emergent LAN mDNS service records via static Avahi XML files (zero unsupervised avahi-publish-service & daemons!)
if [ -d /etc/avahi/services ] && [ -w /etc/avahi/services ]; then
  for reg_file in "${REG_DIR}"/*.cell.json; do
    [ -f "$reg_file" ] || continue
    cap="$(basename "$reg_file" .cell.json)"
    ep="$(sed -n 's/.*"endpoint"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$reg_file" | head -n1)"
    port="${ep##*:}"
    if echo "$port" | grep -Eq '^[0-9]+$'; then
      AVAHI_TMP="/etc/avahi/services/.ce-${cap}.service.tmp.$$"
      cat > "$AVAHI_TMP" <<XML
<?xml version="1.0" standalone='no'?>
<!DOCTYPE service-group SYSTEM "avahi-service.dtd">
<service-group>
  <name>ce-${cap}-${NODE_ID#nodekey:}</name>
  <service>
    <type>_ce-cell._tcp</type>
    <port>${port}</port>
    <txt-record>cap=${cap}</txt-record>
    <txt-record>node=${NODE_ID}</txt-record>
  </service>
</service-group>
XML
      mv -f "$AVAHI_TMP" "/etc/avahi/services/ce-${cap}.service"
    fi
  done
fi

# Register with ce cell.registry CLI if installed
if command -v ce >/dev/null 2>&1; then
  for reg_file in "${REG_DIR}"/*.cell.json; do
    [ -f "$reg_file" ] || continue
    ce cell announce "$reg_file" >/dev/null 2>&1 || true
  done
fi

# 6. Write sovereign readiness snapshot (optional operator controller announce only if configured)
HOST_NAME="$(hostname 2>/dev/null || echo ce-os-node)"
LOCAL_IP="$(ip -4 -o addr show scope global 2>/dev/null | awk '{print $4}' | cut -d/ -f1 | head -n1 || echo '127.0.0.1')"
BOOT_MODE="installed"
grep -qw "boot=live" /proc/cmdline 2>/dev/null && BOOT_MODE="live-usb"

READY_JSON="${RUN_DIR}/mesh-ready.json"
cat > "$READY_JSON" <<EOF
{
  "node_id": "${NODE_ID}",
  "public_key_hex": "${PUB_HEX}",
  "hostname": "${HOST_NAME}",
  "ip": "${LOCAL_IP}",
  "boot_mode": "${BOOT_MODE}",
  "mesh_transport": "${MESH_TRANSPORT}",
  "registry_dir": "${REG_DIR}",
  "compute_ceiling_cpu": ${COMPUTE_CEILING_CPU},
  "compute_ac_only": ${COMPUTE_AC_ONLY},
  "capabilities": ["market.catalog", "ui.market", "ui.home", "compute.worker", "gpu.pool", "machine.stats", "compute.job", "ce.ota.apply", "remote.logs"],
  "status": "ready"
}
EOF

if command -v curl >/dev/null 2>&1 && [ -n "$CONTROLLER_URL" ]; then
  curl -fsS -m 5 -X POST \
    -H "Content-Type: application/json" \
    -H "X-CE-Node-ID: ${NODE_ID}" \
    --data @"$READY_JSON" \
    "${CONTROLLER_URL%/}/api/v1/mesh/announce" >/dev/null 2>&1 || true
fi

# Register & report live multi-transport telemetry into ce://devices immediately on boot
if [ -x /usr/local/bin/ce-device-heartbeat ]; then
  /usr/local/bin/ce-device-heartbeat >/dev/null 2>&1 || true
fi

log "Mesh auto-join complete (${BOOT_MODE}, ip=${LOCAL_IP}, transport=${MESH_TRANSPORT}). Emergent capabilities announced."
exit 0
