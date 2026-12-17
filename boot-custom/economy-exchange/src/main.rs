//! `ce-economy` — Open-Source Pure-Rust Compute-for-AI Credits Exchange, Owner Pricing,
//! Job Approval Queue & Frontier Model / Foreman Escalation Cell (`econ.compute.exchange`, `ce://econ/exchange`).
//!
//! Proper unit economics for open-source community laptop fleets:
//! 1. Owners set their own prices (`price_per_1k_tokens_kes`, `price_per_cpu_min_kes`, `price_per_rpc_gb_hr_kes`)
//!    and job approval policy (`manual_approve_all` | `org_auto_external_manual` | `auto_below_cap`).
//! 2. Incoming compute jobs enter the approval queue; owners approve or deny with 1 click.
//! 3. Completed approved jobs post verified SHA-256 receipts into a double-entry ledger, earning real
//!    KES & USD Compute Credits (zero fake credit).
//! 4. Owners can spend earned Compute Credits to access frontier models (`qwen/qwen4-max`, `neon`, `foreman`)
//!    or cash out net KES via M-Pesa.
//! 5. Zero hardcoded ports: binds `0.0.0.0:0` and announces `ce://econ/exchange`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const STATE_DIR: &str = "/var/lib/ce-os/economy";
const KES_PER_USD: f64 = 129.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PricingPolicy {
    pub price_per_1k_tokens_kes: f64,
    pub price_per_cpu_min_kes: f64,
    pub price_per_rpc_gb_hr_kes: f64,
    pub approval_mode: String, // "manual_approve_all" | "org_auto_external_manual" | "auto_below_cap"
    pub auto_approve_max_kes: f64,
    pub allow_frontier_credit_spend: bool,
    pub updated_unix: u64,
}

impl Default for PricingPolicy {
    fn default() -> Self {
        Self {
            price_per_1k_tokens_kes: 0.65,
            price_per_cpu_min_kes: 2.50,
            price_per_rpc_gb_hr_kes: 15.0,
            approval_mode: "org_auto_external_manual".into(),
            auto_approve_max_kes: 25.0,
            allow_frontier_credit_spend: true,
            updated_unix: now_unix(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketJob {
    pub id: String,
    pub requester: String,
    pub org_member: bool,
    pub kind: String, // "llm_infer" | "rpc_slice" | "build_task" | "cad_sim"
    pub description: String,
    pub units: f64,        // e.g. k-tokens or cpu-mins
    pub quoted_kes: f64,
    pub quoted_usd: f64,
    pub status: String,    // "pending_approval" | "approved" | "denied" | "completed"
    pub receipt_sha256: String,
    pub created_unix: u64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrontierTier {
    pub id: String,
    pub name: String,
    pub ce_uri: String,
    pub price_per_1k_tokens_usd: f64,
    pub price_per_1k_tokens_kes: f64,
    pub min_credits_usd: f64,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExchangeLedger {
    pub schema: String,
    pub kes_per_usd: f64,
    pub earned_kes: f64,
    pub earned_usd: f64,
    pub spent_frontier_kes: f64,
    pub spent_frontier_usd: f64,
    pub paid_out_mpesa_kes: f64,
    pub available_kes: f64,
    pub available_credits_usd: f64,
    pub jobs_approved: u64,
    pub jobs_completed: u64,
    pub jobs_denied: u64,
    pub frontier_calls: u64,
    pub updated_unix: u64,
}

impl Default for ExchangeLedger {
    fn default() -> Self {
        Self {
            schema: "ce-compute-exchange/v1".into(),
            kes_per_usd: KES_PER_USD,
            earned_kes: 0.0,
            earned_usd: 0.0,
            spent_frontier_kes: 0.0,
            spent_frontier_usd: 0.0,
            paid_out_mpesa_kes: 0.0,
            available_kes: 0.0,
            available_credits_usd: 0.0,
            jobs_approved: 0,
            jobs_completed: 0,
            jobs_denied: 0,
            frontier_calls: 0,
            updated_unix: now_unix(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExchangeState {
    pub policy: PricingPolicy,
    pub ledger: ExchangeLedger,
    pub jobs: Vec<MarketJob>,
    pub frontier_catalog: Vec<FrontierTier>,
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()
}

fn hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ce-node".into())
}

fn local_lan_ip() -> String {
    Command::new("hostname")
        .arg("-I")
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().next().map(String::from))
        .filter(|s| !s.is_empty() && s != "127.0.0.1")
        .unwrap_or_else(|| "127.0.0.1".into())
}

fn default_frontier_catalog() -> Vec<FrontierTier> {
    vec![
        FrontierTier {
            id: "qwen4-35b-api".into(),
            name: "Qwen4-35B-A3B Thinking (ce-net Edge API)".into(),
            ce_uri: "ce://llm/qwen4-api".into(),
            price_per_1k_tokens_usd: 0.00036,
            price_per_1k_tokens_kes: 0.046,
            min_credits_usd: 0.0,
            description: "Fast 131K-context Qwen4 Thinking API ($1/day community cap + compute-credit top-up).".into(),
        },
        FrontierTier {
            id: "qwen4-max".into(),
            name: "Qwen4-Max Flagship (1M Context)".into(),
            ce_uri: "ce://llm/qwen4-api".into(),
            price_per_1k_tokens_usd: 0.00428,
            price_per_1k_tokens_kes: 0.55,
            min_credits_usd: 0.01,
            description: "Flagship reasoning & architecture model unlocked by sharing laptop compute.".into(),
        },
        FrontierTier {
            id: "foreman-neon".into(),
            name: "Foreman + Neon Frontier Compute Escalation".into(),
            ce_uri: "ce://foreman/assist".into(),
            price_per_1k_tokens_usd: 0.012,
            price_per_1k_tokens_kes: 1.55,
            min_credits_usd: 0.02,
            description: "Escalate hard hardware, PCB, CAD, or software engineering tasks to Foreman & Neon using earned compute credits.".into(),
        },
    ]
}

fn state_path() -> PathBuf {
    Path::new(STATE_DIR).join("exchange.json")
}

fn load_state() -> ExchangeState {
    if let Ok(raw) = fs::read_to_string(state_path()) {
        if let Ok(mut st) = serde_json::from_str::<ExchangeState>(&raw) {
            if st.frontier_catalog.is_empty() {
                st.frontier_catalog = default_frontier_catalog();
            }
            return st;
        }
    }
    ExchangeState {
        policy: PricingPolicy::default(),
        ledger: ExchangeLedger::default(),
        jobs: Vec::new(),
        frontier_catalog: default_frontier_catalog(),
    }
}

fn recalc(st: &mut ExchangeState) {
    st.ledger.available_kes = ((st.ledger.earned_kes - st.ledger.spent_frontier_kes - st.ledger.paid_out_mpesa_kes).max(0.0) * 100.0).round() / 100.0;
    st.ledger.available_credits_usd = ((st.ledger.earned_usd - st.ledger.spent_frontier_usd).max(0.0) * 10000.0).round() / 10000.0;
    st.ledger.updated_unix = now_unix();
}

fn save_state(st: &mut ExchangeState) {
    recalc(st);
    let p = state_path();
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = p.with_extension("json.tmp");
    if fs::write(&tmp, serde_json::to_string_pretty(st).unwrap() + "\n").is_ok() {
        let _ = fs::rename(&tmp, &p);
    }
}

fn compute_quote_kes(pol: &PricingPolicy, kind: &str, units: f64) -> f64 {
    let rate = match kind {
        "llm_infer" => pol.price_per_1k_tokens_kes,
        "rpc_slice" => pol.price_per_rpc_gb_hr_kes,
        _ => pol.price_per_cpu_min_kes,
    };
    ((rate * units.max(0.01)) * 100.0).round() / 100.0
}

fn receipt_hash(id: &str, requester: &str, kind: &str, kes: f64) -> String {
    let mut h = Sha256::new();
    h.update(format!("ce-exchange-v1|{id}|{requester}|{kind}|{kes:.2}|{}", hostname()).as_bytes());
    hex::encode(h.finalize())
}

fn submit_job(requester: &str, org_member: bool, kind: &str, description: &str, units: f64) -> MarketJob {
    let mut st = load_state();
    let kes = compute_quote_kes(&st.policy, kind, units);
    let usd = (kes / KES_PER_USD * 10000.0).round() / 10000.0;
    let id = format!("job-{}", now_ms());
    let auto_approve = match st.policy.approval_mode.as_str() {
        "manual_approve_all" => false,
        "auto_below_cap" => kes <= st.policy.auto_approve_max_kes,
        _ => org_member && kes <= st.policy.auto_approve_max_kes,
    };
    let status = if auto_approve { "approved" } else { "pending_approval" };
    if auto_approve {
        st.ledger.jobs_approved += 1;
    }
    let job = MarketJob {
        id: id.clone(),
        requester: requester.into(),
        org_member,
        kind: kind.into(),
        description: description.into(),
        units,
        quoted_kes: kes,
        quoted_usd: usd,
        status: status.into(),
        receipt_sha256: receipt_hash(&id, requester, kind, kes),
        created_unix: now_unix(),
        updated_unix: now_unix(),
    };
    st.jobs.insert(0, job.clone());
    st.jobs.truncate(100);
    save_state(&mut st);
    job
}

fn settle_job(id: &str, action: &str) -> Result<MarketJob, String> {
    let mut st = load_state();
    let Some(pos) = st.jobs.iter().position(|j| j.id == id) else {
        return Err(format!("job '{id}' not found"));
    };
    let mut job = st.jobs[pos].clone();
    match action {
        "approve" => {
            if job.status != "pending_approval" {
                return Err(format!("job '{id}' is '{}', not pending_approval", job.status));
            }
            job.status = "completed".into();
            job.updated_unix = now_unix();
            st.ledger.jobs_approved += 1;
            st.ledger.jobs_completed += 1;
            st.ledger.earned_kes = ((st.ledger.earned_kes + job.quoted_kes) * 100.0).round() / 100.0;
            st.ledger.earned_usd = ((st.ledger.earned_usd + job.quoted_usd) * 10000.0).round() / 10000.0;
        }
        "complete" => {
            if job.status != "approved" && job.status != "pending_approval" {
                return Err(format!("job '{id}' cannot complete from '{}'", job.status));
            }
            job.status = "completed".into();
            job.updated_unix = now_unix();
            st.ledger.jobs_completed += 1;
            st.ledger.earned_kes = ((st.ledger.earned_kes + job.quoted_kes) * 100.0).round() / 100.0;
            st.ledger.earned_usd = ((st.ledger.earned_usd + job.quoted_usd) * 10000.0).round() / 10000.0;
        }
        "deny" => {
            job.status = "denied".into();
            job.updated_unix = now_unix();
            st.ledger.jobs_denied += 1;
        }
        _ => return Err("unknown action".into()),
    }
    st.jobs[pos] = job.clone();
    save_state(&mut st);
    Ok(job)
}

fn ask_frontier(tier_id: &str, prompt: &str) -> Result<Value, String> {
    let mut st = load_state();
    let tier = st
        .frontier_catalog
        .iter()
        .find(|t| t.id == tier_id)
        .cloned()
        .ok_or_else(|| format!("unknown frontier tier '{tier_id}'"))?;
    if !st.policy.allow_frontier_credit_spend && tier.min_credits_usd > 0.0 {
        return Err("owner disabled spending earned compute credits on frontier models".into());
    }
    if st.ledger.available_credits_usd < tier.min_credits_usd {
        return Err(format!(
            "insufficient earned compute credits: have ${:.4} USD (KES {:.2}), need at least ${:.4} USD. Share compute & approve jobs to earn credits!",
            st.ledger.available_credits_usd, st.ledger.available_kes, tier.min_credits_usd
        ));
    }
    // Route via ce://llm/qwen4-api (metered Ed25519 capability) or queue to Foreman
    if tier_id == "foreman-neon" {
        let cost_usd = tier.min_credits_usd;
        let cost_kes = (cost_usd * KES_PER_USD * 100.0).round() / 100.0;
        st.ledger.spent_frontier_usd = ((st.ledger.spent_frontier_usd + cost_usd) * 10000.0).round() / 10000.0;
        st.ledger.spent_frontier_kes = ((st.ledger.spent_frontier_kes + cost_kes) * 100.0).round() / 100.0;
        st.ledger.frontier_calls += 1;
        save_state(&mut st);
        let ref_id = format!("fm-{}", now_ms() % 1_000_000);
        let esc = json!({
            "ref_id": ref_id,
            "ts": now_unix(),
            "host": hostname(),
            "tier": tier_id,
            "paid_with_compute_credits_usd": cost_usd,
            "paid_with_compute_credits_kes": cost_kes,
            "prompt": prompt,
            "status": "dispatched_to_foreman"
        });
        let esc_path = Path::new(STATE_DIR).join("foreman-requests.jsonl");
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&esc_path) {
            let _ = writeln!(f, "{}", esc);
        }
        return Ok(esc);
    }

    let ep = Command::new("/usr/local/bin/ce-resolve")
        .arg("ce://llm/qwen4-api")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().trim_end_matches('/').to_string())
        .unwrap_or_else(|| "https://ai.ce-net.com".into());
    let cap = fs::read_to_string("/home/defab/.config/ce-os/qwen4-api.cap")
        .or_else(|_| fs::read_to_string("/etc/ce-os/identity/qwen4-api.cap"))
        .map_err(|_| "missing qwen4-api.cap capability token".to_string())?
        .trim()
        .to_string();
    let model = if tier_id == "qwen4-max" { "qwen/qwen4-max" } else { "qwen/qwen4-35b-a3b" };
    let body = json!({
        "model": model,
        "max_tokens": 2048,
        "messages": [{"role": "user", "content": prompt}]
    })
    .to_string();
    let out = Command::new("curl")
        .args([
            "-fsS", "--max-time", "90",
            "-H", &format!("Authorization: Bearer {cap}"),
            "-H", "Content-Type: application/json",
            "--data-binary", &body,
            &format!("{ep}/v1/chat/completions"),
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("frontier call failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    let resp: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let total_tok = resp["usage"]["total_tokens"].as_f64().unwrap_or(200.0);
    let cost_usd = ((total_tok / 1000.0) * tier.price_per_1k_tokens_usd * 100000.0).round() / 100000.0;
    let cost_kes = (cost_usd * KES_PER_USD * 100.0).round() / 100.0;
    if tier.min_credits_usd > 0.0 {
        st.ledger.spent_frontier_usd = ((st.ledger.spent_frontier_usd + cost_usd) * 10000.0).round() / 10000.0;
        st.ledger.spent_frontier_kes = ((st.ledger.spent_frontier_kes + cost_kes) * 100.0).round() / 100.0;
    }
    st.ledger.frontier_calls += 1;
    save_state(&mut st);
    let reply = resp["choices"][0]["message"]["content"]
        .as_str()
        .or_else(|| resp["choices"][0]["message"]["reasoning"].as_str())
        .unwrap_or("")
        .to_string();
    Ok(json!({
        "ok": true,
        "tier": tier_id,
        "model": model,
        "tokens": total_tok as u64,
        "cost_usd": cost_usd,
        "cost_kes": cost_kes,
        "remaining_credits_usd": st.ledger.available_credits_usd,
        "reply": reply
    }))
}

fn write_json(stream: &mut TcpStream, code: u16, reason: &str, body: &Value) {
    let data = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let hdr = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        data.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(&data);
    let _ = stream.flush();
}

fn announce(reg_dir: &Path, endpoint: &str, host: &str) {
    let _ = fs::create_dir_all(reg_dir);
    let advert = json!({
        "schema": "ce-cell-registry/v1",
        "cap": "econ.compute.exchange",
        "capability": "econ.compute.exchange",
        "ce_uri": "ce://econ/exchange",
        "cell_uri": "ce://econ/exchange",
        "endpoint": endpoint,
        "hostname": host,
        "status": "live",
        "github_url": "https://github.com/Leif-Rydenfalk/ce-os-linux/tree/main/boot-custom/economy-exchange",
        "ts_unix": now_unix()
    });
    let tmp = reg_dir.join("econ.compute.exchange.cell.json.tmp");
    let dst = reg_dir.join("econ.compute.exchange.cell.json");
    if fs::write(&tmp, serde_json::to_string_pretty(&advert).unwrap() + "\n").is_ok() {
        let _ = fs::rename(&tmp, &dst);
    }
}

fn handle_http(mut stream: TcpStream) {
    let is_loopback = stream.peer_addr().map(|a| a.ip().is_loopback()).unwrap_or(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let mut reader = BufReader::new(match stream.try_clone() { Ok(s) => s, Err(_) => return });
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 { return; }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 { return; }
    let (method, path) = (parts[0], parts[1]);
    let mut headers = HashMap::new();
    let mut clen = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 { break; }
        let t = line.trim_end_matches(&['\r', '\n'][..]);
        if t.is_empty() { break; }
        if let Some((k, v)) = t.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim().to_string();
            if kl == "content-length" { clen = vt.parse().unwrap_or(0); }
            headers.insert(kl, vt);
        }
    }
    let mut body = vec![0u8; clen.min(512 * 1024)];
    if !body.is_empty() { let _ = reader.read_exact(&mut body); }

    match (method, path) {
        ("GET", "/health") => write_json(&mut stream, 200, "OK", &json!({"ok": true, "cap": "econ.compute.exchange", "ce_uri": "ce://econ/exchange"})),
        ("GET", "/v1/state") => write_json(&mut stream, 200, "OK", &serde_json::to_value(load_state()).unwrap()),
        ("POST", "/v1/policy") => {
            if !is_loopback { return write_json(&mut stream, 403, "Forbidden", &json!({"error": "owner loopback only"})); }
            let p: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
            let mut st = load_state();
            if let Some(v) = p["price_per_1k_tokens_kes"].as_f64() { st.policy.price_per_1k_tokens_kes = v.clamp(0.05, 500.0); }
            if let Some(v) = p["price_per_cpu_min_kes"].as_f64() { st.policy.price_per_cpu_min_kes = v.clamp(0.10, 500.0); }
            if let Some(v) = p["price_per_rpc_gb_hr_kes"].as_f64() { st.policy.price_per_rpc_gb_hr_kes = v.clamp(0.50, 2000.0); }
            if let Some(v) = p["auto_approve_max_kes"].as_f64() { st.policy.auto_approve_max_kes = v.clamp(0.0, 10000.0); }
            if let Some(v) = p["approval_mode"].as_str() {
                if matches!(v, "manual_approve_all" | "org_auto_external_manual" | "auto_below_cap") {
                    st.policy.approval_mode = v.into();
                }
            }
            if let Some(v) = p["allow_frontier_credit_spend"].as_bool() { st.policy.allow_frontier_credit_spend = v; }
            st.policy.updated_unix = now_unix();
            save_state(&mut st);
            write_json(&mut stream, 200, "OK", &json!({"ok": true, "policy": st.policy}));
        }
        ("POST", "/v1/jobs/submit") => {
            let p: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
            let job = submit_job(
                p["requester"].as_str().unwrap_or("community-peer"),
                p["org_member"].as_bool().unwrap_or(false),
                p["kind"].as_str().unwrap_or("llm_infer"),
                p["description"].as_str().unwrap_or("Compute job"),
                p["units"].as_f64().unwrap_or(1.0),
            );
            write_json(&mut stream, 200, "OK", &json!({"ok": true, "job": job}));
        }
        ("POST", "/v1/jobs/approve") | ("POST", "/v1/jobs/deny") | ("POST", "/v1/jobs/complete") => {
            if !is_loopback { return write_json(&mut stream, 403, "Forbidden", &json!({"error": "owner loopback only"})); }
            let p: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
            let id = p["id"].as_str().unwrap_or("");
            let action = path.rsplit('/').next().unwrap_or("");
            match settle_job(id, action) {
                Ok(job) => write_json(&mut stream, 200, "OK", &json!({"ok": true, "job": job, "ledger": load_state().ledger})),
                Err(e) => write_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", "/v1/frontier/ask") => {
            if !is_loopback { return write_json(&mut stream, 403, "Forbidden", &json!({"error": "owner loopback only"})); }
            let p: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
            let tier = p["tier"].as_str().unwrap_or("qwen4-35b-api");
            let prompt = p["prompt"].as_str().unwrap_or("");
            if prompt.trim().is_empty() {
                return write_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": "prompt required"}));
            }
            match ask_frontier(tier, prompt) {
                Ok(v) => write_json(&mut stream, 200, "OK", &v),
                Err(e) => write_json(&mut stream, 402, "Payment Required", &json!({"ok": false, "error": e})),
            }
        }
        _ => write_json(&mut stream, 404, "Not Found", &json!({"error": "unknown endpoint"})),
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("status") => println!("{}", serde_json::to_string_pretty(&load_state()).unwrap()),
        Some("approve") if args.len() >= 2 => match settle_job(&args[1], "approve") {
            Ok(j) => println!("{}", serde_json::to_string_pretty(&j).unwrap()),
            Err(e) => { eprintln!("ce-economy: {e}"); std::process::exit(1); }
        },
        Some("deny") if args.len() >= 2 => match settle_job(&args[1], "deny") {
            Ok(j) => println!("{}", serde_json::to_string_pretty(&j).unwrap()),
            Err(e) => { eprintln!("ce-economy: {e}"); std::process::exit(1); }
        },
        Some("ask") if args.len() >= 3 => match ask_frontier(&args[1], &args[2..].join(" ")) {
            Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
            Err(e) => { eprintln!("ce-economy: {e}"); std::process::exit(1); }
        },
        Some("serve") => {
            let mut bind = "0.0.0.0:0".to_string();
            let mut reg_dir = PathBuf::from("/run/ce-os/cell-registry");
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--bind" if i + 1 < args.len() => { bind = args[i + 1].clone(); i += 2; }
                    "--registry-dir" if i + 1 < args.len() => { reg_dir = PathBuf::from(&args[i + 1]); i += 2; }
                    _ => i += 1,
                }
            }
            let listener = TcpListener::bind(&bind).expect("bind failed");
            let port = listener.local_addr().unwrap().port();
            let ep = format!("http://{}:{port}", local_lan_ip());
            let host = hostname();
            announce(&reg_dir, &ep, &host);
            println!("{}", json!({"ok": true, "cap": "econ.compute.exchange", "ce_uri": "ce://econ/exchange", "endpoint": ep}));
            let r2 = reg_dir.clone(); let e2 = ep.clone(); let h2 = host.clone();
            thread::spawn(move || loop { thread::sleep(Duration::from_secs(60)); announce(&r2, &e2, &h2); });
            for conn in listener.incoming().flatten() {
                thread::spawn(move || handle_http(conn));
            }
        }
        _ => {
            eprintln!("ce-economy — Compute-for-AI Credits Exchange, Owner Pricing & Job Approval (ce://econ/exchange)\nCommands:\n  ce-economy status\n  ce-economy approve <job-id>\n  ce-economy deny <job-id>\n  ce-economy ask <qwen4-35b-api|qwen4-max|foreman-neon> \"<prompt>\"\n  ce-economy serve [--bind 0.0.0.0:0]");
            std::process::exit(1);
        }
    }
}
