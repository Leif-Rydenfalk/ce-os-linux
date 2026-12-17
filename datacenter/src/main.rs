//! [neon] `ce-datacenter-cell` CLI & NDJSON RPC engine for 1:1 parity, benchmarks, and CE-DISC-1 discovery.

use ce_datacenter_cell::*;
use serde_json::{json, Value};
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn load_or_generate_node_seed() -> Result<[u8; 32], String> {
    if let Ok(hex_seed) = std::env::var("CE_DATACENTER_SEED_HEX") {
        let bytes = hex::decode(hex_seed.trim()).map_err(|_| "invalid CE_DATACENTER_SEED_HEX")?;
        return bytes
            .try_into()
            .map_err(|_| "CE_DATACENTER_SEED_HEX must be 32 bytes".to_string());
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let key_path = PathBuf::from(&home).join(".local/state/ce-datacenter/node-ed25519.key");
    if let Ok(raw) = fs::read_to_string(&key_path) {
        if let Ok(bytes) = hex::decode(raw.trim()) {
            if let Ok(arr) = <[u8; 32]>::try_from(bytes) {
                return Ok(arr);
            }
        }
    }
    let mut seed = [0u8; 32];
    let mut urand = fs::File::open("/dev/urandom").map_err(|e| format!("open /dev/urandom: {e}"))?;
    urand
        .read_exact(&mut seed)
        .map_err(|e| format!("read /dev/urandom: {e}"))?;
    if let Some(parent) = key_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create key dir: {e}"))?;
    }
    let tmp_path = key_path.with_extension(format!("tmp.{}", std::process::id()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    {
        let mut f = opts.open(&tmp_path).map_err(|e| format!("create tmp key: {e}"))?;
        if let Err(e) = f
            .write_all(hex::encode(seed).as_bytes())
            .and_then(|_| f.sync_all())
        {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("write tmp key: {e}"));
        }
    }
    let link_res = fs::hard_link(&tmp_path, &key_path);
    let _ = fs::remove_file(&tmp_path);
    match link_res {
        Ok(()) => Ok(seed),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let raw = fs::read_to_string(&key_path).map_err(|e| format!("read key: {e}"))?;
            let bytes = hex::decode(raw.trim()).map_err(|_| "invalid persisted key hex")?;
            bytes
                .try_into()
                .map_err(|_| "persisted key must be 32 bytes".to_string())
        }
        Err(e) => Err(format!("persist node key: {e}")),
    }
}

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
        "probe_local_accelerators" => {
            json!({"ok": true, "profile": probe_local_accelerators()})
        }
        "plan_gpu_rpc_pool" => {
            let workers_val = req.get("workers").cloned().unwrap_or_else(|| json!([]));
            let workers: Vec<FleetGpuWorker> = match serde_json::from_value(workers_val) {
                Ok(w) => w,
                Err(e) => return json!({"ok": false, "error": format!("invalid workers: {e}")}),
            };
            let model = req.get("model").and_then(|v| v.as_str());
            let gguf = req.get("gguf_path").and_then(|v| v.as_str());
            match plan_gpu_rpc_pool(&workers, model, gguf) {
                Ok(plan) => json!({"ok": true, "plan": plan}),
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        "validate_rpc_addr" => {
            let addr = req.get("addr").and_then(|v| v.as_str()).unwrap_or("");
            let allow_zero = req
                .get("allow_port_zero")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match validate_rpc_addr(addr, allow_zero) {
                Ok(sa) => json!({"ok": true, "addr": sa.to_string()}),
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        "probe_rpc_peer" => {
            let addr = req.get("addr").and_then(|v| v.as_str()).unwrap_or("");
            let timeout_ms = req.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(1000);
            json!({"ok": true, "probe": probe_rpc_peer(addr, timeout_ms)})
        }
        "sign_verify_ce_disc1_advert" => {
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
            let node_name = req.get("node_name").and_then(|v| v.as_str()).unwrap_or("ce-datacenter-node");
            let cap = req.get("cap").and_then(|v| v.as_str()).unwrap_or(CAP_LLM_INFER);
            let uri = req.get("ce_uri").and_then(|v| v.as_str()).unwrap_or("ce://llm/qwen4-local");
            let door_addr = req.get("door_addr").and_then(|v| v.as_str()).unwrap_or("127.0.0.1:0");
            let ram_free_mb = req
                .get("ram_free_mb")
                .and_then(|v| v.as_u64())
                .unwrap_or(4096)
                .min(u32::MAX as u64) as u32;
            let vram_free_mb = req
                .get("vram_free_mb")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                .min(u32::MAX as u64) as u32;
            let meta_json = req.get("meta_json").and_then(|v| v.as_str()).unwrap_or("{}");
            match CeDisc1CapAdvert::sign_new(
                seed,
                node_name,
                cap,
                uri,
                door_addr,
                vec![],
                ram_free_mb,
                vram_free_mb,
                10,
                1,
                "local",
                meta_json,
                300,
            ) {
                Ok(adv) => {
                    let now_s = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let verified = adv.verify(now_s).is_ok();
                    json!({"ok": true, "verified": verified, "advert": adv})
                }
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        "bench" => run_bench(req.get("iterations").and_then(|v| v.as_u64()).unwrap_or(500) as usize),
        _ => json!({"ok": false, "error": format!("unknown op {op}")}),
    }
}

fn run_announce_cli(args: &[String]) -> Result<Value, String> {
    let profile = probe_local_accelerators();
    let mut cap = CAP_LLM_INFER.to_string();
    let mut ce_uri = "ce://llm/qwen4-local".to_string();
    let mut door_addr = "127.0.0.1:0".to_string();
    let mut model = "qwen4-local".to_string();
    let mut backend_override: Option<String> = None;
    let mut vram_override: Option<u32> = None;
    let mut rpc_peers: u32 = 0;
    let mut rpc_endpoints: Vec<String> = Vec::new();
    let mut region = "local".to_string();
    let mut ttl_s: u64 = 300;
    let mut do_broadcast = false;
    let mut do_registry = false;
    let mut udp_dest: Option<SocketAddrV4> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cap" => {
                cap = args.get(i + 1).ok_or("missing --cap value")?.clone();
                i += 2;
            }
            "--uri" => {
                ce_uri = args.get(i + 1).ok_or("missing --uri value")?.clone();
                i += 2;
            }
            "--addr" | "--door-addr" => {
                door_addr = args.get(i + 1).ok_or("missing --addr value")?.clone();
                i += 2;
            }
            "--model" => {
                model = args.get(i + 1).ok_or("missing --model value")?.clone();
                i += 2;
            }
            "--backend" => {
                backend_override = Some(args.get(i + 1).ok_or("missing --backend value")?.clone());
                i += 2;
            }
            "--vram-mb" => {
                let v = args.get(i + 1).ok_or("missing --vram-mb value")?;
                vram_override = Some(v.parse().map_err(|_| "invalid --vram-mb")?);
                i += 2;
            }
            "--rpc-peers" => {
                let v = args.get(i + 1).ok_or("missing --rpc-peers value")?;
                rpc_peers = v.parse().map_err(|_| "invalid --rpc-peers")?;
                i += 2;
            }
            "--rpc-endpoints" => {
                let v = args.get(i + 1).ok_or("missing --rpc-endpoints value")?;
                for ep in v.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    let sa = validate_rpc_addr(ep, false)?;
                    rpc_endpoints.push(sa.to_string());
                }
                rpc_peers = rpc_peers.max(rpc_endpoints.len() as u32);
                i += 2;
            }
            "--region" => {
                region = args.get(i + 1).ok_or("missing --region value")?.clone();
                i += 2;
            }
            "--ttl" => {
                let v = args.get(i + 1).ok_or("missing --ttl value")?;
                ttl_s = v.parse().map_err(|_| "invalid --ttl")?;
                i += 2;
            }
            "--broadcast" => {
                do_broadcast = true;
                i += 1;
            }
            "--registry" => {
                do_registry = true;
                i += 1;
            }
            "--udp-dest" => {
                let v = args.get(i + 1).ok_or("missing --udp-dest value")?;
                udp_dest = Some(v.parse().map_err(|_| "invalid --udp-dest ipv4:port")?);
                do_broadcast = true;
                i += 2;
            }
            other => return Err(format!("unknown announce flag: {other}")),
        }
    }

    let thermal = ce_datacenter_cell::thermal_gate::check_local_thermal_admission();
    if !thermal.admit_compute && (do_broadcast || do_registry) {
        return Ok(json!({
            "ok": false,
            "admit_compute": false,
            "thermal_paused": true,
            "reason": thermal.reason,
            "thermal": thermal,
            "udp_bytes_sent": null,
            "registry_announced": false,
        }));
    }

    let allow_port_zero = !do_broadcast && !do_registry;
    let sa = validate_rpc_addr(&door_addr, allow_port_zero)?;
    let backend_str = backend_override.unwrap_or_else(|| profile.best_backend.as_str().to_string());
    let vram_mb = vram_override.unwrap_or_else(|| profile.free_vram_mb.min(u32::MAX as u64) as u32);
    let ram_mb = profile.ram_free_mb.min(u32::MAX as u64) as u32;
    let meta = json!({
        "brand": "ce-net",
        "model": model,
        "gpu_backend": backend_str,
        "vram_free_mb": vram_mb,
        "rpc_peers": rpc_peers,
        "rpc_endpoints": rpc_endpoints,
        "protocol": "ce-disc-1",
        "admit_compute": thermal.admit_compute,
        "thermal_level": thermal.level,
        "battery_conserve_active": thermal.battery_conserve_active,
    })
    .to_string();

    let seed = load_or_generate_node_seed()?;
    let advert = CeDisc1CapAdvert::sign_new(
        seed,
        &profile.node_name,
        &cap,
        &ce_uri,
        &sa.to_string(),
        vec![],
        ram_mb,
        vram_mb,
        10,
        1,
        &region,
        &meta,
        ttl_s,
    )?;

    let mut udp_bytes = None;
    if do_broadcast {
        udp_bytes = Some(broadcast_ce_disc1_udp(&advert, udp_dest)?);
    }
    let mut registry_announced = false;
    if do_registry {
        announce_advert_to_cell_registry(&advert, 10)?;
        registry_announced = true;
    }

    Ok(json!({
        "ok": true,
        "udp_bytes_sent": udp_bytes,
        "registry_announced": registry_announced,
        "advert": advert,
    }))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 && args[1] == "probe" {
        println!(
            "{}",
            serde_json::to_string_pretty(&probe_local_accelerators()).unwrap()
        );
        return;
    }
    if args.len() >= 2 && args[1] == "probe-rpc" {
        let raw = args.get(2).map(String::as_str).unwrap_or("");
        let results: Vec<RpcProbeResult> = raw
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|addr| probe_rpc_peer(addr, 1500))
            .collect();
        let all_ok = !results.is_empty() && results.iter().all(|r| r.reachable);
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"ok": all_ok, "peers": results})).unwrap()
        );
        if !all_ok {
            std::process::exit(1);
        }
        return;
    }
    if args.len() >= 2 && args[1] == "announce" {
        match run_announce_cli(&args[2..]) {
            Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
            Err(e) => {
                eprintln!("ce-datacenter-cell announce error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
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
            "version": "1.2.0",
            "runtime": "rust",
            "ce_uri": "ce://llm/auto",
            "multicast": CE_DISC1_MULTICAST_ADDR,
            "gpu_offload": ["cuda", "rocm", "metal", "vulkan", "cpu"],
            "distributed_engine": "ggml-rpc",
        }))
        .unwrap()
    );
}
