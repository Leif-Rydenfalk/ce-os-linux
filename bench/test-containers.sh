#!/usr/bin/env bash
# test-containers.sh — Spins up a 3-node containerized ce-os mesh and verifies all Cell, Marketplace, Civic, Factory & AI APIs
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
NET="ce-os-test-net"
CONTAINERS=(ceos-nairobi-hub ceos-school-node ceos-factory-bench)

cleanup() {
  for c in "${CONTAINERS[@]}"; do docker rm -f "$c" >/dev/null 2>&1 || true; done
  docker network rm "$NET" >/dev/null 2>&1 || true
}
trap cleanup EXIT
cleanup

T0=$(date +%s.%N)
echo "[containers] Building ce-os Docker image ..."
docker build -q -t ce-os-linux:test "$ROOT_DIR" >/dev/null
docker network create "$NET" >/dev/null

echo "[containers] Booting 3-node containerized ce-os mesh ..."
docker run -d -e CE_OS_ADMIN_TOKEN=bench-token --name ceos-nairobi-hub --hostname nairobi-hub --network "$NET" -p 18101:8080 ce-os-linux:test >/dev/null
docker run -d -e CE_OS_ADMIN_TOKEN=bench-token --name ceos-school-node --hostname school-node-01 --network "$NET" -p 18102:8080 ce-os-linux:test >/dev/null
docker run -d -e CE_OS_ADMIN_TOKEN=bench-token --name ceos-factory-bench --hostname factory-bench-01 --network "$NET" -p 18103:8080 ce-os-linux:test >/dev/null

for p in 18101 18102 18103; do
  for _ in $(seq 1 20); do
    curl -sf "http://127.0.0.1:$p/api/health" >/dev/null && break
    sleep 0.25
  done
done
T1=$(date +%s.%N)
BOOT_S=$(python3 -c "print(f'{$T1 - $T0:.2f}')")

# Verify Cell-Based UI + Spawn Cell + Link + M-Pesa Escrow + Civic Verify + Factory Pair + Local AI across the 3 nodes!
python3 - <<'PY'
import json, urllib.request

def req(port, path, data=None):
    url = f"http://127.0.0.1:{port}{path}"
    if data is not None:
        r = urllib.request.Request(url, data=json.dumps(data).encode(), headers={"Content-Type": "application/json", "Authorization": "Bearer bench-token"})
    else:
        r = url
    with urllib.request.urlopen(r, timeout=5) as resp:
        assert resp.status == 200
        return json.loads(resp.read().decode())

for p in (18101, 18102, 18103):
    h = req(p, "/api/health")
    assert h["ok"] and h["os"] == "ce-os-cell-1.1"
    c = req(p, "/api/cells")
    assert len(c["cells"]) >= 7 and len(c["links"]) >= 6

# Spawn custom Cell on Nairobi Hub linked to Marketplace!
sp = req(18101, "/api/cells", {"title": "Kilimani Solar Co-op", "kind": "shop", "subtitle": "Direct solar panels via M-Pesa", "link_to": "cell_market"})
assert sp["ok"] and "kilimani" in sp["uri"]

# Test M-Pesa Escrow Order on School Node!
ord_res = req(18102, "/api/market/order", {"listing_id": "lst_laptop_t480", "buyer": "Strathmore CS Lab"})
assert ord_res["ok"] and ord_res["seller_payout_kes"] == 29205 and ord_res["network_fee_kes"] == 295

# Test Anti-Corruption Civic Ledger Chain Verification!
civ = req(18102, "/api/civic/verify", {"project_id": "civ_road_02", "note": "Verified on-site"})
assert civ["ok"] and civ["verifications"] >= 1

# Test Factory Parts-Graph Auto-Match & Pair on Factory Bench!
fac = req(18103, "/api/factory/state")
assert len(fac["auto_matches"]) >= 1
m0 = fac["auto_matches"][0]
pr = req(18103, "/api/factory/pair", {"unit_id": m0["unit_id"], "part_id": m0["part_id"]})
assert pr["ok"] and pr["status"] == "paired_for_reassembly"

# Test Offline AI Agent!
ai = req(18101, "/api/ai/chat", {"prompt": "hardware spec", "mode": "general"})
assert ai["ok"] and "Hardware Passport" in ai["reply"]

print("ALL 3-NODE CONTAINERIZED CE-OS TESTS PASSED (Cells, Links, M-Pesa Escrow 99/1%, Civic Hash Chain, Factory Parts Pair, Local AI)!")
PY
echo "CONTAINERS_PASS boot_s=$BOOT_S nodes=3"
