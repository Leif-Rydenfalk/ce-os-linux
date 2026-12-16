//! [neon] `ce-economy-cell` CLI & NDJSON RPC engine for 1:1 parity, benchmarks, and `.cell` runtime.

use ce_economy_cell::*;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::Instant;

fn run_bench(iterations: usize) -> Value {
    let iterations = iterations.clamp(1, 100_000);
    let worker = NodeIdentity::from_seed_bytes([11u8; 32]);
    let attester = NodeIdentity::from_seed_bytes([22u8; 32]);
    let ledger_id = NodeIdentity::from_seed_bytes([33u8; 32]);
    let mut workers = HashSet::new();
    workers.insert(worker.node_id.clone());
    let mut attesters = HashSet::new();
    attesters.insert(attester.node_id.clone());

    let body = json!({
        "job_id": "bench-job",
        "worker_node_id": worker.node_id,
        "isolation": "W",
        "fuel_units": 500,
        "cpu_ms": 150,
        "completion_tokens": 200,
        "ok": true,
    });
    let signed = sign_work_receipt(&body, &worker).unwrap();
    let attested = attest_work_receipt(&signed, &attester).unwrap();

    // 1. Dual-Ed25519 sign + attest + verify
    let mut lats = Vec::with_capacity(iterations);
    let t_all = Instant::now();
    for _ in 0..iterations {
        let t0 = Instant::now();
        let s = sign_work_receipt(&body, &worker).unwrap();
        let a = attest_work_receipt(&s, &attester).unwrap();
        let _rh = verify_attested_receipt(&a, &attesters, &workers).unwrap();
        lats.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let dur_sign = t_all.elapsed().as_secs_f64();
    lats.sort_by(|a, b| a.total_cmp(b));
    let sign_p50 = lats[lats.len() / 2];
    let sign_p99 = lats[(lats.len() * 99) / 100];

    // 2. Verify-only throughput
    let mut vlats = Vec::with_capacity(iterations);
    let tv = Instant::now();
    for _ in 0..iterations {
        let t0 = Instant::now();
        let _rh = verify_attested_receipt(&attested, &attesters, &workers).unwrap();
        vlats.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let dur_ver = tv.elapsed().as_secs_f64();
    vlats.sort_by(|a, b| a.total_cmp(b));
    let ver_p50 = vlats[vlats.len() / 2];
    let ver_p99 = vlats[(vlats.len() * 99) / 100];

    // 3. Full ledger cycle (lock + settle + verify)
    let ledger = ComputeEconomyLedger::open(
        None,
        Some(Box::new(|_, _| true)),
        Some(ledger_id),
    )
    .unwrap();
    ledger.register_worker("admin", &worker.node_id).unwrap();
    ledger.register_attester("admin", &attester.node_id).unwrap();
    ledger
        .mint_credits("treasury", "client:bench", (iterations as i64) * 1000, "bench")
        .unwrap();
    let mut llats = Vec::with_capacity(iterations);
    let tl = Instant::now();
    for i in 0..iterations {
        let t0 = Instant::now();
        let jid = format!("j-{i}");
        ledger.lock_escrow("c", "client:bench", &jid, 800).unwrap();
        let b = json!({
            "job_id": jid,
            "worker_node_id": worker.node_id,
            "isolation": "W",
            "fuel_units": 500,
            "cpu_ms": 150,
            "completion_tokens": 200,
            "ok": true,
        });
        let s = sign_work_receipt(&b, &worker).unwrap();
        let a = attest_work_receipt(&s, &attester).unwrap();
        ledger.settle_receipt("s", &a).unwrap();
        llats.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let dur_led = tl.elapsed().as_secs_f64();
    let integrity = ledger.verify_integrity();
    llats.sort_by(|a, b| a.total_cmp(b));
    let led_p50 = llats[llats.len() / 2];
    let led_p99 = llats[(llats.len() * 99) / 100];

    json!({
        "engine": "rust",
        "crate": "ce-economy-cell",
        "iterations": iterations,
        "receipt_sign_attest_verify": {
            "p50_us": (sign_p50 * 100.0).round() / 100.0,
            "p99_us": (sign_p99 * 100.0).round() / 100.0,
            "ops_per_s": ((iterations as f64 / dur_sign) * 10.0).round() / 10.0,
        },
        "receipt_verify_only": {
            "p50_us": (ver_p50 * 100.0).round() / 100.0,
            "p99_us": (ver_p99 * 100.0).round() / 100.0,
            "ops_per_s": ((iterations as f64 / dur_ver) * 10.0).round() / 10.0,
        },
        "ledger_lock_settle_cycle": {
            "p50_us": (led_p50 * 100.0).round() / 100.0,
            "p99_us": (led_p99 * 100.0).round() / 100.0,
            "ops_per_s": ((iterations as f64 / dur_led) * 10.0).round() / 10.0,
            "integrity_ok": integrity["ok"],
            "rows": integrity["rows"],
        }
    })
}

fn handle_rpc(req: &Value, allow_test_auth: bool) -> Value {
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
    match op {
        "health" => json!({
            "ok": true,
            "api": "economy.ledger",
            "version": "1.2.0",
            "runtime": "rust",
            "ce_uri": "ce://economy",
        }),
        "canonical_json" => match canonical_json(req.get("value").unwrap_or(&Value::Null)) {
            Ok(bytes) => json!({
                "ok": true,
                "canonical": String::from_utf8_lossy(&bytes),
                "sha256": sha256_hex(&bytes),
            }),
            Err(e) => json!({"ok": false, "code": e.code, "error": e.message}),
        },
        "price_receipt" => match price_receipt(req.get("receipt").unwrap_or(&Value::Null)) {
            Ok(cost) => json!({"ok": true, "cost": cost}),
            Err(e) => json!({"ok": false, "code": e.code, "error": e.message}),
        },
        "sign_receipt" => {
            let seed = req.get("worker_seed_hex").and_then(|v| v.as_str()).unwrap_or("");
            match NodeIdentity::from_seed_hex(seed)
                .and_then(|w| sign_work_receipt(req.get("receipt").unwrap_or(&Value::Null), &w))
            {
                Ok(r) => json!({"ok": true, "receipt": r}),
                Err(e) => json!({"ok": false, "code": e.code, "error": e.message}),
            }
        }
        "attest_receipt" => {
            let seed = req.get("attester_seed_hex").and_then(|v| v.as_str()).unwrap_or("");
            match NodeIdentity::from_seed_hex(seed)
                .and_then(|a| attest_work_receipt(req.get("receipt").unwrap_or(&Value::Null), &a))
            {
                Ok(r) => json!({"ok": true, "receipt": r}),
                Err(e) => json!({"ok": false, "code": e.code, "error": e.message}),
            }
        }
        "verify_receipt" => {
            let workers: HashSet<String> = req
                .get("registered_workers")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let attesters: HashSet<String> = req
                .get("trusted_attesters")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            match verify_attested_receipt(req.get("receipt").unwrap_or(&Value::Null), &attesters, &workers) {
                Ok(rh) => json!({"ok": true, "receipt_hash": rh}),
                Err(e) => json!({"ok": false, "code": e.code, "error": e.message}),
            }
        }
        "ledger_run" => {
            // Execute a sequence of operations against a persistent journal (testing real disk/flock/checkpoint parity)
            let journal_path = req
                .get("journal_path")
                .and_then(|v| v.as_str())
                .map(PathBuf::from);
            let signer_dir = req
                .get("signer_dir")
                .and_then(|v| v.as_str())
                .map(PathBuf::from);
            let fail_closed = !allow_test_auth
                || req
                    .get("fail_closed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
            let signer = match signer_dir {
                Some(d) => match NodeIdentity::load_or_create_dir(&d) {
                    Ok(id) => Some(id),
                    Err(e) => return json!({"ok": false, "code": e.code, "error": e.message}),
                },
                None => None,
            };
            let auth: Option<AuthorizerFn> = if fail_closed {
                None
            } else {
                Some(Box::new(|_, _| true))
            };
            let ledger = match ComputeEconomyLedger::open(journal_path, auth, signer) {
                Ok(l) => l,
                Err(e) => return json!({"ok": false, "code": e.code, "error": e.message}),
            };
            let mut results = Vec::new();
            if let Some(actions) = req.get("actions").and_then(|v| v.as_array()) {
                for act in actions {
                    let kind = act.get("op").and_then(|v| v.as_str()).unwrap_or("");
                    let caller = act.get("caller").and_then(|v| v.as_str()).unwrap_or("admin");
                    let res = match kind {
                        "register_worker" => ledger
                            .register_worker(caller, act["node_id"].as_str().unwrap_or(""))
                            .map(|r| json!({"ok": true, "row": r})),
                        "register_attester" => ledger
                            .register_attester(caller, act["node_id"].as_str().unwrap_or(""))
                            .map(|r| json!({"ok": true, "row": r})),
                        "mint" => ledger
                            .mint_credits(
                                caller,
                                act["account"].as_str().unwrap_or(""),
                                act["amount"].as_i64().unwrap_or(0),
                                act.get("reason").and_then(|v| v.as_str()).unwrap_or("deposit"),
                            )
                            .map(|r| json!({"ok": true, "row": r})),
                        "lock_escrow" => ledger
                            .lock_escrow(
                                caller,
                                act["client"].as_str().unwrap_or(""),
                                act["job_id"].as_str().unwrap_or(""),
                                act["max_credits"].as_i64().unwrap_or(0),
                            )
                            .map(|r| json!({"ok": true, "row": r})),
                        "settle" => ledger
                            .settle_receipt(caller, &act["receipt"])
                            .map(|r| json!({"ok": true, "row": r})),
                        "slash" => ledger
                            .slash_and_refund(
                                caller,
                                act["job_id"].as_str().unwrap_or(""),
                                act["worker_node_id"].as_str().unwrap_or(""),
                                act.get("reason").and_then(|v| v.as_str()).unwrap_or("sla"),
                            )
                            .map(|r| json!({"ok": true, "row": r})),
                        "payout" => ledger
                            .approve_payout(
                                caller,
                                act["worker_node_id"].as_str().unwrap_or(""),
                                act["credits"].as_i64().unwrap_or(0),
                                act.get("rail").and_then(|v| v.as_str()).unwrap_or("mpesa-kes"),
                            )
                            .map(|r| json!({"ok": true, "row": r})),
                        "balance" => ledger
                            .balance_of(act["account"].as_str().unwrap_or(""))
                            .map(|b| json!({"ok": true, "balance": b})),
                        "verify" => Ok(ledger.verify_integrity()),
                        other => Err(LedgerError::new("UnknownOp", other)),
                    };
                    match res {
                        Ok(v) => results.push(v),
                        Err(e) => results.push(json!({"ok": false, "code": e.code, "error": e.message})),
                    }
                }
            }
            json!({
                "ok": true,
                "signer_node_id": ledger.signer_node_id(),
                "integrity": ledger.verify_integrity(),
                "results": results,
            })
        }
        "pop_check" => {
            let cp = req.get("cache_path").and_then(|v| v.as_str()).map(PathBuf::from);
            let ttl = req.get("ttl_s").and_then(|v| v.as_f64()).unwrap_or(600.0);
            let cache = PopReplayCache::new(cp, ttl);
            match cache.check_and_consume(
                req["requester"].as_str().unwrap_or(""),
                req["pop_msg"].as_str().unwrap_or(""),
                req["pop_sig"].as_str().unwrap_or(""),
            ) {
                Ok(fresh) => json!({"ok": true, "fresh": fresh}),
                Err(e) => json!({"ok": false, "code": e.code, "error": e.message}),
            }
        }
        "bench" => run_bench(req.get("iterations").and_then(|v| v.as_u64()).unwrap_or(200) as usize),
        _ => json!({"ok": false, "code": "UnknownOp", "error": format!("unknown op {op}")}),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "bench" {
        let iters = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(200);
        println!("{}", serde_json::to_string_pretty(&run_bench(iters)).unwrap());
        return;
    }
    if args.len() >= 2 && args[1] == "rpc" {
        let allow_test_auth = args.iter().any(|a| a == "--allow-test-auth");
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        for line in stdin.lock().lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resp = match serde_json::from_str::<Value>(trimmed) {
                Ok(req) => handle_rpc(&req, allow_test_auth),
                Err(e) => json!({"ok": false, "code": "InvalidJson", "error": e.to_string()}),
            };
            let _ = writeln!(stdout, "{}", serde_json::to_string(&resp).unwrap());
            let _ = stdout.flush();
        }
        return;
    }
    println!(
        "{}",
        serde_json::to_string(&json!({
            "ok": true,
            "cell": "economy.ledger",
            "version": "1.2.0",
            "runtime": "rust",
            "ce_uri": "ce://economy",
            "usage": ["ce-economy-cell bench [iterations]", "ce-economy-cell rpc"]
        }))
        .unwrap()
    );
}
