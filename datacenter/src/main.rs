//! [neon] `ce-datacenter-cell` CLI & NDJSON RPC engine for 1:1 parity, benchmarks, and CE-DISC-1 discovery.

use ce_datacenter_cell::*;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn run_bench(iterations: usize) -> Value {
    let iterations = iterations.clamp(1, 100_000);
    let workers_50: Vec<Value> = (0..50)
        .map(|i| json!({"node_id": format!("nairobi-lap-{i}"), "ram_gb": 16.0, "cores": 8, "healthy": true}))
        .collect();

    let mut plan_lats = Vec::with_capacity(iterations);
    let t0_all = Instant::now();
    for _ in 0..iterations {
        let t0 = Instant::now();
        let _ = plan_qwen4_fleet(&workers_50);
        plan_lats.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let dur_plan = t0_all.elapsed().as_secs_f64();
    plan_lats.sort_by(|a, b| a.total_cmp(b));

    let mut url_lats = Vec::with_capacity(iterations);
    let t1_all = Instant::now();
    for _ in 0..iterations {
        let t0 = Instant::now();
        let _ = validate_worker_base_url("http://10.77.12.34:19653", "llama-server", None, None);
        let _ = validate_worker_base_url("http://169.254.169.254:8080", "llama-server", None, None);
        url_lats.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let dur_url = t1_all.elapsed().as_secs_f64();
    url_lats.sort_by(|a, b| a.total_cmp(b));

    let now_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut disc_lats = Vec::with_capacity(iterations);
    let t2_all = Instant::now();
    for _ in 0..iterations {
        let t0 = Instant::now();
        let cap = ShardNodeCapability::sign_new(
            [42u8; 32],
            "ce://llm/qwen4-30b-a3b",
            vec!["ai.llm.infer@1".into(), "compute.llm.shard".into()],
            vec!["qwen4-30b-a3b-q4".into()],
            16384,
            0,
            8,
            120,
        )
        .unwrap();
        cap.verify(now_s).unwrap();
        disc_lats.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let dur_disc = t2_all.elapsed().as_secs_f64();
    disc_lats.sort_by(|a, b| a.total_cmp(b));

    json!({
        "engine": "rust",
        "crate": "ce-datacenter-cell",
        "iterations": iterations,
        "plan_qwen4_fleet_50_laptops": {
            "p50_us": (plan_lats[plan_lats.len() / 2] * 100.0).round() / 100.0,
            "p99_us": (plan_lats[(plan_lats.len() * 99) / 100] * 100.0).round() / 100.0,
            "ops_per_s": ((iterations as f64 / dur_plan) * 10.0).round() / 10.0,
        },
        "validate_worker_url_pair": {
            "p50_us": (url_lats[url_lats.len() / 2] * 100.0).round() / 100.0,
            "p99_us": (url_lats[(url_lats.len() * 99) / 100] * 100.0).round() / 100.0,
            "ops_per_s": ((iterations as f64 / dur_url) * 10.0).round() / 10.0,
        },
        "ce_disc1_beacon_sign_verify": {
            "p50_us": (disc_lats[disc_lats.len() / 2] * 100.0).round() / 100.0,
            "p99_us": (disc_lats[(disc_lats.len() * 99) / 100] * 100.0).round() / 100.0,
            "ops_per_s": ((iterations as f64 / dur_disc) * 10.0).round() / 10.0,
        }
    })
}

fn handle_rpc(req: &Value) -> Value {
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
    match op {
        "validate_worker_url" => {
            let raw = req.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let kind = req
                .get("backend_kind")
                .and_then(|v| v.as_str())
                .unwrap_or("llama-server");
            let ports: Option<Vec<u16>> = req
                .get("allowed_ports")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_u64().and_then(|p| u16::try_from(p).ok()))
                        .collect()
                });
            let hosts: Option<Vec<String>> = req
                .get("allowed_hosts")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect());
            match validate_worker_base_url(raw, kind, ports.as_deref(), hosts.as_deref()) {
                Ok((canon, port)) => json!({"ok": true, "canonical": canon, "port": port}),
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        "plan_qwen4_fleet" => {
            let workers = req
                .get("workers")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            json!({"ok": true, "plan": plan_qwen4_fleet(&workers)})
        }
        "plan_datacenter" => {
            let n = req.get("laptop_count").and_then(|v| v.as_i64()).unwrap_or(1);
            let ram = req
                .get("ram_per_laptop_gb")
                .and_then(|v| v.as_f64())
                .unwrap_or(16.0);
            let cores = req
                .get("cores_per_laptop")
                .and_then(|v| v.as_i64())
                .unwrap_or(4);
            json!({"ok": true, "plan": plan_datacenter(n, ram, cores)})
        }
        "normalize_ce_llm_uri" => {
            let raw = req.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            match normalize_ce_llm_uri(raw) {
                Ok(u) => json!({"ok": true, "uri": u}),
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        "sign_verify_beacon" => {
            let seed_hex = req
                .get("seed_hex")
                .and_then(|v| v.as_str())
                .unwrap_or("0101010101010101010101010101010101010101010101010101010101010101");
            let Ok(bytes) = hex::decode(seed_hex) else {
                return json!({"ok": false, "error": "invalid seed_hex"});
            };
            let Ok(seed): Result<[u8; 32], _> = bytes.try_into() else {
                return json!({"ok": false, "error": "seed must be 32 bytes"});
            };
            let uri = req.get("ce_uri").and_then(|v| v.as_str()).unwrap_or("ce://llm/auto");
            let caps: Vec<String> = req
                .get("capabilities")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_else(|| vec!["ai.llm.infer@1".into()]);
            let models: Vec<String> = req
                .get("models")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_else(|| vec!["qwen4-4b-q4".into()]);
            match ShardNodeCapability::sign_new(seed, uri, caps, models, 16384, 0, 8, 120) {
                Ok(cap) => {
                    let now_s = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let verified = cap.verify(now_s).is_ok();
                    json!({"ok": true, "verified": verified, "beacon": cap})
                }
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        "bench" => run_bench(req.get("iterations").and_then(|v| v.as_u64()).unwrap_or(500) as usize),
        _ => json!({"ok": false, "error": format!("unknown op {op}")}),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "bench" {
        let iters = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(500);
        println!("{}", serde_json::to_string_pretty(&run_bench(iters)).unwrap());
        return;
    }
    if args.len() >= 2 && args[1] == "rpc" {
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        for line in stdin.lock().lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resp = match serde_json::from_str::<Value>(trimmed) {
                Ok(req) => handle_rpc(&req),
                Err(e) => json!({"ok": false, "error": format!("invalid json: {e}")}),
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
            "cell": "datacenter.llm",
            "version": "1.1.0",
            "runtime": "rust",
            "ce_uri": "ce://llm/auto",
            "multicast": CE_DISC1_MULTICAST_ADDR,
        }))
        .unwrap()
    );
}
