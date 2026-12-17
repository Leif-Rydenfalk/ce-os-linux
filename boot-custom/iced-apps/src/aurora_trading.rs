//! Native Rust `iced` **Investments & AI Trading (Aurora-R1 + Qwen4-35B)** module.
//!
//! Shared across `ce-market-app` and `ce-ops` so every ce-os Lenovo laptop displays live
//! Aurora-R1 (`austin-starks/Aurora-R1` LoRA on `thinkingmachines/Inkling-2-Mini`) +
//! local Qwen4-35B deterministic strategies, Halo 1.3.0 Offline GRPO training policies,
//! 6-month embargoed (`>=180d`) purged walk-forward metrics, strictly disjoint paper-trading
//! holdout P&L, and `<68.0°C` CPU thermal status natively at 60–120 FPS.

use iced::widget::{button, column, container, horizontal_space, row, text};
use iced::{Alignment, Element, Length};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::home_dir;

pub const STRICT_THERMAL_CEILING_C: f64 = 68.0;
const MAX_HTTP_RESPONSE_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AuroraThermalSummary {
    pub state: String,
    pub admitted: bool,
    pub max_temp_c: Option<f64>,
    pub load_1m: f64,
    pub ce_thermald_level: String,
    pub recommended_threads: usize,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AuroraPolicyGroup {
    pub ts_iso: String,
    pub objective: String,
    pub completions: usize,
    pub active: usize,
    pub best_reward: f64,
    pub worst_reward: f64,
    pub group_std: f64,
    pub informative: bool,
    pub embargo_days: usize,
    pub slippage_bps: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AuroraPolicySummary {
    pub base_model: String,
    pub lora_adapter: String,
    pub trainer_format: String,
    pub score_mode: String,
    pub reward_hierarchy: String,
    pub total_policy_groups: usize,
    pub informative_groups: usize,
    pub total_completions: usize,
    pub best_rel_v3: f64,
    pub last_active_rate_pct: f64,
    pub last_mean_active_rel_v3: f64,
    pub zero_inversion_verified: bool,
    pub updated_iso: String,
    pub recent_groups: Vec<AuroraPolicyGroup>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AuroraPromotedRule {
    pub rule_id: String,
    pub rule_name: String,
    pub source_origin: String,
    pub oos_rel_v3: f64,
    pub oos_alpha_pct: f64,
    pub oos_sortino: f64,
    pub oos_max_dd: f64,
    pub oos_active_folds: usize,
    pub oos_total_folds: usize,
    pub embargo_days: usize,
    pub slippage_bps: f64,
    pub canary_passed: bool,
    pub paper_window_start: String,
    pub paper_window_end: String,
    pub paper_return_pct: f64,
    pub paper_benchmark_pct: f64,
    pub paper_alpha_pct: f64,
    pub paper_current_nav: f64,
    pub paper_max_dd: f64,
    pub paper_trades: usize,
    pub rule_source: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AuroraLedgerEntry {
    pub ts_iso: String,
    pub rule_name: String,
    pub source_origin: String,
    pub oos_rel_v3: f64,
    pub oos_alpha_pct: f64,
    pub paper_alpha_pct: f64,
    pub canary_passed: bool,
    pub promoted: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AuroraGeneratorStatus {
    pub aurora_lora_present: bool,
    pub aurora_gguf_path: String,
    pub aurora_endpoint_active: bool,
    pub qwen4_endpoint_active: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AuroraTradingSnapshot {
    pub source_label: String,
    pub updated_iso: String,
    pub embargo_days: usize,
    pub slippage_bps: f64,
    pub thermal_ceiling_c: f64,
    pub thermal: AuroraThermalSummary,
    pub active_policy: Option<AuroraPolicySummary>,
    pub rules: Vec<AuroraPromotedRule>,
    pub recent_ledger: Vec<AuroraLedgerEntry>,
    pub generator: AuroraGeneratorStatus,
    pub error_note: Option<String>,
}

/// Discover the `market-oracle` reports directory on this node.
pub fn discover_aurora_reports_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("AURORA_REPORTS_DIR") {
        let pb = PathBuf::from(p.trim());
        if pb.is_dir() {
            return Some(pb);
        }
    }
    let home = home_dir();
    let candidates = [
        PathBuf::from("/var/lib/ce-os/aurora-lab/reports"),
        home.join(".local/state/ce-os/aurora-lab/reports"),
        home.join("dev/market-oracle/reports"),
        PathBuf::from("/opt/ce-os/market-oracle/reports"),
        PathBuf::from("/var/lib/ce-os/market-oracle/reports"),
    ];
    for c in candidates {
        if c.join("aurora_paper_scorecard.json").is_file()
            || c.join("aurora_active_policy.json").is_file()
        {
            return Some(c);
        }
    }
    None
}

/// Validates that an optional local HTTP endpoint is strictly loopback (`127.0.0.1` or `[::1]`).
pub fn parse_loopback_http_addr(raw: &str) -> Option<(SocketAddr, String)> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = trimmed.strip_prefix("http://")?;
    if rest.bytes().any(|b| b <= 0x20 || b == 0x7f)
        || rest.contains('@')
        || rest.contains('?')
        || rest.contains('#')
    {
        return None;
    }
    let (auth, path) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, String::new()),
    };
    let sock: SocketAddr = if let Some(after_lb) = auth.strip_prefix("localhost:") {
        let port: u16 = after_lb.parse().ok()?;
        SocketAddr::from(([127, 0, 0, 1], port))
    } else {
        auth.parse().ok()?
    };
    match sock.ip() {
        IpAddr::V4(v4) if v4.is_loopback() => Some((sock, path)),
        IpAddr::V6(v6) if v6.is_loopback() => Some((sock, path)),
        _ => None,
    }
}

/// Queries a strictly loopback `ce://market-oracle` HTTP cell using `POST /ops/AuroraScorecard`.
fn fetch_loopback_oracle_scorecard(raw_url: &str) -> Option<Value> {
    let (sock, _) = parse_loopback_http_addr(raw_url)?;
    let mut stream = TcpStream::connect_timeout(&sock, Duration::from_millis(800)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));
    let req = format!(
        "POST /ops/AuroraScorecard HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
        sock
    );
    stream.write_all(req.as_bytes()).ok()?;
    let _ = stream.flush();
    let mut buf = Vec::with_capacity(8192);
    let mut chunk = [0u8; 4096];
    while buf.len() < MAX_HTTP_RESPONSE_BYTES {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(MAX_HTTP_RESPONSE_BYTES - buf.len());
                buf.extend_from_slice(&chunk[..take]);
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n")?;
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        return None;
    }
    serde_json::from_str::<Value>(body.trim()).ok()
}

fn discover_loopback_oracle_url() -> Option<String> {
    if let Ok(u) = std::env::var("AURORA_ORACLE_URL") {
        if parse_loopback_http_addr(&u).is_some() {
            return Some(u);
        }
    }
    let reg = Path::new("/run/ce-os/cell-registry/market.oracle.cell.json");
    if let Ok(raw) = fs::read_to_string(reg) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            for k in ["local_url", "http_url", "endpoint"] {
                if let Some(u) = v[k].as_str() {
                    if parse_loopback_http_addr(u).is_some() {
                        return Some(u.to_string());
                    }
                }
            }
        }
    }
    None
}

fn probe_generator_status() -> AuroraGeneratorStatus {
    let home = home_dir();
    let lora_candidates = [
        home.join(".local/share/models/aurora-r1/aurora-r1-lora-f16.gguf"),
        PathBuf::from("/var/lib/ce-os/models/aurora-r1/aurora-r1-lora-f16.gguf"),
        PathBuf::from("/opt/ce-os/models/aurora-r1/aurora-r1-lora-f16.gguf"),
    ];
    let mut aurora_lora_present = false;
    let mut aurora_gguf_path = String::new();
    for p in lora_candidates {
        if p.is_file() {
            aurora_lora_present = true;
            aurora_gguf_path = p.display().to_string();
            break;
        }
    }

    let aurora_endpoint_active = std::env::var("AURORA_LOCAL_URL")
        .ok()
        .or_else(|| fs::read_to_string(home.join(".local/state/aurora-r1/endpoint.url")).ok())
        .or_else(|| fs::read_to_string("/run/ce-os/aurora-r1.url").ok())
        .and_then(|u| parse_loopback_http_addr(&u))
        .map(|(sock, _)| TcpStream::connect_timeout(&sock, Duration::from_millis(120)).is_ok())
        .unwrap_or(false);

    let qwen4_endpoint_active = std::env::var("QWEN4_LOCAL_URL")
        .ok()
        .or_else(|| fs::read_to_string("/run/ce-os/qwen4.url").ok())
        .and_then(|u| parse_loopback_http_addr(&u))
        .map(|(sock, _)| TcpStream::connect_timeout(&sock, Duration::from_millis(120)).is_ok())
        .unwrap_or(false);

    AuroraGeneratorStatus {
        aurora_lora_present,
        aurora_gguf_path,
        aurora_endpoint_active,
        qwen4_endpoint_active,
    }
}

fn parse_thermal(v: &Value) -> AuroraThermalSummary {
    AuroraThermalSummary {
        state: v["state"].as_str().unwrap_or("unknown").to_string(),
        admitted: v["admitted"].as_bool().unwrap_or(true),
        max_temp_c: v["max_temp_c"].as_f64(),
        load_1m: v["load_1m"].as_f64().unwrap_or(0.0),
        ce_thermald_level: v["ce_thermald_level"]
            .as_str()
            .unwrap_or("unknown")
            .to_string(),
        recommended_threads: v["recommended_threads"].as_u64().unwrap_or(2) as usize,
        reason: v["reason"].as_str().unwrap_or("").to_string(),
    }
}

fn parse_rules(v: &Value) -> Vec<AuroraPromotedRule> {
    let mut out = Vec::new();
    let Some(arr) = v["rules"].as_array() else {
        return out;
    };
    for r in arr {
        out.push(AuroraPromotedRule {
            rule_id: r["rule_id"].as_str().unwrap_or("").to_string(),
            rule_name: r["rule_name"].as_str().unwrap_or("Unnamed Rule").to_string(),
            source_origin: r["source_origin"].as_str().unwrap_or("unknown").to_string(),
            oos_rel_v3: r["oos_rel_v3"].as_f64().unwrap_or(0.0),
            oos_alpha_pct: r["oos_alpha_pct"].as_f64().unwrap_or(0.0),
            oos_sortino: r["oos_sortino"].as_f64().unwrap_or(0.0),
            oos_max_dd: r["oos_max_dd"].as_f64().unwrap_or(0.0),
            oos_active_folds: r["oos_active_folds"].as_u64().unwrap_or(0) as usize,
            oos_total_folds: r["oos_total_folds"].as_u64().unwrap_or(0) as usize,
            embargo_days: r["embargo_days"].as_u64().unwrap_or(180) as usize,
            slippage_bps: r["slippage_bps"].as_f64().unwrap_or(5.0),
            canary_passed: r["canary_passed"].as_bool().unwrap_or(false),
            paper_window_start: r["paper_window_start"].as_str().unwrap_or("").to_string(),
            paper_window_end: r["paper_window_end"].as_str().unwrap_or("").to_string(),
            paper_return_pct: r["paper_return_pct"].as_f64().unwrap_or(0.0),
            paper_benchmark_pct: r["paper_benchmark_pct"].as_f64().unwrap_or(0.0),
            paper_alpha_pct: r["paper_alpha_pct"].as_f64().unwrap_or(0.0),
            paper_current_nav: r["paper_current_nav"].as_f64().unwrap_or(10_000.0),
            paper_max_dd: r["paper_max_dd"].as_f64().unwrap_or(0.0),
            paper_trades: r["paper_trades"].as_u64().unwrap_or(0) as usize,
            rule_source: r["rule_source"].as_str().unwrap_or("").to_string(),
        });
    }
    out
}

fn parse_policy(v: &Value) -> Option<AuroraPolicySummary> {
    if v.is_null() || v["schema"].as_str().is_none() {
        return None;
    }
    let mut recent_groups = Vec::new();
    if let Some(arr) = v["recent_groups"].as_array() {
        // `aurora_active_policy.json` stores newest groups first at index 0.
        for g in arr.iter().take(6) {
            recent_groups.push(AuroraPolicyGroup {
                ts_iso: g["ts_iso"].as_str().unwrap_or("").to_string(),
                objective: g["objective"].as_str().unwrap_or("").to_string(),
                completions: g["completions"].as_u64().unwrap_or(0) as usize,
                active: g["active"].as_u64().unwrap_or(0) as usize,
                best_reward: g["best_reward"].as_f64().unwrap_or(0.0),
                worst_reward: g["worst_reward"].as_f64().unwrap_or(0.0),
                group_std: g["group_std"].as_f64().unwrap_or(0.0),
                informative: g["informative"].as_bool().unwrap_or(false),
                embargo_days: g["embargo_days"].as_u64().unwrap_or(180) as usize,
                slippage_bps: g["slippage_bps"].as_f64().unwrap_or(5.0),
            });
        }
    }
    Some(AuroraPolicySummary {
        base_model: v["base_model"]
            .as_str()
            .unwrap_or("thinkingmachines/Inkling-2-Mini")
            .to_string(),
        lora_adapter: v["lora_adapter"]
            .as_str()
            .unwrap_or("austin-starks/Aurora-R1 (r=64, alpha=128)")
            .to_string(),
        trainer_format: v["trainer_format"]
            .as_str()
            .unwrap_or("Halo 1.3.0 Offline GRPO")
            .to_string(),
        score_mode: v["score_mode"]
            .as_str()
            .unwrap_or("relative_sortino_v3")
            .to_string(),
        reward_hierarchy: v["reward_hierarchy"]
            .as_str()
            .unwrap_or("active > -2.00 > -2.25 > -2.50 > -2.75")
            .to_string(),
        total_policy_groups: v["total_policy_groups"].as_u64().unwrap_or(0) as usize,
        informative_groups: v["informative_groups"].as_u64().unwrap_or(0) as usize,
        total_completions: v["total_completions"].as_u64().unwrap_or(0) as usize,
        best_rel_v3: v["best_rel_v3"].as_f64().unwrap_or(0.0),
        last_active_rate_pct: v["last_active_rate_pct"].as_f64().unwrap_or(0.0),
        last_mean_active_rel_v3: v["last_mean_active_rel_v3"].as_f64().unwrap_or(0.0),
        zero_inversion_verified: v["zero_inversion_verified"].as_bool().unwrap_or(false),
        updated_iso: v["updated_iso"].as_str().unwrap_or("").to_string(),
        recent_groups,
    })
}

fn parse_ledger_entry(v: &Value) -> AuroraLedgerEntry {
    // `aurora_paper_ledger.jsonl` nests evaluation details under `v["eval"]`;
    // support both nested `{"ts_iso":...,"eval":{...}}` and flat schemas cleanly.
    let ev = if v["eval"].is_object() { &v["eval"] } else { v };
    AuroraLedgerEntry {
        ts_iso: v["ts_iso"]
            .as_str()
            .or_else(|| ev["ts_iso"].as_str())
            .or_else(|| ev["last_eval_iso"].as_str())
            .unwrap_or("")
            .to_string(),
        rule_name: ev["rule_name"].as_str().unwrap_or("").to_string(),
        source_origin: ev["source_origin"].as_str().unwrap_or("").to_string(),
        oos_rel_v3: ev["grpo_reward"]
            .as_f64()
            .or_else(|| ev["oos_rel_v3"].as_f64())
            .unwrap_or(0.0),
        oos_alpha_pct: ev["mean_alpha_pct"]
            .as_f64()
            .or_else(|| ev["oos_alpha_pct"].as_f64())
            .unwrap_or(0.0),
        paper_alpha_pct: ev["paper_alpha_pct"]
            .as_f64()
            .or_else(|| v["paper_alpha_pct"].as_f64())
            .unwrap_or(0.0),
        canary_passed: ev["canary_passed"].as_bool().unwrap_or(false),
        promoted: ev["promoted"].as_bool().unwrap_or(false),
    }
}

fn parse_ledger_file(path: &Path) -> Vec<AuroraLedgerEntry> {
    const TAIL_CAP: u64 = 256 * 1024;
    let Ok(mut f) = fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = f.metadata() else {
        return Vec::new();
    };
    let start = meta.len().saturating_sub(TAIL_CAP);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let raw = String::from_utf8_lossy(&buf);
    let mut iter = raw.lines();
    if start > 0 {
        let _ = iter.next(); // discard potentially truncated leading line
    }
    let lines: Vec<&str> = iter.filter(|l| !l.trim().is_empty()).collect();
    let mut entries = Vec::new();
    for line in lines.iter().rev().take(10) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        entries.push(parse_ledger_entry(&v));
    }
    entries
}

impl AuroraTradingSnapshot {
    /// Load live Aurora-R1 + Qwen4-35B trading lab telemetry from a specific reports dir.
    pub fn load_from_dir(dir: &Path) -> Self {
        let mut snap = Self {
            source_label: format!("local reports: {}", dir.display()),
            embargo_days: 180,
            slippage_bps: 5.0,
            thermal_ceiling_c: STRICT_THERMAL_CEILING_C,
            generator: probe_generator_status(),
            ..Self::default()
        };

        let sc_path = dir.join("aurora_paper_scorecard.json");
        match fs::read_to_string(&sc_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        {
            Some(sc) => {
                snap.updated_iso = sc["updated_iso"].as_str().unwrap_or("").to_string();
                snap.thermal_ceiling_c = sc["thermal_ceiling_c"]
                    .as_f64()
                    .unwrap_or(STRICT_THERMAL_CEILING_C)
                    .min(STRICT_THERMAL_CEILING_C);
                snap.thermal = parse_thermal(&sc["thermal"]);
                snap.rules = parse_rules(&sc);
                if let Some(first) = snap.rules.first() {
                    snap.embargo_days = first.embargo_days.max(180);
                    snap.slippage_bps = first.slippage_bps.clamp(5.0, 10.0);
                }
            }
            None => {
                snap.error_note = Some(format!(
                    "No aurora_paper_scorecard.json yet in {} (click 'Run 1 Thermal-Safe Cycle' or enable ce-aurora-lab.service).",
                    dir.display()
                ));
            }
        }

        let pol_path = dir.join("aurora_active_policy.json");
        if let Some(pol_v) = fs::read_to_string(&pol_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        {
            snap.active_policy = parse_policy(&pol_v);
        }

        snap.recent_ledger = parse_ledger_file(&dir.join("aurora_paper_ledger.jsonl"));
        snap
    }

    /// Parse an HTTP `POST /ops/AuroraScorecard` response envelope (unwrapping `resp["result"]`)
    /// or a direct `load_aurora_dashboard_bundle` payload.
    pub fn from_oracle_response(resp: &Value) -> Self {
        let payload = if resp["result"].is_object() {
            &resp["result"]
        } else {
            resp
        };
        let sc = if payload["scorecard"].is_object() {
            &payload["scorecard"]
        } else {
            payload
        };
        let mut recent_ledger = Vec::new();
        if let Some(arr) = payload["recent_evals"].as_array() {
            for item in arr.iter().take(10) {
                recent_ledger.push(parse_ledger_entry(item));
            }
        }
        let mut snap = Self {
            source_label: "live cell: ce://market-oracle".into(),
            updated_iso: sc["updated_iso"]
                .as_str()
                .or_else(|| payload["now_iso"].as_str())
                .unwrap_or("")
                .to_string(),
            embargo_days: 180,
            slippage_bps: 5.0,
            thermal_ceiling_c: sc["thermal_ceiling_c"]
                .as_f64()
                .unwrap_or(STRICT_THERMAL_CEILING_C)
                .min(STRICT_THERMAL_CEILING_C),
            thermal: parse_thermal(if payload["thermal"].is_object() {
                &payload["thermal"]
            } else {
                &sc["thermal"]
            }),
            active_policy: parse_policy(&payload["active_policy"]),
            rules: parse_rules(sc),
            recent_ledger,
            generator: probe_generator_status(),
            error_note: None,
        };
        if let Some(first) = snap.rules.first() {
            snap.embargo_days = first.embargo_days.max(180);
            snap.slippage_bps = first.slippage_bps.clamp(5.0, 10.0);
        }
        snap
    }

    /// Load live Aurora-R1 + Qwen4-35B trading lab telemetry (loopback cell first, then local files).
    pub fn load_live() -> Self {
        if let Some(url) = discover_loopback_oracle_url() {
            if let Some(resp) = fetch_loopback_oracle_scorecard(&url) {
                let mut snap = Self::from_oracle_response(&resp);
                if let Some(dir) = discover_aurora_reports_dir() {
                    if snap.active_policy.is_none() {
                        if let Some(pol_v) = fs::read_to_string(dir.join("aurora_active_policy.json"))
                            .ok()
                            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        {
                            snap.active_policy = parse_policy(&pol_v);
                        }
                    }
                    if snap.recent_ledger.is_empty() {
                        snap.recent_ledger = parse_ledger_file(&dir.join("aurora_paper_ledger.jsonl"));
                    }
                }
                return snap;
            }
        }

        if let Some(dir) = discover_aurora_reports_dir() {
            return Self::load_from_dir(&dir);
        }

        Self {
            source_label: "standby (awaiting ce-aurora-lab.service)".into(),
            embargo_days: 180,
            slippage_bps: 5.0,
            thermal_ceiling_c: STRICT_THERMAL_CEILING_C,
            generator: probe_generator_status(),
            error_note: Some(
                "Aurora-R1 trading lab has not run a cycle yet on this laptop. Click 'Run 1 Thermal-Safe Cycle' or enable ce-aurora-lab.service.".into(),
            ),
            ..Self::default()
        }
    }
}

/// Runs a single thermal-safe (`<68.0°C`) 180-day embargoed Aurora-R1 evaluation cycle.
pub fn run_single_aurora_cycle() -> Result<String, String> {
    let home = home_dir();
    let bin_candidates = [
        std::env::var("MARKET_ORACLE_BIN").ok().map(PathBuf::from),
        Some(PathBuf::from("/usr/local/bin/market-oracle")),
        Some(home.join("dev/market-oracle/target/release/market-oracle")),
        Some(PathBuf::from("market-oracle")),
    ];
    let mut bin: Option<PathBuf> = None;
    for cand in bin_candidates.into_iter().flatten() {
        if cand == Path::new("market-oracle") || cand.is_file() {
            bin = Some(cand);
            break;
        }
    }
    let bin = bin.ok_or_else(|| "market-oracle binary not found".to_string())?;

    let mut cmd = Command::new(&bin);
    cmd.args([
        "aurora-lab",
        "--cycles",
        "1",
        "--embargo-days",
        "180",
        "--slippage-bps",
        "5.0",
        "--max-temp-c",
        "68.0",
    ]);
    if let Some(dir) = discover_aurora_reports_dir().and_then(|d| d.parent().map(Path::to_path_buf)) {
        cmd.current_dir(dir);
    }
    if let Ok(u) = std::env::var("AURORA_LOCAL_URL") {
        if parse_loopback_http_addr(&u).is_some() {
            cmd.args(["--aurora-url", u.trim()]);
        }
    }
    if let Ok(u) = std::env::var("QWEN4_LOCAL_URL") {
        if parse_loopback_http_addr(&u).is_some() {
            cmd.args(["--qwen4-url", u.trim()]);
        }
    }

    let out = cmd
        .output()
        .map_err(|e| format!("failed to run {}: {e}", bin.display()))?;
    if out.status.success() {
        Ok("Completed 1 thermal-safe Aurora-R1 cycle (180d embargo, 5.0 bps slippage, <68°C guard).".into())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Err(if !stderr.is_empty() { stderr } else { stdout })
    }
}

fn origin_badge(origin: &str) -> &'static str {
    let low = origin.to_ascii_lowercase();
    if low.starts_with("aurora-r1") {
        "Aurora-R1 LoRA"
    } else if low.starts_with("qwen4") {
        "Qwen4-35B Critic"
    } else {
        "Halo Seed"
    }
}

/// Renders the native `iced` **Investments & AI Trading (Aurora-R1 + Qwen4-35B)** tab.
pub fn view_investments_tab<'a, M: Clone + 'a>(
    snap: &'a AuroraTradingSnapshot,
    selected_rule_id: Option<&'a str>,
    cycle_running: bool,
    on_refresh: M,
    on_run_cycle: M,
    on_open_dashboard: M,
    on_select_rule: impl Fn(String) -> M + 'a,
) -> Element<'a, M> {
    let temp_label = match snap.thermal.max_temp_c {
        Some(t) => format!("{t:.1}°C / {:.0}°C max", snap.thermal_ceiling_c),
        None => format!("Load {:.2} / <{:.0}°C guard", snap.thermal.load_1m, snap.thermal_ceiling_c),
    };
    let thermal_badge = format!(
        "Thermal: {} ({}, ce-thermald: {}, threads: {})",
        if snap.thermal.admitted { "SAFE" } else { "COOLDOWN HOLD" },
        temp_label,
        snap.thermal.ce_thermald_level,
        snap.thermal.recommended_threads
    );
    let model_badge = format!(
        "Aurora-R1 LoRA (61.8MB Inkling-2-Mini): {}  |  Local Server: {}  |  Qwen4-35B Critic: {}",
        if snap.generator.aurora_lora_present { "READY" } else { "NOT FETCHED" },
        if snap.generator.aurora_endpoint_active { "ONLINE ($0/tok)" } else { "STANDBY" },
        if snap.generator.qwen4_endpoint_active { "ONLINE ($0/tok)" } else { "STANDBY" },
    );

    let top_bar = container(
        column![
            row![
                column![
                    text("Investments & AI Trading · Aurora-R1 + Qwen4-35B").size(20),
                    text(format!(
                        "Source: {}  |  Updated: {}",
                        snap.source_label,
                        if snap.updated_iso.is_empty() { "—" } else { &snap.updated_iso }
                    ))
                    .size(12),
                ]
                .spacing(2)
                .width(Length::Fill),
                button(text("Refresh Live P&L").size(13)).on_press(on_refresh),
                button(text(if cycle_running {
                    "Running Cycle..."
                } else {
                    "Run 1 Thermal-Safe Cycle"
                }).size(13))
                .on_press(on_run_cycle),
                button(text("Open ce://market-oracle").size(13)).on_press(on_open_dashboard),
            ]
            .align_y(Alignment::Center)
            .spacing(8),
            text(thermal_badge).size(13),
            text(model_badge).size(12),
        ]
        .spacing(6),
    )
    .padding(12)
    .width(Length::Fill);

    // KPI summary row
    let top_rel = snap
        .rules
        .first()
        .map(|r| format!("{:+.4}", r.oos_rel_v3))
        .unwrap_or_else(|| "—".into());
    let best_paper = snap
        .rules
        .iter()
        .map(|r| r.paper_alpha_pct)
        .fold(f64::NEG_INFINITY, f64::max);
    let best_paper_s = if best_paper.is_finite() {
        format!("{best_paper:+.2}%")
    } else {
        "—".into()
    };
    let holdout_window = snap
        .rules
        .first()
        .map(|r| format!("{} .. {}", r.paper_window_start, r.paper_window_end))
        .filter(|s| s.trim() != "..")
        .unwrap_or_else(|| "Disjoint 90-bar holdout".into());
    let policy_groups_s = snap
        .active_policy
        .as_ref()
        .map(|p| {
            format!(
                "{} groups ({} completions, zero-inv: {})",
                p.total_policy_groups,
                p.total_completions,
                if p.zero_inversion_verified { "YES" } else { "NO" }
            )
        })
        .unwrap_or_else(|| "0 groups".into());

    let kpi_strip = row![
        container(column![
            text("Promoted Rules").size(12),
            text(format!("{}", snap.rules.len())).size(18),
            text(format!("Top OOS rel_v3: {top_rel}")).size(12),
        ].spacing(2))
        .padding(10)
        .width(Length::Fill),
        container(column![
            text("Best Disjoint Paper Alpha").size(12),
            text(best_paper_s).size(18),
            text(format!("Window: {holdout_window}")).size(12),
        ].spacing(2))
        .padding(10)
        .width(Length::Fill),
        container(column![
            text("Walk-Forward Rigor").size(12),
            text(format!("{}d Embargo · {:.1} bps", snap.embargo_days, snap.slippage_bps)).size(16),
            text("Next-Open · Zero-Lookahead Canary").size(12),
        ].spacing(2))
        .padding(10)
        .width(Length::Fill),
        container(column![
            text("GRPO Active Policies").size(12),
            text(policy_groups_s).size(14),
            text("Halo 1.3.0 Offline GRPO").size(12),
        ].spacing(2))
        .padding(10)
        .width(Length::Fill),
    ]
    .spacing(10);

    let mut content = column![top_bar, kpi_strip].spacing(14);

    if let Some(ref err) = snap.error_note {
        content = content.push(
            container(text(err).size(13))
                .padding(10)
                .width(Length::Fill),
        );
    }

    // Promoted strategies & live paper-trading P&L table
    let mut rules_col = column![
        text("Promoted Deterministic Strategies & Disjoint Paper-Trading P&L").size(17),
    ]
    .spacing(8);

    if snap.rules.is_empty() {
        rules_col = rules_col.push(
            text("No promoted strategies yet — run a thermal-safe cycle to evaluate Aurora-R1 & Halo rules.")
                .size(13),
        );
    } else {
        for (idx, r) in snap.rules.iter().enumerate() {
            let is_selected = selected_rule_id == Some(r.rule_id.as_str());
            let toggle_id = if is_selected {
                String::new()
            } else {
                r.rule_id.clone()
            };
            let btn_label = if is_selected { "Hide Rule DSL" } else { "Inspect Rule DSL" };
            let mut card_col = column![
                row![
                    column![
                        text(format!("#{} {}  [{}]", idx + 1, r.rule_name, origin_badge(&r.source_origin))).size(15),
                        text(format!(
                            "OOS ({}/{} folds, {}d embargo, {:.1}bps): rel_v3 {:+.4}  |  OOS Alpha {:+.2}%  |  Sortino {:.2}  |  MaxDD {:.2}%  |  Canary {}",
                            r.oos_active_folds,
                            r.oos_total_folds,
                            r.embargo_days,
                            r.slippage_bps,
                            r.oos_rel_v3,
                            r.oos_alpha_pct,
                            r.oos_sortino,
                            r.oos_max_dd,
                            if r.canary_passed { "PASS (0e0)" } else { "FAIL" },
                        ))
                        .size(12),
                        text(format!(
                            "Paper Holdout ({}..{}): Return {:+.2}% vs B&H {:+.2}%  |  Paper Alpha {:+.2}%  |  NAV ${:.2}  |  DD {:.2}%  |  Trades {}",
                            r.paper_window_start,
                            r.paper_window_end,
                            r.paper_return_pct,
                            r.paper_benchmark_pct,
                            r.paper_alpha_pct,
                            r.paper_current_nav,
                            r.paper_max_dd,
                            r.paper_trades,
                        ))
                        .size(12),
                    ]
                    .spacing(3)
                    .width(Length::Fill),
                    horizontal_space().width(Length::Fixed(8.0)),
                    button(text(btn_label).size(12)).on_press(on_select_rule(toggle_id)),
                ]
                .align_y(Alignment::Center),
            ]
            .spacing(6);

            if is_selected && !r.rule_source.is_empty() {
                card_col = card_col.push(
                    container(
                        column![
                            text(format!("Deterministic NexusTrade DSL ({})", r.rule_id)).size(12),
                            text(&r.rule_source).size(12),
                        ]
                        .spacing(4),
                    )
                    .padding(10)
                    .width(Length::Fill),
                );
            }

            rules_col = rules_col.push(
                container(card_col)
                    .padding(10)
                    .width(Length::Fill),
            );
        }
    }
    content = content.push(rules_col);

    // Active GRPO Policy section
    if let Some(ref pol) = snap.active_policy {
        let mut pol_col = column![
            text("Active Aurora-R1 GRPO Training Policy").size(17),
            text(format!(
                "Base: {}  |  LoRA: {}  |  Format: {}",
                pol.base_model, pol.lora_adapter, pol.trainer_format
            ))
            .size(12),
            text(format!(
                "Reward ({}): {}  |  Active Rate: {:.1}%  |  Mean Active rel_v3: {:+.4}  |  Informative Groups: {}/{}",
                pol.score_mode,
                pol.reward_hierarchy,
                pol.last_active_rate_pct,
                pol.last_mean_active_rel_v3,
                pol.informative_groups,
                pol.total_policy_groups,
            ))
            .size(12),
        ]
        .spacing(5);

        for g in &pol.recent_groups {
            pol_col = pol_col.push(
                container(
                    column![
                        text(format!(
                            "[{}] active {}/{}  |  best {:+.4}  |  worst {:+.4}  |  std {:.4}  |  {}",
                            g.ts_iso,
                            g.active,
                            g.completions,
                            g.best_reward,
                            g.worst_reward,
                            g.group_std,
                            if g.informative { "INFORMATIVE" } else { "FLAT" }
                        ))
                        .size(12),
                        text(&g.objective).size(12),
                    ]
                    .spacing(2),
                )
                .padding(8)
                .width(Length::Fill),
            );
        }
        content = content.push(container(pol_col).padding(10).width(Length::Fill));
    }

    // Recent Ledger section
    if !snap.recent_ledger.is_empty() {
        let mut led_col = column![text("Recent Out-of-Sample Evaluation Ledger").size(16)].spacing(4);
        for e in snap.recent_ledger.iter().take(6) {
            led_col = led_col.push(
                text(format!(
                    "{}  |  {} [{}]  |  rel_v3 {:+.4}  |  OOS {:+.2}%  |  Paper {:+.2}%  |  Canary {}  |  {}",
                    e.ts_iso,
                    e.rule_name,
                    origin_badge(&e.source_origin),
                    e.oos_rel_v3,
                    e.oos_alpha_pct,
                    e.paper_alpha_pct,
                    if e.canary_passed { "PASS" } else { "FAIL" },
                    if e.promoted { "PROMOTED" } else { "REJECTED" },
                ))
                .size(12),
            );
        }
        content = content.push(container(led_col).padding(10).width(Length::Fill));
    }

    content.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_url_validator_blocks_remote_and_smuggling() {
        assert!(parse_loopback_http_addr("http://127.0.0.1:18771").is_some());
        assert!(parse_loopback_http_addr("http://[::1]:18771").is_some());
        assert!(parse_loopback_http_addr("http://localhost:18771").is_some());
        assert!(parse_loopback_http_addr("http://169.254.169.254:80").is_none());
        assert!(parse_loopback_http_addr("http://10.0.0.5:8080").is_none());
        assert!(parse_loopback_http_addr("http://127.0.0.1:80@169.254.169.254").is_none());
        assert!(parse_loopback_http_addr("http://127.0.0.1:18771/x\r\nHost: evil").is_none());
        assert!(parse_loopback_http_addr("https://127.0.0.1:18771").is_none());
    }

    #[test]
    fn loads_real_aurora_reports_fixture_and_enforces_thermal_ceiling() {
        let dir = PathBuf::from("/dev/shm/ce-iced-aurora-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("aurora_paper_scorecard.json"),
            r#"{
              "schema": "aurora-paper-scorecard/v1",
              "updated_iso": "2026-12-17T07:34:37Z",
              "thermal_ceiling_c": 99.0,
              "thermal": {"state": "cool", "admitted": true, "max_temp_c": 54.2, "load_1m": 0.4, "ce_thermald_level": "normal", "recommended_threads": 4, "reason": "ok"},
              "rules": [{
                "rule_id": "aurora-test-1",
                "rule_name": "Weekly Trend Momentum Top-2",
                "source_origin": "aurora-r1:local",
                "oos_rel_v3": 0.142,
                "oos_alpha_pct": 4.5,
                "oos_sortino": 2.1,
                "oos_max_dd": 7.4,
                "oos_active_folds": 4,
                "oos_total_folds": 4,
                "embargo_days": 180,
                "slippage_bps": 5.0,
                "canary_passed": true,
                "paper_window_start": "2026-08-11",
                "paper_window_end": "2026-12-16",
                "paper_return_pct": 3.2,
                "paper_benchmark_pct": -1.5,
                "paper_alpha_pct": 4.7,
                "paper_current_nav": 10320.0,
                "paper_max_dd": 4.1,
                "paper_trades": 6,
                "rule_source": "import nexustrade as nt\nbook = nt.portfolio('T', [])"
              }]
            }"#,
        )
        .unwrap();
        fs::write(
            dir.join("aurora_active_policy.json"),
            r#"{
              "schema": "aurora-active-policy/v1",
              "base_model": "thinkingmachines/Inkling-2-Mini",
              "lora_adapter": "austin-starks/Aurora-R1 (r=64, alpha=128)",
              "trainer_format": "Halo 1.3.0 Offline GRPO",
              "score_mode": "relative_sortino_v3",
              "total_policy_groups": 3,
              "informative_groups": 3,
              "total_completions": 15,
              "best_rel_v3": 0.142,
              "last_active_rate_pct": 100.0,
              "last_mean_active_rel_v3": 0.08,
              "zero_inversion_verified": true,
              "recent_groups": [{"ts_iso":"2026-12-17T07:34:37Z","objective":"Momentum","completions":5,"active":5,"best_reward":0.142,"worst_reward":-0.12,"group_std":0.09,"informative":true,"embargo_days":180,"slippage_bps":5.0}]
            }"#,
        )
        .unwrap();
        fs::write(
            dir.join("aurora_paper_ledger.jsonl"),
            "{\"ts_iso\":\"2026-12-17T07:34:37Z\",\"ts_unix\":1797492877,\"eval\":{\"rule_name\":\"Weekly Trend Momentum Top-2\",\"source_origin\":\"aurora-r1:local\",\"grpo_reward\":0.142,\"mean_alpha_pct\":4.5,\"canary_passed\":true,\"promoted\":true}}\n",
        )
        .unwrap();

        let snap = AuroraTradingSnapshot::load_from_dir(&dir);
        assert_eq!(snap.thermal_ceiling_c, 68.0, "ceiling must clamp <= 68.0C");
        assert_eq!(snap.rules.len(), 1);
        assert_eq!(snap.rules[0].rule_name, "Weekly Trend Momentum Top-2");
        assert_eq!(origin_badge(&snap.rules[0].source_origin), "Aurora-R1 LoRA");
        assert!(snap.rules[0].canary_passed);
        assert_eq!(snap.active_policy.as_ref().unwrap().total_policy_groups, 3);
        assert_eq!(snap.recent_ledger.len(), 1);
        assert_eq!(snap.recent_ledger[0].rule_name, "Weekly Trend Momentum Top-2");
        assert!((snap.recent_ledger[0].oos_rel_v3 - 0.142).abs() < 1e-6);
        assert!(snap.recent_ledger[0].canary_passed);
        assert!(snap.recent_ledger[0].promoted);

        // Verify POST /ops/AuroraScorecard `{"ok": true, "result": {...}}` envelope unwrapping
        let env_json: Value = serde_json::from_str(
            r#"{
              "ok": true,
              "protocol": "ce://",
              "op": "AuroraScorecard",
              "result": {
                "scorecard": {
                  "updated_iso": "2026-12-17T08:46:00Z",
                  "thermal_ceiling_c": 68.0,
                  "rules": [{"rule_id":"r1","rule_name":"Envelope Rule","source_origin":"qwen4-critic:local","oos_rel_v3":0.22,"oos_alpha_pct":5.1,"oos_sortino":2.4,"oos_max_dd":6.0,"oos_active_folds":4,"oos_total_folds":4,"embargo_days":180,"slippage_bps":5.0,"canary_passed":true,"paper_window_start":"2026-08-11","paper_window_end":"2026-12-16","paper_return_pct":4.1,"paper_benchmark_pct":-2.0,"paper_alpha_pct":6.1,"paper_current_nav":10410.0,"paper_max_dd":3.0,"paper_trades":4,"rule_source":"book=None"}]
                },
                "active_policy": {
                  "schema": "aurora-active-policy/v1",
                  "total_policy_groups": 2,
                  "recent_groups": [
                    {"ts_iso":"2026-12-17T08:46:00Z","objective":"Newest","completions":5,"active":5,"best_reward":0.22,"worst_reward":-0.1,"group_std":0.1,"informative":true,"embargo_days":180,"slippage_bps":5.0},
                    {"ts_iso":"2026-12-17T07:34:00Z","objective":"Older","completions":5,"active":5,"best_reward":0.10,"worst_reward":-0.2,"group_std":0.1,"informative":true,"embargo_days":180,"slippage_bps":5.0}
                  ]
                },
                "thermal": {"state":"cool","admitted":true,"max_temp_c":51.0,"load_1m":0.2,"ce_thermald_level":"normal","recommended_threads":4,"reason":"ok"},
                "recent_evals": [{"ts_iso":"2026-12-17T08:46:00Z","eval":{"rule_name":"Envelope Rule","source_origin":"qwen4-critic:local","grpo_reward":0.22,"mean_alpha_pct":5.1,"canary_passed":true,"promoted":true}}]
              }
            }"#,
        )
        .unwrap();
        let env_snap = AuroraTradingSnapshot::from_oracle_response(&env_json);
        assert_eq!(env_snap.rules.len(), 1);
        assert_eq!(env_snap.rules[0].rule_name, "Envelope Rule");
        assert_eq!(env_snap.thermal.max_temp_c, Some(51.0));
        assert_eq!(env_snap.active_policy.as_ref().unwrap().recent_groups[0].objective, "Newest");
        assert_eq!(env_snap.recent_ledger.len(), 1);
        assert_eq!(env_snap.recent_ledger[0].rule_name, "Envelope Rule");
        let _ = fs::remove_dir_all(&dir);
    }
}
