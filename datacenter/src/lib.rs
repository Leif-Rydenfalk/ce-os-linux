//! [neon] Pure-Rust multi-laptop Qwen4 / MoE Datacenter Planner, Failover Registry & CE-DISC-1 Beacon Engine.
//!
//! 1:1 parity with `datacenter/foreman_llm_bridge.py` & `datacenter/cluster_llm.py`, plus:
//! - Canonical `ce://llm/<model|auto>` URI normalization (`cell://` silent inbound alias only).
//! - CE-DISC-1 Ed25519-signed `ShardNodeCapability` beacon encoding & verification (`239.77.67.69:47769`).
//! - Zero hardcoded live endpoints.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

pub const MAX_WORKERS: usize = 512;
pub const HEARTBEAT_TTL_S: f64 = 120.0;
pub const DEFAULT_ALLOWED_WORKER_PORTS: &[u16] = &[8080, 8081, 8790, 11434, 19653];
pub const ALLOWED_BACKEND_KINDS: &[&str] = &[
    "llama-server",
    "mesh-llm-gateway",
    "ollama",
    "ce-pod-node-ring",
];
pub const CE_DISC1_MULTICAST_ADDR: &str = "239.77.67.69:47769";
pub const CE_DISC1_BEACON_DOMAIN: &[u8] = b"ce-disc-1:shard-node-capability:v1:";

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
            // 10.77.0.0/16 (CE-Net private mesh)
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
    let catalog: Vec<Value> = vec![
        json!({
            "id": "smollm2-1.7b-q4",
            "name": "SmolLM2-1.7B Q4_0 (Whole-Copy Per Laptop)",
            "mode": "whole-copy-replicated",
            "ram_gb_per_copy": 1.4,
            "min_laptops": 1,
            "notes": "Fits 4GB laptops offline; zero cross-laptop failure domain.",
        }),
        json!({
            "id": "qwen4-4b-q4",
            "name": "Qwen4-4B / Qwen2.5-Coder-7B Q4_K_M (Whole-Copy Per 8GB Laptop)",
            "mode": "whole-copy-replicated",
            "ram_gb_per_copy": 4.8,
            "min_laptops": 1,
            "notes": "High-quality coding + Swahili/English local assistant replicated per 8GB+ laptop.",
        }),
        json!({
            "id": "qwen4-30b-a3b-q4",
            "name": "Qwen4 / Qwen3-30B-A3B MoE (3B active, Pipeline/Replicated)",
            "mode": "pipeline-parallel-redundant",
            "ram_gb_total": 22.0,
            "stages": 3,
            "min_laptops": 4,
            "notes": "Fast CPU MoE across 4+ 8GB laptops with N+1 stage failover.",
        }),
        json!({
            "id": "qwen4-235b-a22b-q4",
            "name": "Qwen4 / Qwen3-235B-A22B MoE (22B active, 24+ Laptop Ring)",
            "mode": "pipeline-parallel-redundant",
            "ram_gb_total": 164.0,
            "stages": 12,
            "min_laptops": 24,
            "notes": "Frontier reasoning & engineering across 24-50 refurbished 16GB laptops.",
        }),
    ];

    let healthy: Vec<&Value> = workers
        .iter()
        .filter(|w| w.get("healthy").and_then(|v| v.as_bool()).unwrap_or(false))
        .collect();
    let count = healthy.len();

    let safe_ram = |w: &Value| -> f64 {
        let v = w.get("ram_gb").and_then(|x| x.as_f64()).unwrap_or(0.0);
        if v.is_finite() && v > 0.0 { v } else { 0.0 }
    };

    let total_ram_gb = round2(healthy.iter().map(|w| safe_ram(w)).sum());
    let total_cores: i64 = healthy
        .iter()
        .fold(0i64, |acc, w| {
            acc.saturating_add(w.get("cores").and_then(|x| x.as_i64()).unwrap_or(0).max(0))
        });
    let min_ram_gb = if healthy.is_empty() {
        0.0
    } else {
        round2(
            healthy
                .iter()
                .map(|w| safe_ram(w))
                .fold(f64::INFINITY, f64::min),
        )
    };

    let mut recommended = catalog[0].clone();
    for entry in catalog.iter().rev() {
        let min_l = entry["min_laptops"].as_u64().unwrap_or(1) as usize;
        if count >= min_l {
            if entry["mode"].as_str() == Some("whole-copy-replicated") {
                if min_ram_gb >= entry["ram_gb_per_copy"].as_f64().unwrap_or(0.0) {
                    recommended = entry.clone();
                    break;
                }
            } else if total_ram_gb >= entry["ram_gb_total"].as_f64().unwrap_or(0.0) * 1.25 {
                recommended = entry.clone();
                break;
            }
        }
    }

    let stages_plan: Vec<Value> = if recommended["mode"].as_str()
        == Some("pipeline-parallel-redundant")
        && count > 0
    {
        let n_stages = (recommended["stages"].as_u64().unwrap_or(1) as usize).min(count);
        (0..n_stages)
            .map(|s| {
                let assigned: Vec<String> = healthy
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| i % n_stages == s)
                    .map(|(_, w)| w["node_id"].as_str().unwrap_or("").to_string())
                    .collect();
                let redundant = assigned.len() >= 2;
                json!({"stage": s, "workers": assigned, "redundant": redundant})
            })
            .collect()
    } else {
        let wids: Vec<String> = healthy
            .iter()
            .map(|w| w["node_id"].as_str().unwrap_or("").to_string())
            .collect();
        vec![json!({"stage": 0, "mode": "whole-copy", "workers": wids})]
    };

    let rec_name = recommended["name"].as_str().unwrap_or("");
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
}
