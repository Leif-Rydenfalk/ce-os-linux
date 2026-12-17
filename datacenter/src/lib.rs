//! [neon] Pure-Rust multi-laptop Qwen4 / MoE Datacenter Planner, Failover Registry & CE-DISC-1 Beacon Engine.
//!
//! 1:1 parity with `datacenter/foreman_llm_bridge.py` & `datacenter/cluster_llm.py`, plus:
//! - Canonical `ce://llm/<model|auto>` URI normalization (`cell://` silent inbound alias only).
//! - CE-DISC-1 Ed25519-signed `ShardNodeCapability` beacon encoding & verification (`239.77.67.69:47769`).
//! - Zero hardcoded live endpoints.

pub mod thermal_gate;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

pub const MAX_WORKERS: usize = 512;
pub const HEARTBEAT_TTL_S: f64 = 120.0;
pub const DEFAULT_ALLOWED_WORKER_PORTS: &[u16] = &[8080, 8081, 8790, 11434, 19653];
pub const ALLOWED_BACKEND_KINDS: &[&str] = &[
    "llama-server",
    "mesh-llm-gateway",
    "ollama",
    "ce-pod-node-ring",
    "ggml-rpc-server",
];
pub const CE_DISC1_MULTICAST_ADDR: &str = "239.77.67.69:47769";
pub const CE_DISC1_MCAST_GROUP: Ipv4Addr = Ipv4Addr::new(239, 77, 67, 69);
pub const CE_DISC1_MCAST_PORT: u16 = 47769;
pub const CE_DISC1_MAX_UDP_BYTES: usize = 8192;
pub const CE_DISC1_MAX_META_BYTES: usize = 1024;
pub const CE_DISC1_MAX_ORG_TAGS: usize = 16;
pub const CE_DISC1_BEACON_DOMAIN: &[u8] = b"ce-disc-1:shard-node-capability:v1:";
pub const CAP_LLM_INFER: &str = "ai.llm.infer@1";
pub const CAP_LLM_SHARD: &str = "compute.llm.shard";
pub const CAP_GGML_RPC: &str = "compute.ggml.rpc";
pub const CAP_GPU_OFFLOAD: &str = "compute.gpu.offload";
pub const CLOUD_BRIDGE_BASELINE_TOK_S: f64 = 35.0;
pub const CLOUD_BRIDGE_DAILY_CAP_USD: f64 = 1.00;

fn now_epoch_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn now_epoch_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Normalize a `ce://llm/<model>` URI. Accepts `cell://` silently as an inbound alias only;
/// ALWAYS emits canonical `ce://` and rejects `..` traversal or `@` userinfo confusion.
pub fn normalize_ce_llm_uri(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() || s.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("empty or control-character URI".into());
    }
    let rest = if let Some(r) = s
        .strip_prefix("ce://")
        .or_else(|| s.strip_prefix("CE://"))
        .or_else(|| s.strip_prefix("cell://"))
        .or_else(|| s.strip_prefix("CELL://"))
    {
        r
    } else if s.contains("://") {
        return Err(format!("unsupported scheme in {s}; expected ce://"));
    } else {
        // Bare model name -> canonical ce://llm/<model>
        if s == "."
            || s == ".."
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        {
            return Err("invalid model identifier".into());
        }
        return Ok(format!("ce://llm/{s}"));
    };

    if rest.is_empty()
        || rest.contains('@')
        || rest.contains('\\')
        || rest.contains('?')
        || rest.contains('#')
        || rest.to_ascii_lowercase().contains("%2e")
        || rest.to_ascii_lowercase().contains("%2f")
    {
        return Err("forbidden characters or traversal in ce:// URI".into());
    }
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.is_empty() || parts[0].to_ascii_lowercase() != "llm" {
        return Err("expected ce://llm/<model|auto>".into());
    }
    for seg in &parts {
        if *seg == ".." || *seg == "." {
            return Err("path traversal forbidden in ce:// URI".into());
        }
    }
    let model = if parts.len() == 1 || parts[1].is_empty() {
        "auto"
    } else if parts.len() == 2 {
        parts[1]
    } else {
        return Err("unexpected extra path segments in ce://llm URI".into());
    };
    if !model
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err("invalid characters in model segment".into());
    }
    Ok(format!("ce://llm/{model}"))
}

pub fn constant_time_bearer_check(token: &str, expected: &str) -> bool {
    let t = token.trim().as_bytes();
    let e = expected.trim().as_bytes();
    if t.is_empty() || e.is_empty() || t.len() != e.len() {
        return false;
    }
    bool::from(t.ct_eq(e))
}

fn is_allowed_mesh_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_link_local()
                || v4.is_multicast()
                || v4.is_unspecified()
                || v4 == Ipv4Addr::new(100, 100, 100, 200)
            {
                return false;
            }
            let o = v4.octets();
            // 127.0.0.0/8
            if o[0] == 127 {
                return true;
            }
            // 100.64.0.0/10 (Tailscale / CGNAT)
            if o[0] == 100 && (o[1] & 0b1100_0000) == 64 {
                return true;
            }
            // 10.77.0.0/16 (ce-net private mesh)
            if o[0] == 10 && o[1] == 77 {
                return true;
            }
            false
        }
        IpAddr::V6(v6) => {
            if v6.is_multicast() || v6.is_unspecified() {
                return false;
            }
            // Reject link-local fe80::/10
            let seg0 = v6.segments()[0];
            if (seg0 & 0xffc0) == 0xfe80 {
                return false;
            }
            v6 == Ipv6Addr::LOCALHOST
        }
    }
}

/// Strictly validate and canonicalize a worker base_url (1:1 parity with `foreman_llm_bridge.validate_worker_base_url`).
pub fn validate_worker_base_url(
    raw_url: &str,
    backend_kind: &str,
    allowed_ports: Option<&[u16]>,
    allowed_hosts: Option<&[String]>,
) -> Result<(String, u16), String> {
    let cleaned = raw_url.trim();
    if cleaned.is_empty() || cleaned.chars().any(|c| c.is_whitespace() || (c as u32) < 32) {
        return Err("base_url contains whitespace or control characters".into());
    }
    let (scheme, after_scheme) = cleaned
        .split_once("://")
        .ok_or_else(|| "base_url scheme must be http or https".to_string())?;
    let scheme_l = scheme.to_ascii_lowercase();
    if scheme_l != "http" && scheme_l != "https" {
        return Err("base_url scheme must be http or https".into());
    }
    if after_scheme.contains('?') || after_scheme.contains('#') {
        return Err("base_url must have empty path, query, and fragment".into());
    }
    let (authority, path) = match after_scheme.find('/') {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, ""),
    };
    if !path.is_empty() && path != "/" {
        return Err("base_url must have empty path, query, and fragment".into());
    }
    if authority.contains('@') {
        return Err("base_url must not contain credentials".into());
    }
    if authority.is_empty() {
        return Err("base_url missing hostname".into());
    }

    let (host_raw, port_opt): (&str, Option<u16>) = if let Some(rest) = authority.strip_prefix('[') {
        let close = rest
            .find(']')
            .ok_or_else(|| "malformed IPv6 bracket in base_url".to_string())?;
        let host = &rest[..close];
        let tail = &rest[close + 1..];
        let p = if tail.is_empty() {
            None
        } else if let Some(ps) = tail.strip_prefix(':') {
            let parsed: u16 = ps
                .parse()
                .map_err(|_| format!("Invalid port in base_url: {ps}"))?;
            if parsed == 0 {
                return Err("base_url port out of range".into());
            }
            Some(parsed)
        } else {
            return Err("invalid authority after IPv6 host".into());
        };
        (host, p)
    } else if let Some((h, ps)) = authority.rsplit_once(':') {
        if h.contains(':') {
            return Err("unbracketed IPv6 address".into());
        }
        let parsed: u16 = ps
            .parse()
            .map_err(|_| format!("Invalid port in base_url: {ps}"))?;
        if parsed == 0 {
            return Err("base_url port out of range".into());
        }
        (h, Some(parsed))
    } else {
        (authority, None)
    };

    if host_raw.is_empty() {
        return Err("base_url missing hostname".into());
    }
    let port = port_opt.unwrap_or(if scheme_l == "https" { 443 } else { 80 });
    let allow_ports = allowed_ports.unwrap_or(DEFAULT_ALLOWED_WORKER_PORTS);
    if !allow_ports.contains(&port) {
        return Err(format!("Worker port {port} is not in allowlisted worker ports"));
    }

    let host_lower = host_raw.to_ascii_lowercase();
    let explicit: HashSet<String> = allowed_hosts
        .unwrap_or(&[])
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    let mut host_allowed = explicit.contains(&host_lower);
    if !host_allowed {
        if host_lower == "localhost" {
            host_allowed = true;
        } else {
            let ip: IpAddr = host_lower
                .parse()
                .map_err(|_| format!("Unallowlisted worker hostname: {host_raw}"))?;
            // Reject IPv4-mapped IPv6 addresses explicitly
            if let IpAddr::V6(v6) = ip {
                if v6.to_ipv4_mapped().is_some() {
                    return Err(format!("Disallowed IP address for worker: {host_raw}"));
                }
            }
            // Reject non-canonical numeric IPv4 (already prevented by strict IpAddr::parse)
            if let IpAddr::V4(v4) = ip {
                let _ = Ipv4Addr::from(v4);
            }
            if !is_allowed_mesh_ip(ip) {
                return Err(format!(
                    "Worker host {host_raw} is outside allowlisted loopback/mesh networks"
                ));
            }
            host_allowed = true;
        }
    }
    if !host_allowed {
        return Err(format!(
            "Worker host {host_raw} is outside allowlisted loopback/mesh networks"
        ));
    }
    if port == 8081 && backend_kind != "ce-pod-node-ring" {
        return Err(
            "Port 8081 is reserved for ce-pod-node-ring and cannot claim another backend_kind"
                .into(),
        );
    }
    let host_fmt = if host_lower.contains(':') {
        format!("[{host_lower}]")
    } else {
        host_lower
    };
    Ok((format!("{scheme_l}://{host_fmt}:{port}"), port))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerNode {
    pub node_id: String,
    pub base_url: String,
    pub ram_gb: f64,
    pub cores: u32,
    pub models: Vec<String>,
    pub backend_kind: String,
    pub ring_probe_only: bool,
    pub last_seen: f64,
    pub healthy: bool,
    pub consecutive_errors: u32,
}

fn round2(x: f64) -> f64 {
    let r = (x * 100.0).round() / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

fn round1(x: f64) -> f64 {
    let r = (x * 10.0).round() / 10.0;
    if r == 0.0 { 0.0 } else { r }
}

/// 1:1 parity with `foreman_llm_bridge.plan_qwen4_fleet`.
pub fn plan_qwen4_fleet(workers: &[Value]) -> Value {
    struct FleetCatalogEntry {
        id: &'static str,
        name: &'static str,
        mode: &'static str,
        ram_gb_per_copy: Option<f64>,
        ram_gb_total: Option<f64>,
        stages: Option<usize>,
        min_laptops: usize,
        notes: &'static str,
    }

    const CATALOG: &[FleetCatalogEntry] = &[
        FleetCatalogEntry {
            id: "smollm2-1.7b-q4",
            name: "SmolLM2-1.7B Q4_0 (Whole-Copy Per Laptop)",
            mode: "whole-copy-replicated",
            ram_gb_per_copy: Some(1.4),
            ram_gb_total: None,
            stages: None,
            min_laptops: 1,
            notes: "Fits 4GB laptops offline; zero cross-laptop failure domain.",
        },
        FleetCatalogEntry {
            id: "qwen4-4b-q4",
            name: "Qwen4-4B / Qwen2.5-Coder-7B Q4_K_M (Whole-Copy Per 8GB Laptop)",
            mode: "whole-copy-replicated",
            ram_gb_per_copy: Some(4.8),
            ram_gb_total: None,
            stages: None,
            min_laptops: 1,
            notes: "High-quality coding + Swahili/English local assistant replicated per 8GB+ laptop.",
        },
        FleetCatalogEntry {
            id: "qwen4-30b-a3b-q4",
            name: "Qwen4 / Qwen3-30B-A3B MoE (3B active, Pipeline/Replicated)",
            mode: "pipeline-parallel-redundant",
            ram_gb_per_copy: None,
            ram_gb_total: Some(22.0),
            stages: Some(3),
            min_laptops: 4,
            notes: "Fast CPU MoE across 4+ 8GB laptops with N+1 stage failover.",
        },
        FleetCatalogEntry {
            id: "qwen4-235b-a22b-q4",
            name: "Qwen4 / Qwen3-235B-A22B MoE (22B active, 24+ Laptop Ring)",
            mode: "pipeline-parallel-redundant",
            ram_gb_per_copy: None,
            ram_gb_total: Some(164.0),
            stages: Some(12),
            min_laptops: 24,
            notes: "Frontier reasoning & engineering across 24-50 refurbished 16GB laptops.",
        },
    ];

    let mut healthy_ids: Vec<&str> = Vec::with_capacity(workers.len());
    let mut sum_ram = 0.0f64;
    let mut min_ram = f64::INFINITY;
    let mut total_cores: i64 = 0;

    for w in workers {
        let thermally_admitted = w
            .get("admit_compute")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
            && !w
                .get("thermal_paused")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            && !w
                .get("battery_conserve_active")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        if w.get("healthy").and_then(|v| v.as_bool()).unwrap_or(false) && thermally_admitted {
            healthy_ids.push(w.get("node_id").and_then(|v| v.as_str()).unwrap_or(""));
            let r = w.get("ram_gb").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let r = if r.is_finite() && r > 0.0 { r } else { 0.0 };
            sum_ram += r;
            if r < min_ram {
                min_ram = r;
            }
            total_cores = total_cores
                .saturating_add(w.get("cores").and_then(|x| x.as_i64()).unwrap_or(0).max(0));
        }
    }

    let count = healthy_ids.len();
    let total_ram_gb = round2(sum_ram);
    let min_ram_gb = if count == 0 { 0.0 } else { round2(min_ram) };

    let mut chosen = &CATALOG[0];
    for entry in CATALOG.iter().rev() {
        if count >= entry.min_laptops {
            if entry.mode == "whole-copy-replicated" {
                if min_ram_gb >= entry.ram_gb_per_copy.unwrap_or(0.0) {
                    chosen = entry;
                    break;
                }
            } else if total_ram_gb >= entry.ram_gb_total.unwrap_or(0.0) * 1.25 {
                chosen = entry;
                break;
            }
        }
    }

    let recommended = if chosen.mode == "whole-copy-replicated" {
        json!({
            "id": chosen.id,
            "name": chosen.name,
            "mode": chosen.mode,
            "ram_gb_per_copy": chosen.ram_gb_per_copy.unwrap_or(0.0),
            "min_laptops": chosen.min_laptops,
            "notes": chosen.notes,
        })
    } else {
        json!({
            "id": chosen.id,
            "name": chosen.name,
            "mode": chosen.mode,
            "ram_gb_total": chosen.ram_gb_total.unwrap_or(0.0),
            "stages": chosen.stages.unwrap_or(1),
            "min_laptops": chosen.min_laptops,
            "notes": chosen.notes,
        })
    };

    let stages_plan: Vec<Value> = if chosen.mode == "pipeline-parallel-redundant" && count > 0 {
        let n_stages = chosen.stages.unwrap_or(1).min(count);
        let mut buckets: Vec<Vec<&str>> = vec![Vec::new(); n_stages];
        for (i, id) in healthy_ids.iter().enumerate() {
            buckets[i % n_stages].push(*id);
        }
        buckets
            .into_iter()
            .enumerate()
            .map(|(s, assigned)| {
                let redundant = assigned.len() >= 2;
                json!({"stage": s, "workers": assigned, "redundant": redundant})
            })
            .collect()
    } else {
        vec![json!({"stage": 0, "mode": "whole-copy", "workers": healthy_ids})]
    };

    let rec_name = chosen.name;
    json!({
        "healthy_laptops": count,
        "total_ram_gb": total_ram_gb,
        "total_cores": total_cores,
        "min_laptop_ram_gb": min_ram_gb,
        "recommended_model": recommended,
        "stages": stages_plan,
        "kenya_technician_summary": {
            "en": format!(
                "{count} healthy laptop(s), {total_ram_gb:.1} GB RAM, {total_cores} CPU threads. Recommended: {rec_name}."
            ),
            "sw": format!(
                "Kompyuta {count} ziko tayari, RAM {total_ram_gb:.1} GB, nyuzi {total_cores}. Modeli inayopendekezwa: {rec_name}."
            ),
        }
    })
}

/// 1:1 parity with `cluster_llm.plan_datacenter`.
pub fn plan_datacenter(laptop_count: i64, ram_per_laptop_gb: f64, cores_per_laptop: i64) -> Value {
    let laptop_count = laptop_count.max(1);
    let cores_per_laptop = cores_per_laptop.max(0);
    let ram_per_laptop_gb = if ram_per_laptop_gb.is_finite() {
        ram_per_laptop_gb.max(2.0)
    } else {
        16.0
    };
    let usable_per_node = ram_per_laptop_gb * 0.78;
    let total_ram_gb = round1(laptop_count as f64 * ram_per_laptop_gb);
    let usable_ram_gb = round1(laptop_count as f64 * usable_per_node);
    let total_cores = laptop_count.saturating_mul(cores_per_laptop);
    let power_kw = round2((laptop_count as f64 * 22.0) / 1000.0);

    let catalog = vec![
        ("deepseek-r1-671b-q4", "DeepSeek-R1 / V3 671B (MoE · 37B active)", 671, 37, "Q4_K_M", 385.0, 35.0, 440.0, 61, "llama.cpp-rpc / ktransformers / ALICE-Pipeline"),
        ("deepseek-r1-671b-iq2", "DeepSeek-R1 671B Dynamic IQ2_XXS (MoE · 37B active)", 671, 37, "IQ2_XXS", 225.0, 25.0, 270.0, 61, "llama.cpp-rpc / ALICE-Pipeline"),
        ("llama-4-maverick-400b-q4", "Llama-4-Maverick 400B (MoE · 17B active)", 400, 17, "Q4_K_M", 230.0, 24.0, 270.0, 48, "llama.cpp-rpc / ALICE-Pipeline"),
        ("qwen3-235b-a22b-q4", "Qwen3-235B-A22B (MoE · 22B active)", 235, 22, "Q4_K_M", 136.0, 16.0, 164.0, 94, "llama.cpp-rpc / ALICE-Pipeline"),
        ("llama-4-scout-109b-q4", "Llama-4-Scout 109B (MoE · 17B active)", 109, 17, "Q4_K_M", 64.0, 12.0, 84.0, 48, "llama.cpp-rpc / ALICE-Pipeline"),
        ("qwen3-30b-a3b-q4", "Qwen3-30B-A3B (MoE · 3B active)", 30, 3, "Q4_K_M", 18.0, 4.0, 24.0, 48, "llama.cpp / ollama / ALICE-Pipeline"),
        ("qwen2.5-coder-7b-q4", "Qwen2.5-Coder-7B / Llama-3.2-3B (Edge Local)", 7, 7, "Q4_K_M", 4.7, 1.3, 6.0, 28, "llama.cpp / ollama"),
    ];

    let mut chosen = *catalog.last().unwrap();
    for m in &catalog {
        if usable_ram_gb >= m.7 {
            chosen = *m;
            break;
        }
    }
    let nodes_per_ring = ((chosen.7 / usable_per_node).ceil() as i64).max(1);
    let parallel_rings = (laptop_count / nodes_per_ring).max(1);
    let active_bytes_gb = chosen.3 as f64 * if chosen.4.contains("IQ2") { 0.30 } else { 0.56 };
    let eff_bw_gbs = (nodes_per_ring.min(32) as f64) * 22.0 * 0.55;
    let compute_s_per_tok = active_bytes_gb / eff_bw_gbs.max(1.0);
    let net_s_per_tok = (nodes_per_ring.min(32) as f64) * 0.0006;
    let tok_per_s_single_ring = round1(1.0 / (compute_s_per_tok + net_s_per_tok).max(0.015));
    let aggregate_tok_per_s = round1(tok_per_s_single_ring * parallel_rings as f64);
    let edge_agent_slots = ((usable_ram_gb / 6.0).floor() as i64).max(1);
    let diloco_trainable = if laptop_count >= 5000 {
        "14B–32B Sovereign Open-Weights MoE (ALICE DiLoCo H=50 + INT8 outer sync)"
    } else if laptop_count >= 500 {
        "7B–14B Sovereign Reasoning/Swahili/Code Model (ALICE DiLoCo)"
    } else if laptop_count >= 50 {
        "1.5B–3B Specialist Cortices + Continuous LoRA/GRPO Fine-Tuning (ALICE DiLoCo)"
    } else {
        "0.5B–1.5B Specialist LoRA & Verification Adapters (ALICE-Lab)"
    };
    let topo = if laptop_count >= 40 {
        "10GbE Spine + 1GbE ToR Switches (48-port PoE/Gigabit per rack of 40 laptops, vertical slotted chassis, 22W/node)"
    } else {
        "Single 24/48-port Gigabit Switch + PXE Boot Server + Battery-Backed UPS (built-in laptop batteries = free UPS!)"
    };

    json!({
        "laptop_count": laptop_count,
        "ram_per_laptop_gb": ram_per_laptop_gb,
        "total_ram_gb": total_ram_gb,
        "usable_ram_gb": usable_ram_gb,
        "total_cpu_cores": total_cores,
        "estimated_power_kw": power_kw,
        "biggest_runnable_llm": {
            "id": chosen.0,
            "name": chosen.1,
            "total_params_b": chosen.2,
            "active_params_b": chosen.3,
            "quant": chosen.4,
            "weights_gb": chosen.5,
            "kv_overhead_gb": chosen.6,
            "min_ram_gb": chosen.7,
            "layers": chosen.8,
            "engine": chosen.9,
        },
        "nodes_per_ring": nodes_per_ring,
        "parallel_rings": parallel_rings,
        "est_tok_s_per_ring": tok_per_s_single_ring,
        "est_aggregate_tok_s": aggregate_tok_per_s,
        "concurrent_7b_agent_slots": edge_agent_slots,
        "alice_diloco_training_tier": diloco_trainable,
        "recommended_topology": topo,
    })
}

/// CE-DISC-1 Ed25519-signed `ShardNodeCapability` beacon (UDP multicast `239.77.67.69:47769`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShardNodeCapability {
    pub schema: String,
    pub node_id: String,
    pub ce_uri: String,
    pub capabilities: Vec<String>,
    pub models: Vec<String>,
    pub ram_mb: u64,
    pub vram_mb: u64,
    pub cores: u32,
    pub ts_epoch_s: u64,
    pub ttl_s: u64,
    pub sig_hex: String,
}

impl ShardNodeCapability {
    fn canonical_signing_bytes(&self) -> Vec<u8> {
        let mut caps = self.capabilities.clone();
        caps.sort();
        let mut models = self.models.clone();
        models.sort();
        // Structured JSON array prevents delimiter injection across capabilities/models fields.
        let payload = serde_json::to_vec(&json!([
            self.schema,
            self.node_id,
            self.ce_uri,
            caps,
            models,
            self.ram_mb,
            self.vram_mb,
            self.cores,
            self.ts_epoch_s,
            self.ttl_s,
        ]))
        .unwrap_or_default();
        let mut buf = Vec::with_capacity(CE_DISC1_BEACON_DOMAIN.len() + payload.len());
        buf.extend_from_slice(CE_DISC1_BEACON_DOMAIN);
        buf.extend_from_slice(&payload);
        buf
    }

    pub fn sign_new(
        seed: [u8; 32],
        ce_uri: &str,
        capabilities: Vec<String>,
        models: Vec<String>,
        ram_mb: u64,
        vram_mb: u64,
        cores: u32,
        ttl_s: u64,
    ) -> Result<Self, String> {
        let canon_uri = normalize_ce_llm_uri(ce_uri)?;
        let sk = SigningKey::from_bytes(&seed);
        let node_id = hex::encode(sk.verifying_key().to_bytes());
        let mut cap = Self {
            schema: "ce.disc.1/shard-node-capability".into(),
            node_id,
            ce_uri: canon_uri,
            capabilities,
            models,
            ram_mb,
            vram_mb,
            cores,
            ts_epoch_s: now_epoch_u64(),
            ttl_s: ttl_s.clamp(10, 3600),
            sig_hex: String::new(),
        };
        let msg = cap.canonical_signing_bytes();
        cap.sig_hex = hex::encode(sk.sign(&msg).to_bytes());
        Ok(cap)
    }

    pub fn verify(&self, now_s: u64) -> Result<(), String> {
        if self.schema != "ce.disc.1/shard-node-capability" {
            return Err("invalid CE-DISC-1 schema".into());
        }
        let canon = normalize_ce_llm_uri(&self.ce_uri)?;
        if self.ce_uri != canon {
            return Err("beacon ce_uri must be canonical ce://llm/<model>".into());
        }
        if !(10..=3600).contains(&self.ttl_s) {
            return Err("beacon ttl_s out of range [10, 3600]".into());
        }
        if now_s > self.ts_epoch_s.saturating_add(self.ttl_s) {
            return Err("beacon expired".into());
        }
        if self.ts_epoch_s > now_s.saturating_add(60) {
            return Err("beacon timestamp too far in the future".into());
        }
        if self.node_id.len() != 64
            || !self
                .node_id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err("node_id must be 64 lowercase hex chars".into());
        }
        if self.sig_hex.len() != 128
            || !self
                .sig_hex
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err("sig_hex must be 128 lowercase hex chars".into());
        }
        let pk_bytes = hex::decode(&self.node_id).map_err(|_| "invalid node_id hex")?;
        let pk_arr: [u8; 32] = pk_bytes
            .try_into()
            .map_err(|_| "node_id must be 32 bytes")?;
        let sig_bytes = hex::decode(&self.sig_hex).map_err(|_| "invalid sig_hex")?;
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| "signature must be 64 bytes")?;
        let vk = VerifyingKey::from_bytes(&pk_arr).map_err(|_| "invalid Ed25519 pubkey")?;
        let sig = Signature::from_bytes(&sig_arr);
        let msg = self.canonical_signing_bytes();
        vk.verify_strict(&msg, &sig)
            .map_err(|_| "Ed25519 beacon signature verification failed".to_string())
    }
}

struct RegistryInner {
    workers: HashMap<String, WorkerNode>,
    rr_index: usize,
    requests_served: u64,
    failovers: u64,
}

pub struct ClusterLLMState {
    bearer_secret: Option<String>,
    allowed_ports: Vec<u16>,
    allowed_hosts: Vec<String>,
    inner: Mutex<RegistryInner>,
}

impl ClusterLLMState {
    pub fn new(
        bearer_secret: Option<String>,
        allowed_ports: Option<Vec<u16>>,
        allowed_hosts: Option<Vec<String>>,
    ) -> Self {
        Self {
            bearer_secret: bearer_secret.filter(|s| !s.trim().is_empty()),
            allowed_ports: allowed_ports.unwrap_or_else(|| DEFAULT_ALLOWED_WORKER_PORTS.to_vec()),
            allowed_hosts: allowed_hosts.unwrap_or_default(),
            inner: Mutex::new(RegistryInner {
                workers: HashMap::new(),
                rr_index: 0,
                requests_served: 0,
                failovers: 0,
            }),
        }
    }

    pub fn register_worker(
        &self,
        payload: &Value,
        bearer_token: Option<&str>,
    ) -> Result<WorkerNode, (u16, String)> {
        // Fail closed if no secret configured or token mismatch
        let Some(expected) = &self.bearer_secret else {
            return Err((403, "Unauthorized worker registration".into()));
        };
        if !bearer_token.is_some_and(|t| constant_time_bearer_check(t, expected)) {
            return Err((403, "Unauthorized worker registration".into()));
        }

        let node_id = payload
            .get("node_id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .unwrap_or("");
        if node_id.is_empty()
            || node_id.len() > 128
            || node_id.chars().any(|c| c.is_whitespace() || (c as u32) < 32)
        {
            return Err((400, "Invalid node_id".into()));
        }
        let backend_kind = payload
            .get("backend_kind")
            .and_then(|v| v.as_str())
            .unwrap_or("llama-server");
        if !ALLOWED_BACKEND_KINDS.contains(&backend_kind) {
            return Err((400, format!("Unsupported backend_kind: {backend_kind}")));
        }
        let base_url_raw = payload.get("base_url").and_then(|v| v.as_str()).unwrap_or("");
        let (canonical_url, port) = validate_worker_base_url(
            base_url_raw,
            backend_kind,
            Some(&self.allowed_ports),
            if self.allowed_hosts.is_empty() {
                None
            } else {
                Some(&self.allowed_hosts)
            },
        )
        .map_err(|e| (400, e))?;

        let is_ring_probe = backend_kind == "ce-pod-node-ring" || port == 8081;
        if is_ring_probe && payload.get("ring_probe_only") == Some(&Value::Bool(false)) {
            return Err((
                400,
                "Cannot override ring_probe_only=false for ce-pod-node-ring / port 8081".into(),
            ));
        }
        let ram_gb = match payload.get("ram_gb") {
            None => 8.0,
            Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
            Some(_) => return Err((400, "ram_gb must be a finite positive number".into())),
        };
        if !ram_gb.is_finite() || ram_gb <= 0.0 || ram_gb > 16384.0 {
            return Err((400, "ram_gb must be finite and in (0, 16384]".into()));
        }
        let cores = match payload.get("cores") {
            None => 4u32,
            Some(Value::Number(n)) => {
                let c = n.as_i64().unwrap_or(-1);
                if c <= 0 || c > 4096 {
                    return Err((400, "cores must be in [1, 4096]".into()));
                }
                c as u32
            }
            Some(_) => return Err((400, "cores must be a positive integer".into())),
        };
        let models: Vec<String> = match payload.get("models") {
            None => vec!["qwen4-4b-q4".into()],
            Some(Value::Array(arr)) if !arr.is_empty() && arr.len() <= 64 => {
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    let Some(s) = item.as_str() else {
                        return Err((400, "models must be non-empty strings".into()));
                    };
                    let t = s.trim();
                    if t.is_empty() || t.len() > 128 {
                        return Err((400, "models must be non-empty strings".into()));
                    }
                    out.push(t.to_string());
                }
                out
            }
            Some(_) => {
                return Err((
                    400,
                    "models must be a non-empty list of valid model ID strings".into(),
                ))
            }
        };

        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !g.workers.contains_key(node_id) && g.workers.len() >= MAX_WORKERS {
            return Err((400, "Worker registry full".into()));
        }
        let row = WorkerNode {
            node_id: node_id.to_string(),
            base_url: canonical_url,
            ram_gb,
            cores,
            models,
            backend_kind: backend_kind.to_string(),
            ring_probe_only: is_ring_probe,
            last_seen: now_epoch_f64(),
            healthy: true,
            consecutive_errors: 0,
        };
        g.workers.insert(node_id.to_string(), row.clone());
        Ok(row)
    }

    pub fn select_failover_order(&self, requested_model: Option<&str>) -> Vec<WorkerNode> {
        let now = now_epoch_f64();
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut healthy: Vec<WorkerNode> = g
            .workers
            .values_mut()
            .filter_map(|w| {
                let alive = (now - w.last_seen) <= HEARTBEAT_TTL_S && w.consecutive_errors < 3;
                w.healthy = alive;
                if alive { Some(w.clone()) } else { None }
            })
            .collect();
        healthy.sort_by(|a, b| a.node_id.cmp(&b.node_id));
        if healthy.is_empty() {
            return vec![];
        }
        let start = g.rr_index % healthy.len();
        g.rr_index = g.rr_index.wrapping_add(1);
        healthy.rotate_left(start);
        if let Some(m) = requested_model {
            if !m.is_empty() {
                let mut pref = Vec::new();
                let mut rest = Vec::new();
                for w in healthy {
                    if w.models.iter().any(|x| x == m) {
                        pref.push(w);
                    } else {
                        rest.push(w);
                    }
                }
                pref.extend(rest);
                return pref;
            }
        }
        healthy
    }

    pub fn record_outcome(&self, node_id: &str, ok: bool, failover_used: bool) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if ok {
            g.requests_served += 1;
            if failover_used {
                g.failovers += 1;
            }
            if let Some(w) = g.workers.get_mut(node_id) {
                w.consecutive_errors = 0;
                w.last_seen = now_epoch_f64();
            }
        } else if let Some(w) = g.workers.get_mut(node_id) {
            w.consecutive_errors += 1;
        }
    }
}

// ============================================================================
// LTG-03: CUDA / Vulkan / ROCm / Metal Discrete GPU & VRAM Offload +
//         ggml-rpc Distributed Pooling + Canonical CE-DISC-1 Discovery
// ============================================================================

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum GpuBackend {
    Cpu,
    Vulkan,
    Metal,
    Rocm,
    Cuda,
}

impl GpuBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            GpuBackend::Cuda => "cuda",
            GpuBackend::Rocm => "rocm",
            GpuBackend::Metal => "metal",
            GpuBackend::Vulkan => "vulkan",
            GpuBackend::Cpu => "cpu",
        }
    }

    pub fn from_label(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cuda" | "nvidia" => GpuBackend::Cuda,
            "rocm" | "hip" | "amd" => GpuBackend::Rocm,
            "metal" | "apple" => GpuBackend::Metal,
            "vulkan" | "vk" | "ce-vgpu" => GpuBackend::Vulkan,
            _ => GpuBackend::Cpu,
        }
    }

    pub fn priority_rank(&self) -> u8 {
        match self {
            GpuBackend::Cuda => 5,
            GpuBackend::Rocm => 4,
            GpuBackend::Metal => 3,
            GpuBackend::Vulkan => 2,
            GpuBackend::Cpu => 1,
        }
    }

    /// Conservative effective memory bandwidth in GB/s used for offload throughput planning.
    pub fn default_bandwidth_gbs(&self) -> f64 {
        match self {
            GpuBackend::Cuda => 360.0,
            GpuBackend::Rocm => 300.0,
            GpuBackend::Metal => 180.0,
            GpuBackend::Vulkan => 140.0,
            GpuBackend::Cpu => 22.0,
        }
    }

    pub fn is_gpu(&self) -> bool {
        !matches!(self, GpuBackend::Cpu)
    }

    /// Relative scheduling weight when splitting tensors across heterogeneous GPU + CPU laptops.
    pub fn split_weight_multiplier(&self) -> f64 {
        match self {
            GpuBackend::Cuda => 4.5,
            GpuBackend::Rocm => 4.0,
            GpuBackend::Metal => 3.0,
            GpuBackend::Vulkan => 2.5,
            GpuBackend::Cpu => 1.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GpuDeviceInfo {
    pub index: u32,
    pub name: String,
    pub backend: GpuBackend,
    pub vram_total_mb: u64,
    pub vram_free_mb: u64,
    pub discrete: bool,
    pub llama_device_arg: String,
    pub estimated_bw_gbs: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostAccelProfile {
    pub node_name: String,
    pub arch: String,
    pub cpu_cores: u32,
    pub ram_total_mb: u64,
    pub ram_free_mb: u64,
    pub best_backend: GpuBackend,
    pub gpus: Vec<GpuDeviceInfo>,
    pub total_vram_mb: u64,
    pub free_vram_mb: u64,
    pub cuda_available: bool,
    pub vulkan_available: bool,
    pub rocm_available: bool,
    pub metal_available: bool,
    pub vgpu_icd_present: bool,
    pub llama_server_bin: Option<String>,
    pub ggml_rpc_server_bin: Option<String>,
}

fn run_bounded_cmd(program: &str, args: &[&str], timeout_ms: u64) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout_pipe = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.take(256 * 1024).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(100));
    let out_bytes = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(b) => b,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            // Detach reader thread on timeout so inherited grandchild pipe FDs cannot hang caller.
            drop(reader);
            return None;
        }
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    drop(reader);
                    return None;
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                drop(reader);
                return None;
            }
        }
    };
    let _ = reader.join();
    if status.success() {
        Some(String::from_utf8_lossy(&out_bytes).into_owned())
    } else {
        None
    }
}

fn read_host_meminfo_mb() -> (u64, u64) {
    #[cfg(target_os = "macos")]
    {
        let total_b: u64 = run_bounded_cmd("sysctl", &["-n", "hw.memsize"], 1000)
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let total_mb = total_b / (1024 * 1024);
        // Conservative free unified-memory estimate on macOS when vm_stat isn't parsed.
        return (total_mb, (total_mb.saturating_mul(70)) / 100);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let Ok(txt) = fs::read_to_string("/proc/meminfo") else {
            return (0, 0);
        };
        let mut total_kb = 0u64;
        let mut avail_kb = 0u64;
        for line in txt.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                avail_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            }
        }
        (total_kb / 1024, avail_kb / 1024)
    }
}

/// Parse `nvidia-smi --query-gpu=index,name,memory.total,memory.free --format=csv,noheader,nounits`.
pub fn parse_nvidia_smi_csv(csv: &str) -> Vec<GpuDeviceInfo> {
    let mut out = Vec::new();
    for line in csv.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split(',').map(|s| s.trim()).collect();
        if cols.len() < 4 {
            continue;
        }
        let Ok(index) = cols[0].parse::<u32>() else {
            continue;
        };
        let name = cols[1].to_string();
        let vram_total_mb = cols[2].parse::<u64>().unwrap_or(0);
        let vram_free_mb = cols[3].parse::<u64>().unwrap_or(0).min(vram_total_mb);
        if name.is_empty() || vram_total_mb == 0 {
            continue;
        }
        out.push(GpuDeviceInfo {
            index,
            name,
            backend: GpuBackend::Cuda,
            vram_total_mb,
            vram_free_mb,
            discrete: true,
            llama_device_arg: format!("CUDA{index}"),
            estimated_bw_gbs: GpuBackend::Cuda.default_bandwidth_gbs(),
        });
    }
    out
}

/// Parse `vulkaninfo --summary` text output for discrete/integrated Vulkan GPU names.
/// Handles `deviceType` appearing either before or after `deviceName` within each `GPU<n>:` block,
/// and filters out CPU/software rasterizers (`PHYSICAL_DEVICE_TYPE_CPU`, `llvmpipe`, `lavapipe`, `swiftshader`).
pub fn parse_vulkaninfo_summary(summary: &str) -> Vec<(String, bool)> {
    let mut devices = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_discrete = false;
    let mut cur_is_cpu = false;
    let flush = |devices: &mut Vec<(String, bool)>,
                 cur_name: &mut Option<String>,
                 cur_discrete: &mut bool,
                 cur_is_cpu: &mut bool| {
        if let Some(name) = cur_name.take() {
            if !*cur_is_cpu {
                devices.push((name, *cur_discrete));
            }
        }
        *cur_discrete = false;
        *cur_is_cpu = false;
    };
    for line in summary.lines() {
        let t = line.trim();
        if t.starts_with("GPU") && t.ends_with(':') {
            flush(&mut devices, &mut cur_name, &mut cur_discrete, &mut cur_is_cpu);
        } else if let Some(rest) = t.strip_prefix("deviceName") {
            if cur_name.is_some() {
                flush(&mut devices, &mut cur_name, &mut cur_discrete, &mut cur_is_cpu);
            }
            if let Some((_, val)) = rest.split_once('=') {
                let n = val.trim().to_string();
                let n_lc = n.to_ascii_lowercase();
                if !n.is_empty()
                    && !n_lc.contains("llvmpipe")
                    && !n_lc.contains("lavapipe")
                    && !n_lc.contains("swiftshader")
                {
                    cur_name = Some(n);
                }
            }
        } else if t.starts_with("deviceType") {
            if t.contains("DISCRETE_GPU") {
                cur_discrete = true;
            } else if t.contains("PHYSICAL_DEVICE_TYPE_CPU") {
                cur_is_cpu = true;
            }
        }
    }
    flush(&mut devices, &mut cur_name, &mut cur_discrete, &mut cur_is_cpu);
    devices
}

fn locate_llama_binary(name: &str) -> Option<String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("LLAMA_BIN_DIR") {
        if !dir.trim().is_empty() {
            candidates.push(PathBuf::from(dir).join(name));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(&home);
        candidates.push(h.join(".local/share/llama-qwen4-arm64").join(name));
        candidates.push(h.join(".local/share/llama-b13091").join(name));
        candidates.push(h.join(".local/bin").join(name));
    }
    candidates.push(PathBuf::from("/usr/local/bin").join(name));
    candidates.push(PathBuf::from("/usr/bin").join(name));
    for p in candidates {
        if p.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(md) = fs::metadata(&p) {
                    if md.permissions().mode() & 0o111 != 0 {
                        return Some(p.display().to_string());
                    }
                }
            }
            #[cfg(not(unix))]
            {
                return Some(p.display().to_string());
            }
        }
    }
    None
}

fn has_rocm_userspace() -> bool {
    Path::new("/opt/rocm/lib/libamdhip64.so").exists()
        || Path::new("/usr/lib/x86_64-linux-gnu/libamdhip64.so").exists()
        || Path::new("/usr/lib/aarch64-linux-gnu/libamdhip64.so").exists()
        || Path::new("/opt/rocm/bin/rocminfo").exists()
        || Path::new("/usr/bin/rocminfo").exists()
}

fn probe_drm_sysfs_gpus(existing_cuda_count: usize) -> (Vec<GpuDeviceInfo>, bool) {
    let mut out = Vec::new();
    let rocm_ready = Path::new("/dev/kfd").exists() && has_rocm_userspace();
    let mut rocm_present = rocm_ready;
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return (out, rocm_present);
    };
    let mut cards: Vec<(u32, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let name_s = fname.to_string_lossy();
        if let Some(num_s) = name_s.strip_prefix("card") {
            if !num_s.contains('-') {
                if let Ok(card_num) = num_s.parse::<u32>() {
                    cards.push((card_num, entry.path()));
                }
            }
        }
    }
    cards.sort_by_key(|(n, _)| *n);

    let mut rocm_idx = 0u32;
    let mut vk_idx = 0u32;
    for (_card_num, card_path) in cards {
        let dev_dir = card_path.join("device");
        let vendor = fs::read_to_string(dev_dir.join("vendor"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let device_id = fs::read_to_string(dev_dir.join("device"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let vram_total_b: u64 = fs::read_to_string(dev_dir.join("mem_info_vram_total"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let vram_used_b: u64 = fs::read_to_string(dev_dir.join("mem_info_vram_used"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);

        if vendor == "0x10de" && existing_cuda_count > 0 {
            continue; // Already inventoried via CUDA nvidia-smi
        }
        let (backend, label, discrete) = match vendor.as_str() {
            "0x1002" => {
                let b = if rocm_ready { GpuBackend::Rocm } else { GpuBackend::Vulkan };
                if b == GpuBackend::Rocm {
                    rocm_present = true;
                }
                (b, format!("AMD GPU {device_id}"), vram_total_b >= 2 * 1024 * 1024 * 1024)
            }
            "0x10de" => (GpuBackend::Vulkan, format!("NVIDIA GPU {device_id}"), true),
            "0x8086" => (
                GpuBackend::Vulkan,
                format!("Intel GPU {device_id}"),
                vram_total_b >= 4 * 1024 * 1024 * 1024,
            ),
            _ => continue,
        };
        let total_mb = vram_total_b / (1024 * 1024);
        let free_mb = vram_total_b.saturating_sub(vram_used_b) / (1024 * 1024);
        if total_mb > 0 {
            let (idx, dev_arg) = match backend {
                GpuBackend::Rocm => {
                    let i = rocm_idx;
                    rocm_idx += 1;
                    (i, format!("ROCm{i}"))
                }
                _ => {
                    let i = vk_idx;
                    vk_idx += 1;
                    (i, format!("Vulkan{i}"))
                }
            };
            out.push(GpuDeviceInfo {
                index: idx,
                name: label,
                backend,
                vram_total_mb: total_mb,
                vram_free_mb: free_mb,
                discrete,
                llama_device_arg: dev_arg,
                estimated_bw_gbs: backend.default_bandwidth_gbs(),
            });
        }
    }
    (out, rocm_present)
}

fn detect_vulkan_icd() -> (bool, bool) {
    let mut any_vk = false;
    let mut ce_vgpu = false;
    for dir in ["/usr/share/vulkan/icd.d", "/etc/vulkan/icd.d"] {
        if let Ok(rd) = fs::read_dir(dir) {
            for ent in rd.flatten() {
                let n = ent.file_name().to_string_lossy().to_ascii_lowercase();
                if n.ends_with(".json") {
                    if n.contains("ce_vgpu") || n.contains("ce-vgpu") {
                        ce_vgpu = true;
                        any_vk = true;
                    } else if !n.contains("lvp") {
                        any_vk = true;
                    }
                }
            }
        }
    }
    if let Ok(env_icd) = std::env::var("VK_ICD_FILENAMES") {
        if !env_icd.trim().is_empty() {
            any_vk = true;
            if env_icd.to_ascii_lowercase().contains("ce_vgpu") {
                ce_vgpu = true;
            }
        }
    }
    (any_vk, ce_vgpu)
}

/// Probe local hardware accelerators (CUDA, ROCm, Metal, Vulkan, CPU) and native llama.cpp / ggml-rpc binaries.
pub fn probe_local_accelerators() -> HostAccelProfile {
    let node_name = std::env::var("CE_NODE_NAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "ce-node".into());
    let arch = std::env::consts::ARCH.to_string();
    let cpu_cores = thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);
    let (ram_total_mb, ram_free_mb) = read_host_meminfo_mb();

    let mut gpus: Vec<GpuDeviceInfo> = Vec::new();

    // 1. CUDA probe via nvidia-smi (bounded timeout)
    if let Some(csv) = run_bounded_cmd(
        "nvidia-smi",
        &[
            "--query-gpu=index,name,memory.total,memory.free",
            "--format=csv,noheader,nounits",
        ],
        1500,
    ) {
        gpus.extend(parse_nvidia_smi_csv(&csv));
    }
    let cuda_count = gpus.len();

    // 2. DRM sysfs probe (AMD ROCm / Vulkan / Intel discrete)
    let (drm_gpus, rocm_present) = probe_drm_sysfs_gpus(cuda_count);
    gpus.extend(drm_gpus);

    // 3. Vulkan ICD + optional vulkaninfo probe
    let (vk_icd_any, vgpu_icd_present) = detect_vulkan_icd();
    let mut vulkan_available = vk_icd_any
        || gpus.iter().any(|g| g.backend == GpuBackend::Vulkan)
        || vgpu_icd_present;
    if gpus.is_empty() && vk_icd_any {
        if let Some(summary) = run_bounded_cmd("vulkaninfo", &["--summary"], 1500) {
            for (idx, (name, discrete)) in parse_vulkaninfo_summary(&summary).into_iter().enumerate() {
                vulkan_available = true;
                // Conservative Vulkan VRAM estimate when sysfs doesn't expose dedicated heap
                let est_mb = if discrete { 4096 } else { (ram_total_mb / 4).min(2048) };
                let free_mb = if discrete { 3584 } else { (ram_free_mb / 4).min(1536) };
                gpus.push(GpuDeviceInfo {
                    index: idx as u32,
                    name,
                    backend: GpuBackend::Vulkan,
                    vram_total_mb: est_mb,
                    vram_free_mb: free_mb,
                    discrete,
                    llama_device_arg: format!("Vulkan{idx}"),
                    estimated_bw_gbs: GpuBackend::Vulkan.default_bandwidth_gbs(),
                });
            }
        }
    }

    // 4. Apple Metal (unified memory) on macOS arm64
    let metal_available = cfg!(target_os = "macos") && cfg!(target_arch = "aarch64");
    if metal_available && gpus.is_empty() && ram_total_mb >= 4096 {
        let unified_total = (ram_total_mb * 3) / 4;
        let unified_free = (ram_free_mb * 3) / 4;
        gpus.push(GpuDeviceInfo {
            index: 0,
            name: "Apple Silicon Metal GPU".into(),
            backend: GpuBackend::Metal,
            vram_total_mb: unified_total,
            vram_free_mb: unified_free,
            discrete: false,
            llama_device_arg: "MTL0".into(),
            estimated_bw_gbs: GpuBackend::Metal.default_bandwidth_gbs(),
        });
    }

    let cuda_available = gpus.iter().any(|g| g.backend == GpuBackend::Cuda);
    let rocm_available = rocm_present || gpus.iter().any(|g| g.backend == GpuBackend::Rocm);
    let total_vram_mb = gpus.iter().fold(0u64, |a, g| a.saturating_add(g.vram_total_mb));
    let free_vram_mb = gpus.iter().fold(0u64, |a, g| a.saturating_add(g.vram_free_mb));
    let best_backend = gpus
        .iter()
        .map(|g| g.backend)
        .max_by_key(|b| b.priority_rank())
        .unwrap_or(GpuBackend::Cpu);

    HostAccelProfile {
        node_name,
        arch,
        cpu_cores,
        ram_total_mb,
        ram_free_mb,
        best_backend,
        gpus,
        total_vram_mb,
        free_vram_mb,
        cuda_available,
        vulkan_available,
        rocm_available,
        metal_available,
        vgpu_icd_present,
        llama_server_bin: locate_llama_binary("llama-server"),
        ggml_rpc_server_bin: locate_llama_binary("ggml-rpc-server"),
    }
}

/// Strictly validate a `ggml-rpc-server` bind or peer `host:port` endpoint.
/// NEVER permits `0.0.0.0`, `::`, public internet IPs, link-local (`169.254.x.x` / `fe80::`),
/// cloud metadata (`100.100.100.200`), or IPv4-mapped IPv6.
pub fn validate_rpc_addr(raw: &str, allow_ephemeral_port_zero: bool) -> Result<SocketAddr, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("rpc address empty or contains control/whitespace chars".into());
    }
    let addr: SocketAddr = trimmed
        .parse()
        .map_err(|_| format!("invalid host:port socket address: {trimmed}"))?;
    if !allow_ephemeral_port_zero && addr.port() == 0 {
        return Err("rpc peer port must be non-zero".into());
    }
    match addr.ip() {
        IpAddr::V4(v4) => {
            if v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_link_local()
                || v4 == Ipv4Addr::new(100, 100, 100, 200)
            {
                return Err(format!("forbidden ggml-rpc IPv4 address: {v4}"));
            }
            let o = v4.octets();
            let allowed = v4.is_loopback()
                || v4.is_private()
                || (o[0] == 100 && (o[1] & 0b1100_0000) == 64); // 100.64.0.0/10 ce-scale/CGNAT
            if !allowed {
                return Err(format!(
                    "ggml-rpc address {v4} is outside loopback/LAN/ce-scale mesh networks"
                ));
            }
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            if v6.is_unspecified()
                || v6.is_multicast()
                || v6.to_ipv4_mapped().is_some()
                || (segs[0] & 0xffc0) == 0xfe80
                || (segs[0] == 0xfd00 && segs[1] == 0x0ec2) // AWS EC2 IPv6 IMDS fd00:ec2::/32
            {
                return Err(format!("forbidden ggml-rpc IPv6 address: {v6}"));
            }
            let allowed = v6.is_loopback() || (segs[0] & 0xfe00) == 0xfc00; // ULA fc00::/7
            if !allowed {
                return Err(format!(
                    "ggml-rpc address {v6} is outside loopback/ULA mesh networks"
                ));
            }
        }
    }
    Ok(addr)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcProbeResult {
    pub addr: String,
    pub reachable: bool,
    pub rtt_ms: Option<f64>,
    pub error: Option<String>,
}

/// Validate a mesh-safe `ggml-rpc` peer address and probe live TCP reachability + RTT.
pub fn probe_rpc_peer(raw_addr: &str, timeout_ms: u64) -> RpcProbeResult {
    let addr = match validate_rpc_addr(raw_addr, false) {
        Ok(a) => a,
        Err(e) => {
            return RpcProbeResult {
                addr: raw_addr.to_string(),
                reachable: false,
                rtt_ms: None,
                error: Some(e),
            };
        }
    };
    let t0 = Instant::now();
    match TcpStream::connect_timeout(&addr, Duration::from_millis(timeout_ms.clamp(50, 10_000))) {
        Ok(stream) => {
            let rtt = round2(t0.elapsed().as_secs_f64() * 1000.0);
            drop(stream);
            RpcProbeResult {
                addr: addr.to_string(),
                reachable: true,
                rtt_ms: Some(rtt),
                error: None,
            }
        }
        Err(e) => RpcProbeResult {
            addr: addr.to_string(),
            reachable: false,
            rtt_ms: None,
            error: Some(e.to_string()),
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetGpuWorker {
    pub node_id: String,
    #[serde(default)]
    pub node_name: String,
    pub mesh_ip: String,
    #[serde(default)]
    pub rpc_port: u16,
    #[serde(default = "default_cpu_backend")]
    pub gpu_backend: String,
    #[serde(default)]
    pub gpu_name: String,
    #[serde(default)]
    pub vram_total_mb: u64,
    #[serde(default)]
    pub vram_free_mb: u64,
    pub ram_total_mb: u64,
    #[serde(default)]
    pub ram_free_mb: u64,
    #[serde(default = "default_cores")]
    pub cores: u32,
    #[serde(default = "default_rtt_ms")]
    pub rtt_ms: u16,
    #[serde(default = "default_true_bool")]
    pub healthy: bool,
    #[serde(default = "default_true_bool")]
    pub admit_compute: bool,
    #[serde(default)]
    pub thermal_paused: bool,
    #[serde(default)]
    pub models: Vec<String>,
}

fn default_cpu_backend() -> String {
    "cpu".into()
}
fn default_cores() -> u32 {
    4
}
fn default_rtt_ms() -> u16 {
    2
}
fn default_true_bool() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPoolSpec {
    pub id: String,
    pub name: String,
    pub ce_uri: String,
    pub active_params_b: f64,
    pub total_params_b: f64,
    pub quant: String,
    pub weights_mb: u64,
    pub kv_q8_mb: u64,
    pub layers: u32,
    pub is_moe: bool,
    pub min_total_mem_mb: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuRpcWorkerAssignment {
    pub node_id: String,
    pub node_name: String,
    pub role: String,
    pub backend: GpuBackend,
    pub vram_free_mb: u64,
    pub ram_free_mb: u64,
    pub tensor_split_weight: f64,
    pub rpc_endpoint: Option<String>,
    pub worker_argv: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TakeoverAssessment {
    pub local_est_tok_s: f64,
    pub cloud_baseline_tok_s: f64,
    pub speed_ratio_vs_cloud: f64,
    pub local_preferred: bool,
    pub can_overtake_cloud_bridge: bool,
    pub daily_cloud_usd_saved_per_user: f64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuRpcPoolPlan {
    pub model: ModelPoolSpec,
    pub coordinator_node_id: String,
    pub coordinator_backend: GpuBackend,
    pub healthy_nodes: usize,
    pub gpu_nodes: usize,
    pub pooled_vram_free_mb: u64,
    pub pooled_ram_free_mb: u64,
    pub pooled_effective_mb: u64,
    pub n_gpu_layers: u32,
    pub moe_cache_mib: u64,
    pub split_mode: String,
    pub tensor_split_csv: String,
    pub rpc_endpoints: Vec<String>,
    pub coordinator_argv: Vec<String>,
    pub assignments: Vec<GpuRpcWorkerAssignment>,
    pub rejected_nodes: Vec<String>,
    pub takeover: TakeoverAssessment,
}

fn gpu_model_catalog() -> Vec<ModelPoolSpec> {
    vec![
        ModelPoolSpec {
            id: "qwen4-235b-a22b-q4".into(),
            name: "Qwen4-235B-A22B MoE Q4_K_M (22B active)".into(),
            ce_uri: "ce://llm/qwen4-235b-a22b-q4".into(),
            active_params_b: 22.0,
            total_params_b: 235.0,
            quant: "Q4_K_M".into(),
            weights_mb: 139_264,
            kv_q8_mb: 8_192,
            layers: 94,
            is_moe: true,
            min_total_mem_mb: 155_648,
        },
        ModelPoolSpec {
            id: "qwen4-35b-a3b-q4".into(),
            name: "Qwen4-35B-A3B MoE Q4_K_M (3B active)".into(),
            ce_uri: "ce://llm/qwen4-35b-a3b-q4".into(),
            active_params_b: 3.0,
            total_params_b: 35.0,
            quant: "Q4_K_M".into(),
            weights_mb: 21_504,
            kv_q8_mb: 2_048,
            layers: 48,
            is_moe: true,
            min_total_mem_mb: 24_576,
        },
        ModelPoolSpec {
            id: "qwen4-35b-a3b-iq2".into(),
            name: "Qwen4-35B-A3B MoE IQ2_XXS (3B active)".into(),
            ce_uri: "ce://llm/qwen4-35b-a3b-iq2".into(),
            active_params_b: 3.0,
            total_params_b: 35.0,
            quant: "IQ2_XXS".into(),
            weights_mb: 13_312,
            kv_q8_mb: 1_536,
            layers: 48,
            is_moe: true,
            min_total_mem_mb: 15_360,
        },
        ModelPoolSpec {
            id: "qwen4-9b-q4".into(),
            name: "Qwen4-9B Q4_K_M (Discrete GPU / Multi-Laptop Local)".into(),
            ce_uri: "ce://llm/qwen4-9b-q4".into(),
            active_params_b: 9.0,
            total_params_b: 9.0,
            quant: "Q4_K_M".into(),
            weights_mb: 5_632,
            kv_q8_mb: 1_024,
            layers: 36,
            is_moe: false,
            min_total_mem_mb: 7_168,
        },
        ModelPoolSpec {
            id: "qwen4-4b-q4".into(),
            name: "Qwen4-4B Q4_K_M (Edge Laptop Local)".into(),
            ce_uri: "ce://llm/qwen4-4b-q4".into(),
            active_params_b: 4.0,
            total_params_b: 4.0,
            quant: "Q4_K_M".into(),
            weights_mb: 2_662,
            kv_q8_mb: 512,
            layers: 32,
            is_moe: false,
            min_total_mem_mb: 3_584,
        },
    ]
}

/// Plan discrete CUDA/Vulkan/ROCm/Metal GPU VRAM offload + `ggml-rpc` distributed pooling across a `ce-os` fleet.
pub fn plan_gpu_rpc_pool(
    workers: &[FleetGpuWorker],
    requested_model: Option<&str>,
    gguf_path: Option<&str>,
) -> Result<GpuRpcPoolPlan, String> {
    let mut valid_workers: Vec<(FleetGpuWorker, GpuBackend, SocketAddr)> = Vec::new();
    let mut rejected_nodes: Vec<String> = Vec::new();

    for w in workers {
        if !w.healthy {
            rejected_nodes.push(format!("{}: unhealthy", w.node_id));
            continue;
        }
        if !w.admit_compute || w.thermal_paused {
            rejected_nodes.push(format!("{}: thermal/battery paused", w.node_id));
            continue;
        }
        if w.node_id.trim().is_empty() || w.node_id.len() > 128 {
            rejected_nodes.push("invalid empty/oversized node_id".into());
            continue;
        }
        let check_addr = if w.mesh_ip.contains(':') {
            format!("[{}]:{}", w.mesh_ip.trim(), w.rpc_port)
        } else {
            format!("{}:{}", w.mesh_ip.trim(), w.rpc_port)
        };
        match validate_rpc_addr(&check_addr, true) {
            Ok(sa) => {
                let backend = GpuBackend::from_label(&w.gpu_backend);
                valid_workers.push((w.clone(), backend, sa));
            }
            Err(e) => {
                rejected_nodes.push(format!("{}: {e}", w.node_id));
            }
        }
    }

    if valid_workers.is_empty() {
        return Err("no healthy mesh-validated workers available for GPU/ggml-rpc pool".into());
    }

    if let Some(p) = gguf_path {
        let pt = p.trim();
        if pt.is_empty()
            || pt.starts_with('-')
            || pt.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            return Err("gguf_path must not be empty, start with '-', or contain control chars".into());
        }
    }

    // Sort best coordinator first: highest active GPU backend rank (requires >=1024 MB free VRAM)
    // -> largest free VRAM -> largest free RAM -> lowest RTT -> node_id
    valid_workers.sort_by(|a, b| {
        let a_vram = effective_vram_free(&a.0, a.1);
        let b_vram = effective_vram_free(&b.0, b.1);
        let a_rank = if a_vram >= 1024 { a.1.priority_rank() } else { 1 };
        let b_rank = if b_vram >= 1024 { b.1.priority_rank() } else { 1 };
        let a_ram = effective_ram_free(&a.0);
        let b_ram = effective_ram_free(&b.0);
        b_rank
            .cmp(&a_rank)
            .then_with(|| b_vram.cmp(&a_vram))
            .then_with(|| b_ram.cmp(&a_ram))
            .then_with(|| a.0.rtt_ms.cmp(&b.0.rtt_ms))
            .then_with(|| a.0.node_id.cmp(&b.0.node_id))
    });

    // Exclude non-coordinator workers with rpc_port == 0 before pooling/splitting so they never corrupt
    // pooled VRAM/RAM, n_gpu_layers, --tensor-split, or average RTT!
    let mut active_workers = Vec::with_capacity(valid_workers.len());
    for (idx, item) in valid_workers.into_iter().enumerate() {
        if idx > 0 && item.2.port() == 0 {
            rejected_nodes.push(format!("{}: non-coordinator ggml-rpc worker missing non-zero rpc_port", item.0.node_id));
            continue;
        }
        active_workers.push(item);
    }
    let valid_workers = active_workers;

    let pooled_vram_free_mb: u64 = valid_workers
        .iter()
        .fold(0u64, |acc, (w, b, _)| acc.saturating_add(effective_vram_free(w, *b)));
    let pooled_ram_free_mb: u64 = valid_workers
        .iter()
        .fold(0u64, |acc, (w, _, _)| acc.saturating_add(effective_ram_free(w)));
    // Usable pooled memory: 90% of discrete VRAM + 75% of free system RAM
    let pooled_effective_mb = ((pooled_vram_free_mb as f64 * 0.90)
        + (pooled_ram_free_mb as f64 * 0.75)) as u64;

    let catalog = gpu_model_catalog();
    let req_norm = requested_model
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "auto" && s != "ce://llm/auto");

    let model = if let Some(ref want) = req_norm {
        let want_clean = want
            .strip_prefix("ce://llm/")
            .or_else(|| want.strip_prefix("cell://llm/"))
            .unwrap_or(want.as_str());
        catalog
            .iter()
            .find(|m| m.id == want_clean)
            .cloned()
            .unwrap_or_else(|| pick_best_model(&catalog, pooled_effective_mb))
    } else {
        pick_best_model(&catalog, pooled_effective_mb)
    };

    let gpu_nodes = valid_workers
        .iter()
        .filter(|(w, b, _)| b.is_gpu() && effective_vram_free(w, *b) >= 1024)
        .count();

    // Calculate exact GPU offload layers (-ngl) and MoE GPU expert cache (--moe-cache-mib)
    // STRICT VRAM BUDGET INVARIANT: weights_on_gpu + moe_cache_mib + kv_reserve + scratchpad <= vram_for_model!
    let vram_for_model = (pooled_vram_free_mb as f64 * 0.88) as u64;
    let total_model_need = model.weights_mb.saturating_add(model.kv_q8_mb);
    let (n_gpu_layers, moe_cache_mib) = if pooled_vram_free_mb < 1024 || gpu_nodes == 0 {
        (0u32, 0u64)
    } else if vram_for_model >= total_model_need {
        // Full VRAM offload: all layers & experts fit in VRAM, so extra CPU-expert moe_cache is 0.
        (999u32, 0u64)
    } else {
        // Partial VRAM offload: reserve KV cache + 512 MiB compute scratchpad first, then budget MoE cache,
        // and compute layers STRICTLY from the remaining weight budget (zero double-counting!).
        let kv_reserve = model.kv_q8_mb.min(vram_for_model / 3);
        let avail_after_kv = vram_for_model.saturating_sub(kv_reserve.saturating_add(512));
        let moe_cache = if model.is_moe && avail_after_kv >= 2048 {
            (avail_after_kv / 5).clamp(512, 3072)
        } else {
            0
        };
        let weight_budget = avail_after_kv.saturating_sub(moe_cache);
        let mb_per_layer = (model.weights_mb as f64 / model.layers.max(1) as f64).max(1.0);
        let layers = ((weight_budget as f64 / mb_per_layer).floor() as u32).min(model.layers);
        (layers, moe_cache)
    };

    // Split mode selection:
    // - Single node: none
    // - Multi-node TCP ggml-rpc: ALWAYS `layer` (pipelined, avoids catastrophic per-layer all-reduce stalls over LAN/WAN!)
    let split_mode = if valid_workers.len() == 1 {
        "none".to_string()
    } else {
        "layer".to_string()
    };

    // Compute proportional tensor-split weights across nodes
    let raw_weights: Vec<f64> = valid_workers
        .iter()
        .map(|(w, b, _)| {
            let vram = effective_vram_free(w, *b) as f64;
            let ram = effective_ram_free(w) as f64;
            let score = (vram * b.split_weight_multiplier()) + (ram * 0.75);
            score.max(1.0)
        })
        .collect();
    let sum_weights: f64 = raw_weights.iter().sum::<f64>().max(1.0);

    let mut assignments = Vec::with_capacity(valid_workers.len());
    let mut rpc_endpoints = Vec::new();
    // llama.cpp --tensor-split aligns strictly with offload devices: RPC worker devices followed by coordinator GPU (if coordinator has GPU).
    let mut rpc_device_weights: Vec<f64> = Vec::new();
    let mut coord_gpu_weight: Option<f64> = None;

    for (idx, ((w, backend, sa), raw_w)) in valid_workers.iter().zip(raw_weights.iter()).enumerate() {
        let share = round2((raw_w / sum_weights) * 100.0).max(0.01);
        let is_coord = idx == 0;
        let (rpc_ep, worker_argv) = if is_coord {
            if backend.is_gpu() && effective_vram_free(w, *backend) >= 1024 {
                coord_gpu_weight = Some(share);
            }
            (None, Vec::new())
        } else {
            let bind_port = sa.port();
            let ep = sa.to_string();
            rpc_endpoints.push(ep.clone());
            rpc_device_weights.push(share);
            let mut argv = vec![
                "ggml-rpc-server".into(),
                "-H".into(),
                sa.ip().to_string(),
                "-p".into(),
                bind_port.to_string(),
                "-t".into(),
                w.cores.max(1).to_string(),
                "-c".into(),
            ];
            if backend.is_gpu() {
                let dev = match backend {
                    GpuBackend::Cuda => "CUDA0",
                    GpuBackend::Rocm => "ROCm0",
                    GpuBackend::Metal => "MTL0",
                    GpuBackend::Vulkan => "Vulkan0",
                    GpuBackend::Cpu => "",
                };
                if !dev.is_empty() {
                    argv.push("-d".into());
                    argv.push(dev.into());
                }
            }
            (Some(ep), argv)
        };
        assignments.push(GpuRpcWorkerAssignment {
            node_id: w.node_id.clone(),
            node_name: if w.node_name.is_empty() {
                w.node_id.clone()
            } else {
                w.node_name.clone()
            },
            role: if is_coord { "coordinator".into() } else { "ggml-rpc-worker".into() },
            backend: *backend,
            vram_free_mb: effective_vram_free(w, *backend),
            ram_free_mb: effective_ram_free(w),
            tensor_split_weight: share,
            rpc_endpoint: rpc_ep,
            worker_argv,
        });
    }

    let mut device_splits = rpc_device_weights;
    if let Some(cw) = coord_gpu_weight {
        device_splits.push(cw);
    }
    let tensor_split_csv = device_splits
        .iter()
        .map(|w| format!("{w:.2}"))
        .collect::<Vec<_>>()
        .join(",");
    let coord = &valid_workers[0];
    let model_arg = gguf_path.map(|s| s.trim()).unwrap_or("ce://models/qwen4-local.gguf");
    let mut coordinator_argv = vec![
        "llama-server".into(),
        "-m".into(),
        model_arg.into(),
        "--host".into(),
        coord.2.ip().to_string(),
        "--port".into(),
        "0".into(), // Ephemeral zero-hardcoded-port bind (announced via CE-DISC-1)
        "-ngl".into(),
        n_gpu_layers.to_string(),
        "--split-mode".into(),
        split_mode.clone(),
        "--flash-attn".into(),
        "on".into(),
        "--cache-type-k".into(),
        "q8_0".into(),
        "--cache-type-v".into(),
        "q8_0".into(),
        "--parallel".into(),
        "4".into(),
        "--cont-batching".into(),
        "--metrics".into(),
    ];
    if !rpc_endpoints.is_empty() {
        coordinator_argv.push("--rpc".into());
        coordinator_argv.push(rpc_endpoints.join(","));
        if !tensor_split_csv.is_empty() {
            coordinator_argv.push("--tensor-split".into());
            coordinator_argv.push(tensor_split_csv.clone());
        }
    }
    if moe_cache_mib > 0 {
        coordinator_argv.push("--moe-cache-mib".into());
        coordinator_argv.push(moe_cache_mib.to_string());
    }

    // Estimate GPU+RPC accelerated tok/s vs cloud bridge baseline
    let bytes_per_param = if model.quant.contains("IQ2") { 0.30 } else { 0.56 };
    let active_gb = model.active_params_b * bytes_per_param;
    let offload_frac = if n_gpu_layers >= model.layers {
        1.0
    } else {
        (n_gpu_layers as f64 / model.layers.max(1) as f64).clamp(0.0, 1.0)
    };
    let gpu_bw_gbs: f64 = valid_workers
        .iter()
        .filter(|(w, b, _)| b.is_gpu() && effective_vram_free(w, *b) >= 1024)
        .map(|(_, b, _)| b.default_bandwidth_gbs() * 0.65)
        .sum::<f64>()
        .max(1.0);
    let cpu_bw_gbs: f64 = (valid_workers.len().min(32) as f64) * 22.0 * 0.55;
    let gpu_s = (active_gb * offload_frac) / gpu_bw_gbs;
    let cpu_s = (active_gb * (1.0 - offload_frac)) / cpu_bw_gbs.max(1.0);
    let rpc_hops = rpc_endpoints.len() as f64;
    let avg_rtt_s = if rpc_hops > 0.0 {
        let sum_rtt: u64 = valid_workers.iter().skip(1).map(|(w, _, _)| w.rtt_ms as u64).sum();
        ((sum_rtt as f64 / rpc_hops) / 1000.0).max(0.0005)
    } else {
        0.0
    };
    // Layer-pipelined RPC pays ~1 RTT per hop per token
    let net_s = rpc_hops * (avg_rtt_s + 0.0004);
    let local_est_tok_s = round1((1.0 / (gpu_s + cpu_s + net_s).max(0.004)).min(250.0));
    let speed_ratio = round2(local_est_tok_s / CLOUD_BRIDGE_BASELINE_TOK_S);
    let model_fits_pool = pooled_effective_mb >= model.min_total_mem_mb;
    let runs_qwen4_capable = model.total_params_b >= 9.0;
    let can_overtake = model_fits_pool
        && ((gpu_nodes > 0 && pooled_vram_free_mb >= 4096 && local_est_tok_s >= 20.0)
            || (runs_qwen4_capable && local_est_tok_s >= 15.0)
            || (valid_workers.len() >= 2 && pooled_effective_mb >= 15_360 && local_est_tok_s >= 12.0));
    let local_preferred = model_fits_pool && (can_overtake || (gpu_nodes > 0 && n_gpu_layers > 0));
    let reason = if !model_fits_pool {
        format!(
            "Requested model {} requires {} MB effective memory, but pool has only {} MB; cannot overtake cloud bridge without more VRAM/RAM peers.",
            model.id, model.min_total_mem_mb, pooled_effective_mb
        )
    } else if can_overtake {
        format!(
            "Local pool ({} node(s), {} GPU(s), {} MB free VRAM, {} MB free RAM, ngl={}) runs {} at ~{:.1} tok/s ({:.2}x cloud bridge) with $0 cloud spend.",
            valid_workers.len(),
            gpu_nodes,
            pooled_vram_free_mb,
            pooled_ram_free_mb,
            n_gpu_layers,
            model.id,
            local_est_tok_s,
            speed_ratio
        )
    } else {
        format!(
            "Local pool ({} node(s), {} MB free VRAM, ~{:.1} tok/s on {}) serves offline/fallback; add discrete CUDA/Vulkan GPU or more ggml-rpc peers to overtake cloud bridge.",
            valid_workers.len(),
            pooled_vram_free_mb,
            local_est_tok_s,
            model.id
        )
    };

    Ok(GpuRpcPoolPlan {
        model,
        coordinator_node_id: coord.0.node_id.clone(),
        coordinator_backend: coord.1,
        healthy_nodes: valid_workers.len(),
        gpu_nodes,
        pooled_vram_free_mb,
        pooled_ram_free_mb,
        pooled_effective_mb,
        n_gpu_layers,
        moe_cache_mib,
        split_mode,
        tensor_split_csv,
        rpc_endpoints,
        coordinator_argv,
        assignments,
        rejected_nodes,
        takeover: TakeoverAssessment {
            local_est_tok_s,
            cloud_baseline_tok_s: CLOUD_BRIDGE_BASELINE_TOK_S,
            speed_ratio_vs_cloud: speed_ratio,
            local_preferred,
            can_overtake_cloud_bridge: can_overtake,
            daily_cloud_usd_saved_per_user: if local_preferred { CLOUD_BRIDGE_DAILY_CAP_USD } else { 0.0 },
            reason,
        },
    })
}

fn effective_vram_free(w: &FleetGpuWorker, b: GpuBackend) -> u64 {
    if !b.is_gpu() {
        return 0;
    }
    if w.vram_free_mb > 0 {
        if w.vram_total_mb > 0 {
            w.vram_free_mb.min(w.vram_total_mb)
        } else {
            w.vram_free_mb
        }
    } else {
        w.vram_total_mb.saturating_mul(85) / 100
    }
}

fn effective_ram_free(w: &FleetGpuWorker) -> u64 {
    if w.ram_free_mb > 0 {
        if w.ram_total_mb > 0 {
            w.ram_free_mb.min(w.ram_total_mb)
        } else {
            w.ram_free_mb
        }
    } else {
        w.ram_total_mb.saturating_mul(75) / 100
    }
}

fn pick_best_model(catalog: &[ModelPoolSpec], pooled_effective_mb: u64) -> ModelPoolSpec {
    for m in catalog {
        if pooled_effective_mb >= m.min_total_mem_mb {
            return m.clone();
        }
    }
    catalog.last().unwrap().clone()
}

/// Canonical CE-DISC-1 `StoredAdvert` record — byte-for-byte compatible with
/// `~/dev/cell-registry/crates/cell-registry/src/discovery.rs` (`"ce-disc-1|advert|..."`)
/// and `LanFrame::Advert(StoredAdvert)` over UDP multicast `239.77.67.69:47769`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CeDisc1CapAdvert {
    pub node_id: String,
    pub node_name: String,
    pub cap: String,
    pub ce_uri: String,
    pub door_addr: String,
    pub org_tags: Vec<String>,
    pub ram_free_mb: u32,
    pub vram_free_mb: u32,
    pub load_pct: u8,
    pub rtt_ms: u16,
    pub region: String,
    pub meta_json: String,
    pub ts_unix: u64,
    pub ttl_s: u64,
    pub sig_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "frame", content = "data")]
pub enum CeDisc1LanFrame {
    Advert(CeDisc1CapAdvert),
}

fn no_pipe_or_ctrl(s: &str) -> bool {
    !s.contains('|') && !s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn normalize_generic_ce_uri(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    let norm = if let Some(rest) = t.strip_prefix("cell://") {
        format!("ce://{rest}")
    } else if let Some(rest) = t.strip_prefix("CELL://") {
        format!("ce://{rest}")
    } else if let Some(rest) = t.strip_prefix("CE://") {
        format!("ce://{rest}")
    } else {
        t.to_string()
    };
    let Some(rest) = norm.strip_prefix("ce://") else {
        return Err("ce_uri must start with ce://".into());
    };
    if rest.is_empty() || !no_pipe_or_ctrl(&norm) || rest.contains("..") || rest.contains('@') {
        return Err("invalid ce_uri".into());
    }
    Ok(norm)
}

impl CeDisc1CapAdvert {
    /// Exact canonical signing bytes matching `cell-registry::discovery::advert_sign_bytes`.
    pub fn canonical_sign_bytes(&self) -> Vec<u8> {
        let orgs = self.org_tags.join(",");
        format!(
            "ce-disc-1|advert|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.node_id.to_ascii_lowercase(),
            self.node_name,
            self.cap,
            self.ce_uri,
            self.door_addr,
            orgs,
            self.ram_free_mb,
            self.vram_free_mb,
            self.load_pct,
            self.rtt_ms,
            self.region,
            self.meta_json,
            self.ts_unix,
            self.ttl_s
        )
        .into_bytes()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sign_new(
        seed: [u8; 32],
        node_name: &str,
        cap: &str,
        ce_uri: &str,
        door_addr: &str,
        org_tags: Vec<String>,
        ram_free_mb: u32,
        vram_free_mb: u32,
        load_pct: u8,
        rtt_ms: u16,
        region: &str,
        meta_json: &str,
        ttl_s: u64,
    ) -> Result<Self, String> {
        let canon_uri = normalize_generic_ce_uri(ce_uri)?;
        let cap_t = cap.trim();
        if cap_t.is_empty()
            || cap_t.len() > 128
            || !cap_t
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._:@/-".contains(&c))
        {
            return Err("invalid capability name".into());
        }
        if !no_pipe_or_ctrl(node_name)
            || !no_pipe_or_ctrl(door_addr)
            || !no_pipe_or_ctrl(region)
            || !no_pipe_or_ctrl(meta_json)
        {
            return Err("CE-DISC-1 string fields must not contain '|' or control chars".into());
        }
        if meta_json.len() > CE_DISC1_MAX_META_BYTES {
            return Err(format!("meta_json exceeds {CE_DISC1_MAX_META_BYTES} bytes"));
        }
        if org_tags.len() > CE_DISC1_MAX_ORG_TAGS
            || org_tags.iter().any(|t| !no_pipe_or_ctrl(t) || t.contains(','))
        {
            return Err("invalid org_tags".into());
        }
        let sk = SigningKey::from_bytes(&seed);
        let node_id = hex::encode(sk.verifying_key().to_bytes());
        let mut adv = Self {
            node_id,
            node_name: if node_name.trim().is_empty() {
                "ce-datacenter-node".into()
            } else {
                node_name.trim().to_string()
            },
            cap: cap_t.to_string(),
            ce_uri: canon_uri,
            door_addr: door_addr.trim().to_string(),
            org_tags,
            ram_free_mb,
            vram_free_mb,
            load_pct: load_pct.min(100),
            rtt_ms,
            region: region.trim().to_string(),
            meta_json: meta_json.to_string(),
            ts_unix: now_epoch_u64(),
            ttl_s: ttl_s.clamp(10, 3600),
            sig_hex: String::new(),
        };
        let msg = adv.canonical_sign_bytes();
        adv.sig_hex = hex::encode(sk.sign(&msg).to_bytes());
        Ok(adv)
    }

    pub fn verify(&self, now_s: u64) -> Result<(), String> {
        let canon = normalize_generic_ce_uri(&self.ce_uri)?;
        if self.ce_uri != canon {
            return Err("ce_uri must be canonical ce://".into());
        }
        if self.cap.is_empty()
            || self.cap.len() > 128
            || !self
                .cap
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._:@/-".contains(&c))
        {
            return Err("invalid cap name in CE-DISC-1 advert".into());
        }
        if self.org_tags.len() > CE_DISC1_MAX_ORG_TAGS {
            return Err("org_tags exceeds max count".into());
        }
        if !no_pipe_or_ctrl(&self.node_name)
            || !no_pipe_or_ctrl(&self.cap)
            || !no_pipe_or_ctrl(&self.door_addr)
            || !no_pipe_or_ctrl(&self.region)
            || !no_pipe_or_ctrl(&self.meta_json)
            || self.org_tags.iter().any(|t| !no_pipe_or_ctrl(t) || t.contains(','))
        {
            return Err("forbidden '|' or control char in CE-DISC-1 advert".into());
        }
        if self.meta_json.len() > CE_DISC1_MAX_META_BYTES {
            return Err("meta_json exceeds max bytes".into());
        }
        let encoded_len = serde_json::to_string(self).map(|s| s.len()).unwrap_or(usize::MAX);
        if encoded_len > 2000 {
            return Err("serialized StoredAdvert exceeds cell.registry 2000-byte state.store limit".into());
        }
        if !(10..=604_800).contains(&self.ttl_s) {
            return Err("ttl_s out of range".into());
        }
        if now_s > self.ts_unix.saturating_add(self.ttl_s) {
            return Err("advert expired".into());
        }
        if self.ts_unix > now_s.saturating_add(300) {
            return Err("advert timestamp too far in future".into());
        }
        if self.node_id.len() != 64
            || !self
                .node_id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err("node_id must be 64 lowercase hex chars".into());
        }
        if self.sig_hex.len() != 128
            || !self
                .sig_hex
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err("sig_hex must be 128 lowercase hex chars".into());
        }
        let pk_arr: [u8; 32] = hex::decode(&self.node_id)
            .map_err(|_| "invalid node_id hex")?
            .try_into()
            .map_err(|_| "node_id must be 32 bytes")?;
        let sig_arr: [u8; 64] = hex::decode(&self.sig_hex)
            .map_err(|_| "invalid sig_hex")?
            .try_into()
            .map_err(|_| "sig_hex must be 64 bytes")?;
        let vk = VerifyingKey::from_bytes(&pk_arr).map_err(|_| "invalid Ed25519 pubkey")?;
        if vk.is_weak() {
            return Err("weak/small-order Ed25519 pubkey rejected".into());
        }
        let sig = Signature::from_bytes(&sig_arr);
        vk.verify_strict(&self.canonical_sign_bytes(), &sig)
            .map_err(|_| "CE-DISC-1 Ed25519 signature verification failed".into())
    }

    pub fn to_lan_frame_bytes(&self) -> Result<Vec<u8>, String> {
        let bytes = serde_json::to_vec(&CeDisc1LanFrame::Advert(self.clone()))
            .map_err(|e| e.to_string())?;
        if bytes.len() > CE_DISC1_MAX_UDP_BYTES {
            return Err("CE-DISC-1 LAN frame exceeds 8192 bytes".into());
        }
        Ok(bytes)
    }
}

/// Broadcast a signed CE-DISC-1 `LanFrame::Advert` over UDP multicast (`239.77.67.69:47769`, TTL 2)
/// or an explicit unicast/multicast destination with automatic LAN broadcast fallback.
pub fn broadcast_ce_disc1_udp(
    advert: &CeDisc1CapAdvert,
    dest_override: Option<SocketAddrV4>,
) -> Result<usize, String> {
    let payload = advert.to_lan_frame_bytes()?;
    let dest = dest_override.unwrap_or_else(|| SocketAddrV4::new(CE_DISC1_MCAST_GROUP, CE_DISC1_MCAST_PORT));
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    let _ = sock.set_multicast_ttl_v4(2);
    if let Ok(n) = sock.send_to(&payload, dest) {
        return Ok(n);
    }
    let _ = sock.set_broadcast(true);
    sock.send_to(&payload, SocketAddrV4::new(Ipv4Addr::BROADCAST, dest.port()))
        .map_err(|e| e.to_string())
}

/// Announce a signed `CeDisc1CapAdvert` directly to the local `cell.registry` v3 cell via stdin-piped
/// `ce call cell.registry.Announce - --json` with a hard subprocess timeout.
pub fn announce_advert_to_cell_registry(
    advert: &CeDisc1CapAdvert,
    timeout_s: u64,
) -> Result<(), String> {
    let ce_bin = std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".local/bin/ce"))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("ce"));
    let payload = serde_json::to_vec(advert).map_err(|e| e.to_string())?;
    let mut child = Command::new(&ce_bin)
        .args(["call", "cell.registry.Announce", "-", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn ce for cell.registry.Announce: {e}"))?;
    let writer = child.stdin.take().map(|mut stdin| {
        thread::spawn(move || {
            let _ = stdin.write_all(&payload);
            let _ = stdin.flush();
        })
    });
    let stderr_pipe = child.stderr.take();
    let (tx, rx) = mpsc::channel();
    let stderr_h = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stderr_pipe {
            let _ = p.take(64 * 1024).read_to_end(&mut buf);
        }
        let _ = tx.send(());
        buf
    });
    let deadline = Instant::now() + Duration::from_secs(timeout_s.max(1));
    if rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        drop(writer);
        drop(stderr_h);
        return Err(format!("cell.registry.Announce timed out after {}s", timeout_s.max(1)));
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    let _ = child.kill();
                    let _ = child.wait();
                    drop(writer);
                    drop(stderr_h);
                    return Err(format!("cell.registry.Announce timed out after {}s", timeout_s.max(1)));
                }
                thread::sleep(Duration::from_secs(1).min(rem));
            }
            Err(e) => return Err(format!("wait ce: {e}")),
        }
    };
    if let Some(w) = writer { let _ = w.join(); }
    let err_bytes = stderr_h.join().unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "cell.registry.Announce failed: {}",
            String::from_utf8_lossy(&err_bytes).trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssrf_and_ring_spoof_blocked() {
        assert!(validate_worker_base_url("http://169.254.169.254:8080", "llama-server", None, None).is_err());
        assert!(validate_worker_base_url("http://127.0.0.1:8081", "llama-server", None, None).is_err());
        assert!(validate_worker_base_url("http://127.0.0.1:8081", "ce-pod-node-ring", None, None).is_ok());
        assert!(validate_worker_base_url("http://10.77.1.5:19653", "llama-server", None, None).is_ok());
        assert!(validate_worker_base_url("http://user:pass@127.0.0.1:8080", "llama-server", None, None).is_err());
        assert!(validate_worker_base_url("http://127.0.0.1:9999", "llama-server", None, None).is_err());
    }

    #[test]
    fn ce_uri_canonical_and_safe() {
        assert_eq!(normalize_ce_llm_uri("cell://llm/qwen4-35b").unwrap(), "ce://llm/qwen4-35b");
        assert_eq!(normalize_ce_llm_uri("CE://llm/auto").unwrap(), "ce://llm/auto");
        assert!(normalize_ce_llm_uri("ce://llm/../etc").is_err());
        assert!(normalize_ce_llm_uri("ce://evil@llm/auto").is_err());
    }

    #[test]
    fn ce_disc1_beacon_roundtrip_and_tamper_reject() {
        let mut cap = ShardNodeCapability::sign_new(
            [7u8; 32],
            "cell://llm/qwen4-30b-a3b",
            vec!["ai.llm.infer@1".into(), "compute.llm.shard".into()],
            vec!["qwen4-30b-a3b-q4".into()],
            16384,
            0,
            8,
            120,
        )
        .unwrap();
        assert_eq!(cap.ce_uri, "ce://llm/qwen4-30b-a3b");
        assert!(cap.verify(now_epoch_u64()).is_ok());
        cap.ram_mb = 999999;
        assert!(cap.verify(now_epoch_u64()).is_err());
    }

    #[test]
    fn fleet_planner_50_laptops_selects_235b() {
        let workers: Vec<Value> = (0..50)
            .map(|i| json!({"node_id": format!("lap-{i}"), "ram_gb": 16.0, "cores": 8, "healthy": true}))
            .collect();
        let plan = plan_qwen4_fleet(&workers);
        assert_eq!(plan["recommended_model"]["id"], "qwen4-235b-a22b-q4");
        assert_eq!(plan["stages"].as_array().unwrap().len(), 12);
    }

    #[test]
    fn nvidia_smi_and_vulkan_parsers_extract_discrete_gpus() {
        let csv = "0, NVIDIA GeForce RTX 4090, 24564, 23100\n1, NVIDIA RTX 3060 Laptop GPU, 6144, 5800\n";
        let gpus = parse_nvidia_smi_csv(csv);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].backend, GpuBackend::Cuda);
        assert_eq!(gpus[0].vram_free_mb, 23100);
        assert_eq!(gpus[0].llama_device_arg, "CUDA0");
        assert_eq!(gpus[1].llama_device_arg, "CUDA1");

        let vk = "GPU0:\n\tdeviceType = PHYSICAL_DEVICE_TYPE_DISCRETE_GPU\n\tdeviceName = AMD Radeon RX 7800 XT\nGPU1:\n\tdeviceType = PHYSICAL_DEVICE_TYPE_CPU\n\tdeviceName = llvmpipe (LLVM 15)\n";
        let parsed = parse_vulkaninfo_summary(vk);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, "AMD Radeon RX 7800 XT");
        assert!(parsed[0].1);
    }

    #[test]
    fn ggml_rpc_addr_validation_blocks_wildcard_public_and_metadata() {
        assert!(validate_rpc_addr("0.0.0.0:50052", true).is_err());
        assert!(validate_rpc_addr("[::]:50052", true).is_err());
        assert!(validate_rpc_addr("8.8.8.8:50052", false).is_err());
        assert!(validate_rpc_addr("169.254.169.254:50052", false).is_err());
        assert!(validate_rpc_addr("100.100.100.200:50052", false).is_err());
        assert!(validate_rpc_addr("[::ffff:127.0.0.1]:50052", false).is_err());
        assert!(validate_rpc_addr("[fd00:ec2::254]:50052", false).is_err());
        assert!(validate_rpc_addr("127.0.0.1:0", false).is_err());
        assert!(validate_rpc_addr("127.0.0.1:0", true).is_ok());
        assert!(validate_rpc_addr("10.77.12.5:50052", false).is_ok());
        assert!(validate_rpc_addr("100.64.0.10:50052", false).is_ok());
    }

    #[test]
    fn gpu_rpc_pool_unlocks_cuda_vulkan_offload_and_overtakes_cloud_bridge() {
        let workers = vec![
            FleetGpuWorker {
                node_id: "lap-cpu-1".into(),
                node_name: "nairobi-t480-1".into(),
                mesh_ip: "10.77.50.11".into(),
                rpc_port: 50052,
                gpu_backend: "cpu".into(),
                gpu_name: String::new(),
                vram_total_mb: 0,
                vram_free_mb: 0,
                ram_total_mb: 16384,
                ram_free_mb: 12288,
                cores: 8,
                rtt_ms: 2,
                healthy: true,
                admit_compute: true,
                thermal_paused: false,
                models: vec!["qwen4-35b-a3b-q4".into()],
            },
            FleetGpuWorker {
                node_id: "lap-rtx-coord".into(),
                node_name: "nairobi-rtx4070".into(),
                mesh_ip: "10.77.50.10".into(),
                rpc_port: 50052,
                gpu_backend: "cuda".into(),
                gpu_name: "RTX 4070 Laptop 8GB".into(),
                vram_total_mb: 8192,
                vram_free_mb: 7600,
                ram_total_mb: 32768,
                ram_free_mb: 24576,
                cores: 12,
                rtt_ms: 1,
                healthy: true,
                admit_compute: true,
                thermal_paused: false,
                models: vec!["qwen4-35b-a3b-q4".into()],
            },
            FleetGpuWorker {
                node_id: "lap-vk-2".into(),
                node_name: "nairobi-amd-vk".into(),
                mesh_ip: "10.77.50.12".into(),
                rpc_port: 50053,
                gpu_backend: "vulkan".into(),
                gpu_name: "Radeon RX 6700M 10GB".into(),
                vram_total_mb: 10240,
                vram_free_mb: 9600,
                ram_total_mb: 16384,
                ram_free_mb: 12288,
                cores: 8,
                rtt_ms: 2,
                healthy: true,
                admit_compute: true,
                thermal_paused: false,
                models: vec!["qwen4-35b-a3b-q4".into()],
            },
            // Evil public worker MUST be rejected
            FleetGpuWorker {
                node_id: "evil-public".into(),
                node_name: "evil".into(),
                mesh_ip: "1.2.3.4".into(),
                rpc_port: 50052,
                gpu_backend: "cuda".into(),
                gpu_name: "Fake H100".into(),
                vram_total_mb: 81920,
                vram_free_mb: 81920,
                ram_total_mb: 65536,
                ram_free_mb: 65536,
                cores: 64,
                rtt_ms: 1,
                healthy: true,
                admit_compute: true,
                thermal_paused: false,
                models: vec![],
            },
            // Thermally / BatteryConserve paused laptop MUST be excluded from pool!
            FleetGpuWorker {
                node_id: "lap-hot-paused".into(),
                node_name: "nairobi-hot".into(),
                mesh_ip: "10.77.50.15".into(),
                rpc_port: 50052,
                gpu_backend: "cuda".into(),
                gpu_name: "RTX 4060".into(),
                vram_total_mb: 8192,
                vram_free_mb: 7000,
                ram_total_mb: 16384,
                ram_free_mb: 12000,
                cores: 8,
                rtt_ms: 1,
                healthy: true,
                admit_compute: false,
                thermal_paused: true,
                models: vec!["qwen4-35b-a3b-q4".into()],
            },
        ];
        let plan = plan_gpu_rpc_pool(&workers, Some("qwen4-35b-a3b-q4"), None).unwrap();
        assert_eq!(plan.coordinator_node_id, "lap-rtx-coord");
        assert_eq!(plan.coordinator_backend, GpuBackend::Cuda);
        assert_eq!(plan.healthy_nodes, 3);
        assert_eq!(plan.gpu_nodes, 2);
        assert_eq!(plan.rejected_nodes.len(), 2);
        assert!(plan.rejected_nodes.iter().any(|r| r.contains("lap-hot-paused") && r.contains("thermal/battery paused")));
        assert_eq!(plan.pooled_vram_free_mb, 17_200);
        assert!(plan.n_gpu_layers > 20, "expected heavy VRAM offload layers, got {}", plan.n_gpu_layers);
        // Verify strict VRAM budget invariant: layers + moe_cache + kv + scratch <= pooled_vram_free_mb!
        let est_vram_used = ((plan.n_gpu_layers as f64) * (plan.model.weights_mb as f64 / plan.model.layers as f64)) as u64
            + plan.moe_cache_mib
            + plan.model.kv_q8_mb
            + 512;
        assert!(
            est_vram_used <= plan.pooled_vram_free_mb,
            "VRAM budget exceeded! est_used={est_vram_used} > free={}",
            plan.pooled_vram_free_mb
        );
        assert!(plan.moe_cache_mib >= 512);
        assert_eq!(plan.split_mode, "layer");
        assert_eq!(plan.rpc_endpoints, vec!["10.77.50.12:50053", "10.77.50.11:50052"]);
        // tensor_split aligns with 2 RPC devices + 1 coordinator GPU = 3 entries
        assert_eq!(plan.tensor_split_csv.split(',').count(), 3);
        assert!(plan.takeover.can_overtake_cloud_bridge);
        assert!(plan.takeover.local_preferred);
        assert!(plan.takeover.local_est_tok_s >= 20.0, "hybrid partial-offload tok/s: {}", plan.takeover.local_est_tok_s);
        assert!(plan.coordinator_argv.contains(&"--rpc".to_string()));
        assert!(plan.coordinator_argv.contains(&"--flash-attn".to_string()));

        // Full VRAM offload (32 GB CUDA + Vulkan) -> ngl=999, moe_cache=0, beats cloud baseline (>35 tok/s)!
        let mut full_vram_workers = workers.clone();
        full_vram_workers[1].vram_total_mb = 24576;
        full_vram_workers[1].vram_free_mb = 23000;
        let full_plan = plan_gpu_rpc_pool(&full_vram_workers, Some("qwen4-35b-a3b-q4"), None).unwrap();
        assert_eq!(full_plan.n_gpu_layers, 999);
        assert_eq!(full_plan.moe_cache_mib, 0);
        assert!(full_plan.takeover.local_est_tok_s > CLOUD_BRIDGE_BASELINE_TOK_S);

        // Verify oversized model (235B) on small pool cannot claim can_overtake_cloud_bridge!
        let oversized = plan_gpu_rpc_pool(&workers, Some("qwen4-235b-a22b-q4"), None).unwrap();
        assert!(!oversized.takeover.can_overtake_cloud_bridge);
        assert!(!oversized.takeover.local_preferred);

        // Verify gguf_path leading '-' CLI injection is rejected
        assert!(plan_gpu_rpc_pool(&workers, None, Some("--evil-flag")).is_err());

        // Verify non-coordinator rpc_port == 0 is excluded cleanly
        let mut with_zero_port = workers.clone();
        with_zero_port[0].rpc_port = 0;
        let plan_z = plan_gpu_rpc_pool(&with_zero_port, Some("qwen4-35b-a3b-q4"), None).unwrap();
        assert_eq!(plan_z.healthy_nodes, 2);
        assert_eq!(plan_z.rpc_endpoints.len(), 1);

        // Verify zero-VRAM CUDA worker does NOT outrank a real discrete Vulkan GPU for coordinator!
        let mut zero_vram_test = workers.clone();
        zero_vram_test[1].vram_total_mb = 0;
        zero_vram_test[1].vram_free_mb = 0;
        let plan_zv = plan_gpu_rpc_pool(&zero_vram_test, Some("qwen4-35b-a3b-q4"), None).unwrap();
        assert_eq!(plan_zv.coordinator_node_id, "lap-vk-2");
        assert_eq!(plan_zv.coordinator_backend, GpuBackend::Vulkan);
    }

    #[test]
    fn canonical_ce_disc1_advert_matches_cell_registry_and_rejects_injection() {
        let adv = CeDisc1CapAdvert::sign_new(
            [11u8; 32],
            "nairobi-rtx-01",
            CAP_LLM_INFER,
            "cell://llm/qwen4-local",
            "10.77.50.10:41234",
            vec!["org-nairobi".into()],
            12288,
            7600,
            15,
            2,
            "ke-nbo",
            r#"{"backend":"cuda","rpc_peers":2,"model":"qwen4-35b-a3b-q4"}"#,
            300,
        )
        .unwrap();
        assert_eq!(adv.ce_uri, "ce://llm/qwen4-local");
        assert!(adv.verify(now_epoch_u64()).is_ok());
        // Verify exact signing domain prefix matching cell-registry::discovery::advert_sign_bytes
        let sign_str = String::from_utf8(adv.canonical_sign_bytes()).unwrap();
        assert!(sign_str.starts_with("ce-disc-1|advert|"));
        // Verify LAN frame envelope matches LanFrame::Advert(StoredAdvert)
        let frame_json: Value = serde_json::from_slice(&adv.to_lan_frame_bytes().unwrap()).unwrap();
        assert_eq!(frame_json["frame"], "Advert");
        assert_eq!(frame_json["data"]["vram_free_mb"], 7600);

        // Pipe delimiter injection rejected
        assert!(CeDisc1CapAdvert::sign_new(
            [11u8; 32],
            "bad|node",
            CAP_LLM_INFER,
            "ce://llm/qwen4-local",
            "10.77.50.10:41234",
            vec![],
            1024,
            0,
            0,
            1,
            "ke",
            "{}",
            300,
        )
        .is_err());

        // Tamper rejected
        let mut tampered = adv.clone();
        tampered.vram_free_mb = 999_999;
        assert!(tampered.verify(now_epoch_u64()).is_err());
    }
}
