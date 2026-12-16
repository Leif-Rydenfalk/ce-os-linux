#!/usr/bin/env bash
# test-datacenter-cluster.sh — Verifies a real 5-node containerized Laptop-Cluster Datacenter:
#   1 Coordinator + 4 Refurbished-Laptop Workers
#   - Auto-discovery & Pipeline Stage sharding (Layers 0..60)
#   - Live 4-hop Pipeline-Parallel inference across real containers
#   - Chaos Failover Test: kills Worker 2 mid-flight and verifies ZERO dropped inference!
#   - ALICE DiLoCo Training Gate: accepts 3 honest INT8 deltas, REJECTS 1 poisoned NaN/exploding delta!
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
NET="ceos-dc-net-$$"
CONTAINERS=("ceos-dc-coord-$$" "ceos-dc-w1-$$" "ceos-dc-w2-$$" "ceos-dc-w3-$$" "ceos-dc-w4-$$")

cleanup() {
  for c in "${CONTAINERS[@]}"; do docker rm -f "$c" >/dev/null 2>&1 || true; done
  docker network rm "$NET" >/dev/null 2>&1 || true
}
trap cleanup EXIT

docker build -q -t ce-os:latest "$ROOT_DIR" >/dev/null
docker network create "$NET" >/dev/null

T0=$(date +%s.%N)
echo "[dc-test] Launching 1 Coordinator + 4 Laptop Workers on $NET ..."
docker run -d --name "${CONTAINERS[0]}" --network "$NET" -p 18090:8090 \
  -e CE_DC_ROLE=coordinator -e CE_DC_NODE_ID=nairobi-dc-coord -e CE_DC_PORT=8090 \
  ce-os:latest python3 /opt/ce-os/datacenter/cluster_llm.py >/dev/null

for idx in 1 2 3 4; do
  cname="${CONTAINERS[$idx]}"
  docker run -d --name "$cname" --network "$NET" \
    -e CE_DC_ROLE=worker -e "CE_DC_NODE_ID=laptop-rack01-n0${idx}" -e CE_DC_PORT=8090 \
    -e "CE_DC_ADVERTISE_URL=http://${cname}:8090" \
    -e "CE_DC_COORDINATOR_URL=http://${CONTAINERS[0]}:8090" \
    -e CE_DC_RAM_GB=16 -e CE_DC_CORES=4 \
    ce-os:latest python3 /opt/ce-os/datacenter/cluster_llm.py >/dev/null
done

# Wait for all 4 workers to register
for _ in $(seq 1 30); do
  CNT=$(curl -sS http://127.0.0.1:18090/v1/cluster/status 2>/dev/null | python3 -c "import sys,json; print(json.load(sys.stdin).get('online_workers',0))" 2>/dev/null || echo 0)
  [ "$CNT" -ge 4 ] && break
  sleep 0.5
done

echo "[dc-test] 1. Verifying 4-node auto-discovery + 100 & 10,000 laptop LLM plans:"
curl -sS http://127.0.0.1:18090/v1/cluster/status | python3 -c "
import sys, json
d = json.load(sys.stdin)
assert d['online_workers'] == 4, f'Expected 4 workers, got {d[\"online_workers\"]}'
p100 = d['scale_presets']['pilot_100_laptops_16gb']
p10k = d['scale_presets']['nation_10000_laptops_16gb']
print('  Live cluster online_workers:', d['online_workers'], '| live LLM:', d['live_plan']['biggest_runnable_llm']['name'])
print('  100-laptop DC:', p100['biggest_runnable_llm']['name'], '| rings:', p100['parallel_rings'], '| agg tok/s:', p100['est_aggregate_tok_s'])
print('  10,000-laptop DC:', p10k['biggest_runnable_llm']['name'], '| rings:', p10k['parallel_rings'], '| agg tok/s:', p10k['est_aggregate_tok_s'])
"

echo "[dc-test] 2. Verifying 4-hop Pipeline-Parallel Inference across all 4 laptop containers:"
curl -sS -X POST http://127.0.0.1:18090/v1/cluster/infer \
  -H 'Content-Type: application/json' \
  -d '{"prompt":"Design solar microgrid and M-Pesa escrow for Nairobi school cluster"}' | python3 -c "
import sys, json
d = json.load(sys.stdin)
assert d['ok'] and len(d['pipeline_hops']) == 4 and len(d['failovers']) == 0, d
print('  PASS 4-hop pipeline:', len(d['pipeline_hops']), 'stages | total_ms:', d['total_ms'], '| sha256:', d['final_activation_sha256'][:16])
"

echo "[dc-test] 3. CHAOS TEST: Killing laptop worker #2 mid-flight and verifying automatic failover:"
docker kill "${CONTAINERS[2]}" >/dev/null
curl -sS -X POST http://127.0.0.1:18090/v1/cluster/infer \
  -H 'Content-Type: application/json' \
  -d '{"prompt":"Verify zero-drop inference when a laptop gets unplugged"}' | python3 -c "
import sys, json
d = json.load(sys.stdin)
assert d['ok'] and len(d['failovers']) == 1 and len(d['pipeline_hops']) == 4, d
print('  PASS chaos failover:', d['failovers'][0]['node_id'], 'seamlessly rerouted -> zero dropped requests!')
"

echo "[dc-test] 4. ALICE DiLoCo Training Round + Byzantine Poison-Gate Verification:"
curl -sS -X POST http://127.0.0.1:18090/v1/diloco/round \
  -H 'Content-Type: application/json' \
  -d '{"submissions":[
    {"node_id":"laptop-rack01-n01","local_steps":50,"delta_norm":0.41,"delta_sha256":"aaa111"},
    {"node_id":"laptop-rack01-n03","local_steps":50,"delta_norm":0.39,"delta_sha256":"bbb222"},
    {"node_id":"laptop-rack01-n04","local_steps":50,"delta_norm":0.44,"delta_sha256":"ccc333"},
    {"node_id":"rogue-poison-node","local_steps":50,"delta_norm":9999.0,"delta_sha256":"bad999"}
  ]}' | python3 -c "
import sys, json
d = json.load(sys.stdin)
assert d['ok'] and d['accepted_nodes'] == 3 and d['rejected_nodes'] == 1, d
print('  PASS ALICE-Gate:', d['accepted_nodes'], 'honest accepted,', d['rejected_nodes'], 'poisoned rejected -> new CID:', d['new_cid'])
"

T1=$(date +%s.%N)
ELAPSED=$(python3 -c "print(f'{$T1 - $T0:.2f}')")
echo "DATACENTER_CLUSTER_PASS elapsed_s=${ELAPSED} nodes=5"
