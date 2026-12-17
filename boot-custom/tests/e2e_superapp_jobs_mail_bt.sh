#!/usr/bin/env bash
# [neon] End-to-End ZERO-MOCK Integration Test across all 4 real compiled Rust binaries:
#   1. mail.server.local@1 (ce-mail-server): real RFC 5321 SMTP relay + Maildir + Kindly inbox + WAL
#   2. jobs.local@1        (ce-jobs):        real Nairobi physical job + escrow + claim + proof SHA-256 + M-Pesa CSV + auto-dispatch
#   3. fulfill.*@1         (ce-fulfill):     real food/ride/shop/human.fulfill@1 + escrow + cross-post to jobs.local@1 + auto-dispatch
#   4. net.bt.tether@1     (ce-bt-tether):   real CEBT v1 multiplexed gateway + client HTTP/HTTPS CONNECT + SOCKS5 + ce-wire tunnel
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP="$(mktemp -d /tmp/ce-e2e-superapp-XXXXXX)"
PIDS=()
cleanup() {
  for pid in "${PIDS[@]:-}"; do
    kill "$pid" 2>/dev/null || true
  done
  rm -rf "$TMP"
}
trap cleanup EXIT

export CE_CELL_REGISTRY_DIR="${TMP}/registry"
export CE_KINDLY_INBOX_PATH="${TMP}/kindly_inbox.jsonl"
mkdir -p "$CE_CELL_REGISTRY_DIR" "$TMP/mail-recv" "$TMP/mail-send" "$TMP/jobs" "$TMP/fulfill"

MAIL_BIN="${ROOT}/mail-server/target/debug/ce-mail-server"
JOBS_BIN="${ROOT}/jobs-local/target/debug/ce-jobs"
FULFILL_BIN="${ROOT}/superapp-fulfill/target/debug/ce-fulfill"
BT_BIN="${ROOT}/bt-tether/target/debug/ce-bt-tether"

for b in "$MAIL_BIN" "$JOBS_BIN" "$FULFILL_BIN" "$BT_BIN"; do
  [ -x "$b" ] || { echo "MISSING BINARY: $b" >&2; exit 1; }
done

echo "[e2e] 1. Starting receiving RFC 5321 SMTP server (acting as live relay)..."
CE_MAIL_STATE_DIR="${TMP}/mail-recv" CE_CELL_REGISTRY_DIR="${TMP}/reg-recv" \
  "$MAIL_BIN" serve > "${TMP}/mail-recv.out" 2>"${TMP}/mail-recv.err" &
PIDS+=($!)
for _ in $(seq 1 30); do [ -s "${TMP}/mail-recv.out" ] && break; sleep 0.1; done
RECV_SMTP="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["smtp_endpoint"])' "${TMP}/mail-recv.out")"
RECV_HTTP="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["http_endpoint"])' "${TMP}/mail-recv.out")"
RECV_PORT="${RECV_SMTP##*:}"
echo "[e2e]    Relay SMTP live on ${RECV_SMTP}"

echo "[e2e] 2. Starting laptop mail.server.local@1 pointing at real SMTP relay..."
CE_MAIL_STATE_DIR="${TMP}/mail-send" \
CE_MAIL_SMTP_HOST="127.0.0.1" \
CE_MAIL_SMTP_PORT="${RECV_PORT}" \
CE_MAIL_SMTP_TLS="plain" \
  "$MAIL_BIN" serve > "${TMP}/mail-send.out" 2>"${TMP}/mail-send.err" &
PIDS+=($!)
for _ in $(seq 1 30); do [ -s "${TMP}/mail-send.out" ] && break; sleep 0.1; done
MAIL_HTTP="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["http_endpoint"])' "${TMP}/mail-send.out")"

# Register a real Nairobi operator
curl -fsS -X POST "${MAIL_HTTP}/v1/operators" -H 'Content-Type: application/json' -d '{
  "id": "op-nbo-1",
  "name": "Wanjiku Njoroge",
  "email": "wanjiku.nbo@example.com",
  "mpesa_phone": "+254712345678",
  "kindly_handle": "@wanjiku",
  "regions": ["nairobi"],
  "capabilities": ["jobs.local@1", "fulfill.food@1", "fulfill.ride@1", "fulfill.shop@1", "human.fulfill@1"],
  "active": true,
  "role": "operator"
}' >/dev/null

echo "[e2e] 3. Starting jobs.local@1 and superapp fulfill.*@1..."
CE_JOBS_STATE_DIR="${TMP}/jobs" "$JOBS_BIN" serve > "${TMP}/jobs.out" 2>"${TMP}/jobs.err" &
PIDS+=($!)
CE_FULFILL_STATE_DIR="${TMP}/fulfill" "$FULFILL_BIN" serve > "${TMP}/fulfill.out" 2>"${TMP}/fulfill.err" &
PIDS+=($!)
for _ in $(seq 1 30); do [ -s "${TMP}/jobs.out" ] && [ -s "${TMP}/fulfill.out" ] && break; sleep 0.1; done
JOBS_HTTP="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["endpoint"])' "${TMP}/jobs.out")"
FULFILL_HTTP="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["endpoint"])' "${TMP}/fulfill.out")"

echo "[e2e] 4. Running real cross-cell Super-App human.fulfill@1 -> jobs.local@1 -> mail.server.local@1 -> SMTP + Kindly!"
curl -fsS -X POST "${FULFILL_HTTP}/v1/wallet/deposit" -H 'Content-Type: application/json' \
  -d '{"account_id":"cust-1","amount_kes":10000,"receipt_ref":"MPESAE2E01","rail":"mpesa"}' >/dev/null

ORDER_JSON="$(curl -fsS -X POST "${FULFILL_HTTP}/v1/human/fulfill" -H 'Content-Type: application/json' -d '{
  "title": "Source ThinkPad battery in Nairobi CBD & deliver to Westlands",
  "instructions": "Verify 48Wh OEM battery, test voltage, deliver to Westlands Hub",
  "city": "Nairobi",
  "address": "Westlands Hub, Nairobi",
  "budget_kes": 4500,
  "customer_id": "cust-1",
  "customer_name": "Leif",
  "customer_phone": "+254711000111",
  "payment_mode": "escrow_wallet",
  "also_post_physical_job": true
}')"
echo "$ORDER_JSON" | python3 -c '
import json, sys
j = json.load(sys.stdin)
assert j["ok"] is True
assert j["order"]["capability"] == "human.fulfill@1"
assert j["order"]["escrow_locked_kes_cents"] == 450000
assert j["order"]["linked_job_id"].startswith("job-"), f"missing linked_job_id: {j}"
deliveries = j["dispatch"]["dispatch"]["deliveries"]
assert len(deliveries) == 2, f"expected Leif + Nairobi operator, got {deliveries}"
assert all(d["status"] == "sent_smtp" for d in deliveries), f"expected real SMTP 250 OK, got {deliveries}"
assert any(d["recipient"] == "leif@rydenfalk.com" for d in deliveries)
assert any(d["recipient"] == "wanjiku.nbo@example.com" for d in deliveries)
print("[e2e]    VERIFIED: human.fulfill@1 locked escrow, cross-posted physical job", j["order"]["linked_job_id"], "and delivered REAL SMTP mail to Leif + Nairobi operator!")
'

# Verify receiving SMTP Maildir received real emails (>=4: 2 from human.fulfill + 2 from cross-posted jobs.local!)
curl -fsS "${RECV_HTTP}/v1/maildir" | python3 -c '
import json, sys
m = json.load(sys.stdin)["messages"]
assert len(m) >= 4, f"expected >=4 real SMTP messages in Maildir, got {len(m)}"
print(f"[e2e]    VERIFIED: Receiving Maildir holds {len(m)} real RFC 5322 emails!")
'

# Verify Kindly inbox JSONL received notifications
python3 -c '
import json, sys
lines = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
assert len(lines) >= 2, f"expected >=2 Kindly inbox notifications, got {len(lines)}"
assert any("human.fulfill@1" in r["text"] for r in lines)
assert any("jobs.local@1" in r["text"] for r in lines)
print(f"[e2e]    VERIFIED: Kindly inbox JSONL received {len(lines)} structured dispatch notifications!")
' "$CE_KINDLY_INBOX_PATH"

echo "[e2e] 5. Verifying Bluetooth Tether binary gateway + client HTTP proxy over real multiplexed tunnel..."
"$BT_BIN" gateway --listen tcp:127.0.0.1:0 --allow-loopback --ce-wire-door "${JOBS_HTTP#http://}" > "${TMP}/bt-gw.out" 2>"${TMP}/bt-gw.err" &
PIDS+=($!)
for _ in $(seq 1 30); do [ -s "${TMP}/bt-gw.out" ] && break; sleep 0.1; done
GW_LISTEN="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["listen"])' "${TMP}/bt-gw.out")"

"$BT_BIN" client --peer "$GW_LISTEN" --ce-wire-target "${JOBS_HTTP#http://}" > "${TMP}/bt-cli.out" 2>"${TMP}/bt-cli.err" &
PIDS+=($!)
for _ in $(seq 1 30); do [ -s "${TMP}/bt-cli.out" ] && break; sleep 0.1; done
BT_HTTP_PROXY="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["http_proxy"])' "${TMP}/bt-cli.out")"
BT_SOCKS5="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["socks5_proxy"])' "${TMP}/bt-cli.out")"
BT_CEWIRE="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["ce_wire_forward"])' "${TMP}/bt-cli.out")"

# Route a real HTTP call to jobs.local@1 through the Bluetooth HTTP proxy AND SOCKS5 proxy AND ce-wire forwarder!
curl -fsS --proxy "$BT_HTTP_PROXY" "${JOBS_HTTP}/health" | grep -q '"jobs.local@1"'
curl -fsS --socks5-hostname "$BT_SOCKS5" "${FULFILL_HTTP}/health" | grep -q '"human.fulfill@1"'
curl -fsS "http://${BT_CEWIRE}/health" | grep -q '"jobs.local@1"'
echo "[e2e]    VERIFIED: HTTP proxy, SOCKS5 (remote DNS), and ce-wire forwarder all routed live traffic through ce-bt-tether!"

echo "[e2e] 6. Verifying SHA-256 WAL chains across all stateful cells..."
curl -fsS "${MAIL_HTTP}/v1/verify-wal" | grep -q '"verified":true'
curl -fsS "${JOBS_HTTP}/v1/verify-wal" | grep -q '"verified":true'
curl -fsS "${FULFILL_HTTP}/v1/verify-wal" | grep -q '"verified":true'

echo "[e2e] ALL ZERO-MOCK END-TO-END CHECKS PASSED!"
