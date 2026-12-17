//! [neon] `ce-jobs` — Pure-Rust Physical Jobs & Real-World Earning Cell (`jobs.local@1`, `ce://jobs/local`).
//!
//! Zero mocks, integer-cent accounting, SHA-256 hash-chained WAL:
//! - Post physical jobs in Nairobi & globally with ordered milestones (KES & USD at 129 KES/USD).
//! - Real wallet deposits (deduplicated 10-char M-Pesa receipt codes or USD transfer refs).
//! - Atomic milestone escrow lock, operator claim (anti-double-claim), proof submission with real
//!   file SHA-256 hashing, milestone release to queued M-Pesa/USD payout, dispute & escrow refund.
//! - Real `pay.mpesa`-compatible 5-column payout CSV export (`payout_id,phone,name,amount_kes,reference`)
//!   and payout receipt confirmation.
//! - Automatic human dispatch on every job lifecycle event via `mail.server.local@1` (`ce://mail/local`),
//!   emailing Leif (`leif@rydenfalk.com`) + assigned regional operators + notifying Kindly!

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const KES_PER_USD: i64 = 129;
const MAX_HTTP_BODY_BYTES: usize = 512 * 1024;

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn home_dir() -> PathBuf {
    PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/home/defab".into()))
}

fn default_state_dir() -> PathBuf {
    if let Ok(d) = env::var("CE_JOBS_STATE_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    let sys = PathBuf::from("/var/lib/ce-os/jobs-local");
    if fs::create_dir_all(&sys).is_ok() {
        return sys;
    }
    home_dir().join(".local/share/ce-os/jobs-local")
}

fn registry_dir() -> PathBuf {
    if let Ok(d) = env::var("CE_CELL_REGISTRY_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    let sys = PathBuf::from("/run/ce-os/cell-registry");
    if fs::create_dir_all(&sys).is_ok() {
        return sys;
    }
    home_dir().join(".local/share/ce-os/cell-registry")
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

fn is_valid_mpesa_phone(phone: &str) -> bool {
    let clean: String = phone.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    if let Some(rest) = clean.strip_prefix("+254") {
        rest.len() == 9 && rest.chars().all(|c| c.is_ascii_digit())
    } else if let Some(rest) = clean.strip_prefix("254") {
        rest.len() == 9 && rest.chars().all(|c| c.is_ascii_digit())
    } else if clean.starts_with("07") || clean.starts_with("01") {
        clean.len() == 10 && clean.chars().all(|c| c.is_ascii_digit())
    } else {
        // Also allow E.164 global operator phones for global jobs
        clean.starts_with('+')
            && clean.len() >= 9
            && clean.len() <= 16
            && clean[1..].chars().all(|c| c.is_ascii_digit())
    }
}

fn normalize_phone(phone: &str) -> String {
    let clean: String = phone.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    if (clean.starts_with("07") || clean.starts_with("01")) && clean.len() == 10 {
        format!("+254{}", &clean[1..])
    } else if clean.starts_with("254") && clean.len() == 12 {
        format!("+{}", clean)
    } else {
        clean
    }
}

fn kes_cents_to_usd_cents(kes_cents: i64) -> i64 {
    (kes_cents + (KES_PER_USD / 2)) / KES_PER_USD
}

fn fmt_kes(kes_cents: i64) -> String {
    format!("{:.2}", kes_cents as f64 / 100.0)
}

fn fmt_usd(usd_cents: i64) -> String {
    format!("{:.2}", usd_cents as f64 / 100.0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MilestoneInput {
    pub title: String,
    pub amount_kes: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Milestone {
    pub id: String,
    pub title: String,
    pub amount_kes_cents: i64,
    pub amount_usd_cents: i64,
    /// "pending" | "submitted" | "released" | "refunded"
    pub status: String,
    #[serde(default)]
    pub proof_notes: String,
    #[serde(default)]
    pub proof_file: String,
    #[serde(default)]
    pub proof_sha256: String,
    #[serde(default)]
    pub payout_id: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhysicalJob {
    pub id: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub city: String,
    pub location: String,
    pub currency: String, // "KES" | "USD"
    pub requester_id: String,
    pub requester_name: String,
    #[serde(default)]
    pub requester_email: String,
    #[serde(default)]
    pub requester_phone: String,
    pub total_kes_cents: i64,
    pub total_usd_cents: i64,
    pub escrow_locked_kes_cents: i64,
    pub escrow_released_kes_cents: i64,
    /// "open_unfunded" | "funded" | "claimed" | "in_progress" | "completed" | "disputed" | "cancelled"
    pub status: String,
    #[serde(default)]
    pub assigned_operator_id: String,
    #[serde(default)]
    pub assigned_operator_name: String,
    #[serde(default)]
    pub assigned_operator_email: String,
    #[serde(default)]
    pub assigned_operator_phone: String,
    #[serde(default)]
    pub payout_rail: String, // "mpesa" | "usd"
    pub milestones: Vec<Milestone>,
    #[serde(default)]
    pub dispatch_ids: Vec<String>,
    pub created_unix: u64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PayoutRecord {
    pub payout_id: String,
    pub job_id: String,
    pub milestone_id: String,
    pub operator_id: String,
    pub operator_name: String,
    pub destination: String, // M-Pesa phone or USD handle
    pub rail: String,        // "mpesa" | "usd"
    pub amount_kes_cents: i64,
    pub amount_usd_cents: i64,
    /// "queued" | "exported" | "confirmed_paid"
    pub status: String,
    #[serde(default)]
    pub receipt_code: String,
    #[serde(default)]
    pub confirmed_by: String,
    pub created_unix: u64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalletAccount {
    pub account_id: String,
    pub available_kes_cents: i64,
    pub in_escrow_kes_cents: i64,
    pub total_earned_kes_cents: i64,
    pub total_paid_out_kes_cents: i64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WalRow {
    seq: u64,
    ts: u64,
    event: String,
    prev_hash: String,
    payload: Value,
    entry_hash: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedSnapshot {
    wallets: BTreeMap<String, WalletAccount>,
    used_deposit_refs: BTreeSet<String>,
    #[serde(default)]
    used_payout_receipts: BTreeSet<String>,
    jobs: Vec<PhysicalJob>,
    payouts: Vec<PayoutRecord>,
}

pub struct JobsState {
    pub state_dir: PathBuf,
    pub snap: PersistedSnapshot,
    pub wal_seq: u64,
    pub wal_tip: String,
    pub endpoint: String,
}

impl JobsState {
    pub fn open(state_dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&state_dir).map_err(|e| format!("create_dir_all: {}", e))?;
        let (wal_seq, wal_tip) = verify_wal(&state_dir)?;
        let snap = fs::read_to_string(state_dir.join("jobs_state.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<PersistedSnapshot>(&raw).ok())
            .unwrap_or_default();
        Ok(Self {
            state_dir,
            snap,
            wal_seq,
            wal_tip,
            endpoint: String::new(),
        })
    }

    fn save(&self) -> Result<(), String> {
        let p = self.state_dir.join("jobs_state.json");
        let tmp = p.with_extension("json.tmp");
        let raw = serde_json::to_string_pretty(&self.snap).map_err(|e| e.to_string())?;
        fs::write(&tmp, raw + "\n").map_err(|e| format!("write tmp: {}", e))?;
        fs::rename(&tmp, &p).map_err(|e| format!("rename state: {}", e))?;
        Ok(())
    }

    fn append_wal(&mut self, event: &str, payload: Value) -> Result<String, String> {
        let seq = self.wal_seq + 1;
        let ts = now_unix();
        let prev_hash = self.wal_tip.clone();
        let material = json!({
            "seq": seq,
            "ts": ts,
            "event": event,
            "prev_hash": prev_hash,
            "payload": payload,
        });
        let entry_hash = sha256_hex(
            serde_json::to_string(&material)
                .unwrap_or_default()
                .as_bytes(),
        );
        let row = WalRow {
            seq,
            ts,
            event: event.to_string(),
            prev_hash,
            payload,
            entry_hash: entry_hash.clone(),
        };
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.state_dir.join("escrow_wal.jsonl"))
            .map_err(|e| format!("open wal: {}", e))?;
        writeln!(f, "{}", serde_json::to_string(&row).unwrap_or_default())
            .map_err(|e| format!("write wal: {}", e))?;
        f.sync_data().ok();
        self.wal_seq = seq;
        self.wal_tip = entry_hash.clone();
        Ok(entry_hash)
    }

    fn wallet_mut(&mut self, account_id: &str) -> &mut WalletAccount {
        let ts = now_unix();
        self.snap
            .wallets
            .entry(account_id.to_string())
            .or_insert_with(|| WalletAccount {
                account_id: account_id.to_string(),
                available_kes_cents: 0,
                in_escrow_kes_cents: 0,
                total_earned_kes_cents: 0,
                total_paid_out_kes_cents: 0,
                updated_unix: ts,
            })
    }

    pub fn deposit(
        &mut self,
        account_id: &str,
        amount_kes: f64,
        receipt_ref: &str,
        rail: &str,
    ) -> Result<(WalletAccount, String), String> {
        let acct = account_id.trim();
        let rref = receipt_ref.trim().to_ascii_uppercase();
        if acct.is_empty() {
            return Err("account_id is required".into());
        }
        if !amount_kes.is_finite() || amount_kes <= 0.0 || amount_kes > 10_000_000.0 {
            return Err("amount_kes must be positive and within bounds".into());
        }
        if rref.len() < 6 || !rref.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err("valid payment receipt reference (e.g. 10-char M-Pesa code or USD ref) is required".into());
        }
        if self.snap.used_deposit_refs.contains(&rref) {
            return Err(format!("duplicate payment receipt reference already credited: {}", rref));
        }
        let cents = (amount_kes * 100.0).round() as i64;
        self.snap.used_deposit_refs.insert(rref.clone());
        let w = self.wallet_mut(acct);
        w.available_kes_cents += cents;
        w.updated_unix = now_unix();
        let w_clone = w.clone();
        let hash = self.append_wal(
            "wallet_deposit",
            json!({
                "account_id": acct,
                "amount_kes_cents": cents,
                "receipt_ref": rref,
                "rail": rail,
            }),
        )?;
        self.save()?;
        Ok((w_clone, hash))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_job(
        &mut self,
        title: String,
        description: String,
        category: String,
        city: String,
        location: String,
        currency: String,
        requester_id: String,
        requester_name: String,
        requester_email: String,
        requester_phone: String,
        milestones_in: Vec<MilestoneInput>,
        auto_fund_from_wallet: bool,
    ) -> Result<(PhysicalJob, Value), String> {
        if title.trim().len() < 3 {
            return Err("job title must be at least 3 characters".into());
        }
        if description.trim().len() < 5 {
            return Err("job description must be at least 5 characters".into());
        }
        if requester_id.trim().is_empty() {
            return Err("requester_id is required".into());
        }
        if milestones_in.is_empty() {
            return Err("at least one milestone with KES budget is required".into());
        }
        let ts = now_unix();
        let mut milestones = Vec::new();
        let mut total_kes_cents = 0i64;
        for (i, m) in milestones_in.into_iter().enumerate() {
            if m.title.trim().is_empty() || !m.amount_kes.is_finite() || m.amount_kes <= 0.0 {
                return Err(format!("invalid milestone #{}", i + 1));
            }
            let kc = (m.amount_kes * 100.0).round() as i64;
            total_kes_cents += kc;
            milestones.push(Milestone {
                id: format!("ms-{}", i + 1),
                title: m.title.trim().to_string(),
                amount_kes_cents: kc,
                amount_usd_cents: kes_cents_to_usd_cents(kc),
                status: "pending".into(),
                proof_notes: String::new(),
                proof_file: String::new(),
                proof_sha256: String::new(),
                payout_id: String::new(),
                updated_unix: ts,
            });
        }

        let job_id = format!(
            "job-{}-{}",
            ts,
            &sha256_hex(format!("{}:{}:{}", requester_id, title, now_millis()).as_bytes())[..6]
        );

        let mut escrow_locked_kes_cents = 0i64;
        let mut status = "open_unfunded".to_string();

        if auto_fund_from_wallet {
            let avail = self
                .snap
                .wallets
                .get(requester_id.trim())
                .map(|w| w.available_kes_cents)
                .unwrap_or(0);
            if avail < total_kes_cents {
                return Err(format!(
                    "insufficient wallet balance for escrow: have KES {}, need KES {}",
                    fmt_kes(avail),
                    fmt_kes(total_kes_cents)
                ));
            }
            let w = self.wallet_mut(requester_id.trim());
            w.available_kes_cents -= total_kes_cents;
            w.in_escrow_kes_cents += total_kes_cents;
            w.updated_unix = ts;
            escrow_locked_kes_cents = total_kes_cents;
            status = "funded".into();
        }

        let mut job = PhysicalJob {
            id: job_id.clone(),
            title: title.trim().to_string(),
            description: description.trim().to_string(),
            category: if category.trim().is_empty() {
                "field_ops".into()
            } else {
                category.trim().to_string()
            },
            city: if city.trim().is_empty() {
                "Nairobi".into()
            } else {
                city.trim().to_string()
            },
            location: location.trim().to_string(),
            currency: if currency.eq_ignore_ascii_case("USD") {
                "USD".into()
            } else {
                "KES".into()
            },
            requester_id: requester_id.trim().to_string(),
            requester_name: if requester_name.trim().is_empty() {
                requester_id.trim().to_string()
            } else {
                requester_name.trim().to_string()
            },
            requester_email: requester_email.trim().to_string(),
            requester_phone: requester_phone.trim().to_string(),
            total_kes_cents,
            total_usd_cents: kes_cents_to_usd_cents(total_kes_cents),
            escrow_locked_kes_cents,
            escrow_released_kes_cents: 0,
            status,
            assigned_operator_id: String::new(),
            assigned_operator_name: String::new(),
            assigned_operator_email: String::new(),
            assigned_operator_phone: String::new(),
            payout_rail: String::new(),
            milestones,
            dispatch_ids: Vec::new(),
            created_unix: ts,
            updated_unix: ts,
        };

        let dispatch_res = dispatch_human_event(
            "jobs.local@1",
            &job.city,
            &job.id,
            &job.requester_name,
            &format!("NEW PHYSICAL JOB [{}]: {} (KES {} / USD {})", job.city, job.title, fmt_kes(job.total_kes_cents), fmt_usd(job.total_usd_cents)),
            &format!(
                "Job ID: {}\nTitle: {}\nCategory: {}\nCity: {}\nLocation: {}\nBudget: KES {} (USD {})\nEscrow: {}\nMilestones: {}\nDescription: {}\nRequester: {} ({})",
                job.id,
                job.title,
                job.category,
                job.city,
                job.location,
                fmt_kes(job.total_kes_cents),
                fmt_usd(job.total_usd_cents),
                job.status,
                job.milestones.len(),
                job.description,
                job.requester_name,
                job.requester_phone
            ),
            vec![job.requester_email.clone()],
            json!({"event": "job_created", "job_id": job.id, "total_kes_cents": job.total_kes_cents}),
        );

        if let Some(did) = dispatch_res["dispatch"]["dispatch_id"].as_str() {
            job.dispatch_ids.push(did.to_string());
        }

        self.snap.jobs.push(job.clone());
        self.append_wal(
            "job_created",
            json!({
                "job_id": job.id,
                "requester_id": job.requester_id,
                "city": job.city,
                "total_kes_cents": job.total_kes_cents,
                "escrow_locked_kes_cents": job.escrow_locked_kes_cents,
            }),
        )?;
        self.save()?;
        Ok((job, dispatch_res))
    }

    pub fn fund_job(&mut self, job_id: &str) -> Result<PhysicalJob, String> {
        let idx = self
            .snap
            .jobs
            .iter()
            .position(|j| j.id == job_id)
            .ok_or_else(|| format!("job not found: {}", job_id))?;
        let (req_id, needed, already_locked) = {
            let j = &self.snap.jobs[idx];
            if j.status != "open_unfunded" {
                return Err(format!("job {} cannot be funded in status {}", job_id, j.status));
            }
            (j.requester_id.clone(), j.total_kes_cents, j.escrow_locked_kes_cents)
        };
        let to_lock = needed - already_locked;
        if to_lock <= 0 {
            return Err("job already fully funded".into());
        }
        let avail = self
            .snap
            .wallets
            .get(&req_id)
            .map(|w| w.available_kes_cents)
            .unwrap_or(0);
        if avail < to_lock {
            return Err(format!(
                "insufficient wallet balance: have KES {}, need KES {}",
                fmt_kes(avail),
                fmt_kes(to_lock)
            ));
        }
        let ts = now_unix();
        {
            let w = self.wallet_mut(&req_id);
            w.available_kes_cents -= to_lock;
            w.in_escrow_kes_cents += to_lock;
            w.updated_unix = ts;
        }
        let job = &mut self.snap.jobs[idx];
        job.escrow_locked_kes_cents += to_lock;
        job.status = "funded".into();
        job.updated_unix = ts;
        let out = job.clone();
        self.append_wal(
            "job_funded",
            json!({"job_id": job_id, "amount_kes_cents": to_lock, "requester_id": req_id}),
        )?;
        self.save()?;
        Ok(out)
    }

    pub fn claim_job(
        &mut self,
        job_id: &str,
        operator_id: String,
        operator_name: String,
        operator_email: String,
        operator_phone: String,
        payout_rail: String,
    ) -> Result<(PhysicalJob, Value), String> {
        if operator_id.trim().is_empty() || operator_name.trim().is_empty() {
            return Err("operator_id and operator_name are required".into());
        }
        let rail = if payout_rail.eq_ignore_ascii_case("usd") {
            "usd".to_string()
        } else {
            "mpesa".to_string()
        };
        if rail == "mpesa" && !is_valid_mpesa_phone(&operator_phone) {
            return Err("valid M-Pesa phone number (e.g. +254712345678 or 0712345678) is required for mpesa payout".into());
        }
        let norm_phone = normalize_phone(&operator_phone);
        let idx = self
            .snap
            .jobs
            .iter()
            .position(|j| j.id == job_id)
            .ok_or_else(|| format!("job not found: {}", job_id))?;
        {
            let j = &self.snap.jobs[idx];
            if j.status != "funded" && j.status != "open_unfunded" {
                return Err(format!("job {} cannot be claimed in status {}", job_id, j.status));
            }
            if !j.assigned_operator_id.is_empty() {
                return Err(format!("job {} already claimed by {}", job_id, j.assigned_operator_id));
            }
        }
        let ts = now_unix();
        let job = &mut self.snap.jobs[idx];
        job.assigned_operator_id = operator_id.trim().to_string();
        job.assigned_operator_name = operator_name.trim().to_string();
        job.assigned_operator_email = operator_email.trim().to_string();
        job.assigned_operator_phone = norm_phone.clone();
        job.payout_rail = rail.clone();
        job.status = "claimed".into();
        job.updated_unix = ts;
        let out = job.clone();

        let dispatch_res = dispatch_human_event(
            "jobs.local@1",
            &out.city,
            &out.id,
            &out.assigned_operator_name,
            &format!("JOB CLAIMED: {} by {}", out.title, out.assigned_operator_name),
            &format!(
                "Operator {} ({}, {}) claimed job {} ({}) in {}.\nPayout rail: {}\nEscrow locked: KES {}",
                out.assigned_operator_name,
                out.assigned_operator_id,
                out.assigned_operator_phone,
                out.id,
                out.title,
                out.city,
                out.payout_rail,
                fmt_kes(out.escrow_locked_kes_cents)
            ),
            vec![out.requester_email.clone(), out.assigned_operator_email.clone()],
            json!({"event": "job_claimed", "job_id": out.id, "operator_id": out.assigned_operator_id}),
        );
        if let Some(did) = dispatch_res["dispatch"]["dispatch_id"].as_str() {
            self.snap.jobs[idx].dispatch_ids.push(did.to_string());
        }
        let out_final = self.snap.jobs[idx].clone();
        self.append_wal(
            "job_claimed",
            json!({
                "job_id": out_final.id,
                "operator_id": out_final.assigned_operator_id,
                "operator_phone": out_final.assigned_operator_phone,
                "payout_rail": out_final.payout_rail,
            }),
        )?;
        self.save()?;
        Ok((out_final, dispatch_res))
    }

    pub fn submit_milestone(
        &mut self,
        job_id: &str,
        milestone_id: &str,
        operator_id: &str,
        notes: String,
        proof_file: String,
    ) -> Result<(PhysicalJob, Value), String> {
        let idx = self
            .snap
            .jobs
            .iter()
            .position(|j| j.id == job_id)
            .ok_or_else(|| format!("job not found: {}", job_id))?;

        let proof_sha = if !proof_file.trim().is_empty() && Path::new(proof_file.trim()).is_file() {
            let bytes = fs::read(proof_file.trim())
                .map_err(|e| format!("could not read proof_file: {}", e))?;
            sha256_hex(&bytes)
        } else {
            sha256_hex(format!("{}:{}:{}:{}", job_id, milestone_id, operator_id, notes).as_bytes())
        };

        let ts = now_unix();
        let job = &mut self.snap.jobs[idx];
        if job.assigned_operator_id != operator_id.trim() {
            return Err("only the assigned operator may submit milestone proof".into());
        }
        let ms = job
            .milestones
            .iter_mut()
            .find(|m| m.id == milestone_id)
            .ok_or_else(|| format!("milestone not found: {}", milestone_id))?;
        if ms.status != "pending" {
            return Err(format!("milestone {} is already {}", milestone_id, ms.status));
        }
        ms.status = "submitted".into();
        ms.proof_notes = notes.trim().to_string();
        ms.proof_file = proof_file.trim().to_string();
        ms.proof_sha256 = proof_sha.clone();
        ms.updated_unix = ts;
        let ms_title = ms.title.clone();
        let ms_kes = ms.amount_kes_cents;
        job.status = "in_progress".into();
        job.updated_unix = ts;
        let out = job.clone();

        let dispatch_res = dispatch_human_event(
            "jobs.local@1",
            &out.city,
            &out.id,
            &out.assigned_operator_name,
            &format!("MILESTONE PROOF SUBMITTED: {} / {}", out.title, ms_title),
            &format!(
                "Operator {} submitted proof for milestone {} ({}) of job {}.\nMilestone amount: KES {}\nProof SHA-256: {}\nNotes: {}\nFile: {}",
                out.assigned_operator_name,
                milestone_id,
                ms_title,
                out.id,
                fmt_kes(ms_kes),
                proof_sha,
                notes.trim(),
                proof_file.trim()
            ),
            vec![out.requester_email.clone()],
            json!({"event": "milestone_submitted", "job_id": out.id, "milestone_id": milestone_id, "proof_sha256": proof_sha}),
        );
        self.append_wal(
            "milestone_submitted",
            json!({
                "job_id": job_id,
                "milestone_id": milestone_id,
                "operator_id": operator_id,
                "proof_sha256": proof_sha,
            }),
        )?;
        self.save()?;
        Ok((out, dispatch_res))
    }

    pub fn release_milestone(
        &mut self,
        job_id: &str,
        milestone_id: &str,
        approver: &str,
    ) -> Result<(PhysicalJob, PayoutRecord, Value), String> {
        let idx = self
            .snap
            .jobs
            .iter()
            .position(|j| j.id == job_id)
            .ok_or_else(|| format!("job not found: {}", job_id))?;

        let (req_id, op_id, op_name, op_email, op_phone, rail, ms_kes, ms_usd, ms_title, city, job_title) = {
            let j = &self.snap.jobs[idx];
            if j.assigned_operator_id.is_empty() {
                return Err("job has no assigned operator".into());
            }
            let ms = j
                .milestones
                .iter()
                .find(|m| m.id == milestone_id)
                .ok_or_else(|| format!("milestone not found: {}", milestone_id))?;
            if ms.status != "submitted" && ms.status != "pending" {
                return Err(format!("milestone {} cannot be released from status {}", milestone_id, ms.status));
            }
            let remaining_escrow = j.escrow_locked_kes_cents - j.escrow_released_kes_cents;
            if remaining_escrow < ms.amount_kes_cents {
                return Err(format!(
                    "insufficient locked escrow: remaining KES {}, milestone KES {}. Fund job first.",
                    fmt_kes(remaining_escrow),
                    fmt_kes(ms.amount_kes_cents)
                ));
            }
            (
                j.requester_id.clone(),
                j.assigned_operator_id.clone(),
                j.assigned_operator_name.clone(),
                j.assigned_operator_email.clone(),
                j.assigned_operator_phone.clone(),
                j.payout_rail.clone(),
                ms.amount_kes_cents,
                ms.amount_usd_cents,
                ms.title.clone(),
                j.city.clone(),
                j.title.clone(),
            )
        };

        let ts = now_unix();
        let payout_id = format!(
            "pay-{}-{}",
            ts,
            &sha256_hex(format!("{}:{}:{}", job_id, milestone_id, now_millis()).as_bytes())[..6]
        );

        // Atomic accounting transition: requester in_escrow -> operator earned + payout queued
        {
            let rw = self.wallet_mut(&req_id);
            rw.in_escrow_kes_cents = (rw.in_escrow_kes_cents - ms_kes).max(0);
            rw.updated_unix = ts;
        }
        {
            let ow = self.wallet_mut(&op_id);
            ow.total_earned_kes_cents += ms_kes;
            ow.updated_unix = ts;
        }

        let payout = PayoutRecord {
            payout_id: payout_id.clone(),
            job_id: job_id.to_string(),
            milestone_id: milestone_id.to_string(),
            operator_id: op_id.clone(),
            operator_name: op_name.clone(),
            destination: op_phone.clone(),
            rail: rail.clone(),
            amount_kes_cents: ms_kes,
            amount_usd_cents: ms_usd,
            status: "queued".into(),
            receipt_code: String::new(),
            confirmed_by: String::new(),
            created_unix: ts,
            updated_unix: ts,
        };
        self.snap.payouts.push(payout.clone());

        {
            let j = &mut self.snap.jobs[idx];
            if let Some(ms) = j.milestones.iter_mut().find(|m| m.id == milestone_id) {
                ms.status = "released".into();
                ms.payout_id = payout_id.clone();
                ms.updated_unix = ts;
            }
            j.escrow_released_kes_cents += ms_kes;
            if j.milestones.iter().all(|m| m.status == "released") {
                j.status = "completed".into();
            }
            j.updated_unix = ts;
        }

        let dispatch_res = dispatch_human_event(
            "jobs.local@1",
            &city,
            &payout_id,
            approver,
            &format!(
                "ESCROW RELEASED — PAYOUT QUEUED ({}): KES {} / USD {} to {}",
                rail.to_uppercase(),
                fmt_kes(ms_kes),
                fmt_usd(ms_usd),
                op_name
            ),
            &format!(
                "Milestone '{}' ({}) of job '{}' ({}) approved by {}.\nPayout ID: {}\nRecipient: {} ({})\nRail: {}\nAmount: KES {} (USD {})\nAction: Export payout batch via POST /v1/payouts/export or settle via pay.mpesa and confirm receipt code.",
                ms_title,
                milestone_id,
                job_title,
                job_id,
                approver,
                payout_id,
                op_name,
                op_phone,
                rail,
                fmt_kes(ms_kes),
                fmt_usd(ms_usd)
            ),
            vec![op_email],
            json!({"event": "milestone_released", "job_id": job_id, "milestone_id": milestone_id, "payout_id": payout_id, "amount_kes_cents": ms_kes}),
        );

        let out_job = self.snap.jobs[idx].clone();
        self.append_wal(
            "milestone_released",
            json!({
                "job_id": job_id,
                "milestone_id": milestone_id,
                "payout_id": payout_id,
                "amount_kes_cents": ms_kes,
                "approver": approver,
            }),
        )?;
        self.save()?;
        Ok((out_job, payout, dispatch_res))
    }

    pub fn refund_job(&mut self, job_id: &str, reason: &str) -> Result<PhysicalJob, String> {
        let idx = self
            .snap
            .jobs
            .iter()
            .position(|j| j.id == job_id)
            .ok_or_else(|| format!("job not found: {}", job_id))?;
        let (req_id, refund_cents) = {
            let j = &self.snap.jobs[idx];
            if j.status == "completed" || j.status == "cancelled" {
                return Err(format!("job {} cannot be refunded in status {}", job_id, j.status));
            }
            (j.requester_id.clone(), (j.escrow_locked_kes_cents - j.escrow_released_kes_cents).max(0))
        };
        let ts = now_unix();
        if refund_cents > 0 {
            let rw = self.wallet_mut(&req_id);
            rw.in_escrow_kes_cents = (rw.in_escrow_kes_cents - refund_cents).max(0);
            rw.available_kes_cents += refund_cents;
            rw.updated_unix = ts;
        }
        let j = &mut self.snap.jobs[idx];
        for ms in &mut j.milestones {
            if ms.status != "released" {
                ms.status = "refunded".into();
                ms.updated_unix = ts;
            }
        }
        j.escrow_locked_kes_cents = j.escrow_released_kes_cents;
        j.status = "cancelled".into();
        j.updated_unix = ts;
        let out = j.clone();
        self.append_wal(
            "job_refunded",
            json!({"job_id": job_id, "refund_kes_cents": refund_cents, "reason": reason}),
        )?;
        self.save()?;
        Ok(out)
    }

    pub fn export_payout_batch(&mut self, only_queued: bool) -> Result<Value, String> {
        let ts = now_unix();
        let mut csv = if only_queued {
            "payout_id,phone,name,amount_kes,reference\n".to_string()
        } else {
            "status,payout_id,phone,name,amount_kes,reference\n".to_string()
        };
        let mut rows = Vec::new();
        let mut total_kes_cents = 0i64;
        for p in &mut self.snap.payouts {
            if only_queued && p.status != "queued" {
                continue;
            }
            if only_queued {
                p.status = "exported".into();
                p.updated_unix = ts;
                csv.push_str(&format!(
                    "{},{},{},{},{}\n",
                    p.payout_id,
                    p.destination,
                    p.operator_name.replace(',', " "),
                    fmt_kes(p.amount_kes_cents),
                    p.job_id
                ));
            } else {
                csv.push_str(&format!(
                    "{},{},{},{},{},{}\n",
                    p.status,
                    p.payout_id,
                    p.destination,
                    p.operator_name.replace(',', " "),
                    fmt_kes(p.amount_kes_cents),
                    p.job_id
                ));
            }
            total_kes_cents += p.amount_kes_cents;
            rows.push(p.clone());
        }
        if only_queued && !rows.is_empty() {
            self.append_wal(
                "payout_batch_exported",
                json!({"count": rows.len(), "total_kes_cents": total_kes_cents}),
            )?;
            self.save()?;
        }
        Ok(json!({
            "ok": true,
            "only_queued": only_queued,
            "count": rows.len(),
            "total_kes_cents": total_kes_cents,
            "total_kes": fmt_kes(total_kes_cents),
            "csv": csv,
            "payouts": rows,
        }))
    }

    pub fn confirm_payout(
        &mut self,
        payout_id: &str,
        receipt_code: &str,
        confirmed_by: &str,
    ) -> Result<PayoutRecord, String> {
        let code = receipt_code.trim().to_ascii_uppercase();
        if code.len() < 6 {
            return Err("valid M-Pesa / USD receipt_code (>=6 chars) is required".into());
        }
        let idx = self
            .snap
            .payouts
            .iter()
            .position(|p| p.payout_id == payout_id)
            .ok_or_else(|| format!("payout not found: {}", payout_id))?;
        let ts = now_unix();
        let (op_id, amount_kes_cents, already_paid) = {
            let p = &self.snap.payouts[idx];
            if p.status == "confirmed_paid" {
                if p.receipt_code == code {
                    return Ok(p.clone()); // idempotent retry
                }
                return Err(format!("payout already confirmed with receipt {}", p.receipt_code));
            }
            (p.operator_id.clone(), p.amount_kes_cents, false)
        };
        if self.snap.used_payout_receipts.contains(&code) {
            return Err(format!("receipt_code {} already used for another payout", code));
        }
        self.snap.used_payout_receipts.insert(code.clone());
        if !already_paid {
            let ow = self.wallet_mut(&op_id);
            ow.total_paid_out_kes_cents += amount_kes_cents;
            ow.updated_unix = ts;
        }
        let p = &mut self.snap.payouts[idx];
        p.status = "confirmed_paid".into();
        p.receipt_code = code.clone();
        p.confirmed_by = confirmed_by.trim().to_string();
        p.updated_unix = ts;
        let out = p.clone();
        self.append_wal(
            "payout_confirmed",
            json!({
                "payout_id": payout_id,
                "receipt_code": code,
                "confirmed_by": confirmed_by,
                "amount_kes_cents": amount_kes_cents,
            }),
        )?;
        self.save()?;
        Ok(out)
    }
}

pub fn verify_wal(state_dir: &Path) -> Result<(u64, String), String> {
    let wal_path = state_dir.join("escrow_wal.jsonl");
    if !wal_path.exists() {
        return Ok((0, "0".repeat(64)));
    }
    let raw = fs::read_to_string(&wal_path).map_err(|e| format!("read wal: {}", e))?;
    let mut seq = 0u64;
    let mut prev = "0".repeat(64);
    for (idx, line) in raw.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let row: WalRow =
            serde_json::from_str(t).map_err(|e| format!("corrupt wal line {}: {}", idx + 1, e))?;
        if row.seq != seq + 1 || row.prev_hash != prev {
            return Err(format!("wal chain mismatch at line {}", idx + 1));
        }
        let material = json!({
            "seq": row.seq,
            "ts": row.ts,
            "event": row.event,
            "prev_hash": row.prev_hash,
            "payload": row.payload,
        });
        let expected = sha256_hex(
            serde_json::to_string(&material)
                .unwrap_or_default()
                .as_bytes(),
        );
        if row.entry_hash != expected {
            return Err(format!("wal tamper detected at line {}", idx + 1));
        }
        seq = row.seq;
        prev = row.entry_hash;
    }
    Ok((seq, prev))
}

fn lookup_mail_server_endpoint() -> Option<String> {
    if let Ok(ep) = env::var("CE_MAIL_SERVER_URL") {
        if !ep.trim().is_empty() {
            return Some(ep.trim().to_string());
        }
    }
    let p = registry_dir().join("mail.server.local.cell.json");
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(ep) = v["endpoint"].as_str() {
                if !ep.is_empty() {
                    return Some(ep.to_string());
                }
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn dispatch_human_event(
    capability: &str,
    region: &str,
    reference_id: &str,
    requester: &str,
    subject: &str,
    body: &str,
    extra_recipients: Vec<String>,
    metadata: Value,
) -> Value {
    let extras: Vec<String> = extra_recipients
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| s.contains('@'))
        .collect();
    let payload = json!({
        "capability": capability,
        "region": region,
        "reference_id": reference_id,
        "requester": requester,
        "subject": subject,
        "body": body,
        "extra_recipients": extras,
        "metadata": metadata,
        "include_leif": true,
        "notify_kindly": true,
    });
    if let Some(ep) = lookup_mail_server_endpoint() {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout_read(Duration::from_secs(5))
            .build();
        let url = format!("{}/v1/dispatch", ep.trim_end_matches('/'));
        match agent.post(&url).send_json(payload) {
            Ok(resp) => {
                if let Ok(v) = resp.into_json::<Value>() {
                    return v;
                }
            }
            Err(e) => {
                return json!({"ok": false, "dispatch_status": "mail_server_unreachable", "error": e.to_string()});
            }
        }
    }
    json!({"ok": false, "dispatch_status": "mail_server_not_registered"})
}

fn read_http_request(stream: &mut TcpStream) -> Option<(String, String, String)> {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).ok()? == 0 {
        return None;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let method = parts[0].to_string();
    let path = parts[1].to_string();
    let mut content_len = 0usize;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).ok()? == 0 {
            break;
        }
        let t = h.trim();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    if content_len > MAX_HTTP_BODY_BYTES {
        return None;
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    Some((method, path, String::from_utf8_lossy(&body).to_string()))
}

fn write_http_json(stream: &mut TcpStream, status: u16, reason: &str, val: &Value) {
    let body = serde_json::to_string(val).unwrap_or_else(|_| "{}".into());
    let resp = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n{}",
        status,
        reason,
        body.len(),
        body
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn handle_http(mut stream: TcpStream, state: Arc<Mutex<JobsState>>) {
    let Some((method, path_full, body)) = read_http_request(&mut stream) else {
        return;
    };
    let path = path_full.split('?').next().unwrap_or(&path_full);
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();

    match (method.as_str(), segs.as_slice()) {
        ("GET", ["health"]) | ("GET", ["v1", "status"]) => {
            let st = state.lock().unwrap();
            let total_escrow: i64 = st
                .snap
                .jobs
                .iter()
                .map(|j| (j.escrow_locked_kes_cents - j.escrow_released_kes_cents).max(0))
                .sum();
            write_http_json(
                &mut stream,
                200,
                "OK",
                &json!({
                    "ok": true,
                    "cell": "jobs.local@1",
                    "ce_uri": "ce://jobs/local",
                    "endpoint": st.endpoint,
                    "kes_per_usd": KES_PER_USD,
                    "jobs_count": st.snap.jobs.len(),
                    "payouts_count": st.snap.payouts.len(),
                    "active_escrow_kes": fmt_kes(total_escrow),
                    "mail_server_connected": lookup_mail_server_endpoint().is_some(),
                    "wal_seq": st.wal_seq,
                    "wal_tip": st.wal_tip,
                }),
            );
        }
        ("GET", ["v1", "jobs"]) => {
            let st = state.lock().unwrap();
            write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "jobs": st.snap.jobs}));
        }
        ("POST", ["v1", "jobs"]) => {
            let v: Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(e) => {
                    write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e.to_string()}));
                    return;
                }
            };
            let milestones: Vec<MilestoneInput> =
                serde_json::from_value(v["milestones"].clone()).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.create_job(
                v["title"].as_str().unwrap_or("").into(),
                v["description"].as_str().unwrap_or("").into(),
                v["category"].as_str().unwrap_or("field_ops").into(),
                v["city"].as_str().unwrap_or("Nairobi").into(),
                v["location"].as_str().unwrap_or("").into(),
                v["currency"].as_str().unwrap_or("KES").into(),
                v["requester_id"].as_str().unwrap_or("").into(),
                v["requester_name"].as_str().unwrap_or("").into(),
                v["requester_email"].as_str().unwrap_or("").into(),
                v["requester_phone"].as_str().unwrap_or("").into(),
                milestones,
                v["auto_fund"].as_bool().unwrap_or(false),
            ) {
                Ok((job, dispatch)) => write_http_json(
                    &mut stream,
                    200,
                    "OK",
                    &json!({"ok": true, "job": job, "dispatch": dispatch}),
                ),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "jobs", job_id, "fund"]) => {
            let mut st = state.lock().unwrap();
            match st.fund_job(job_id) {
                Ok(job) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "job": job})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "jobs", job_id, "claim"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.claim_job(
                job_id,
                v["operator_id"].as_str().unwrap_or("").into(),
                v["operator_name"].as_str().unwrap_or("").into(),
                v["operator_email"].as_str().unwrap_or("").into(),
                v["operator_phone"].as_str().unwrap_or("").into(),
                v["payout_rail"].as_str().unwrap_or("mpesa").into(),
            ) {
                Ok((job, dispatch)) => write_http_json(
                    &mut stream,
                    200,
                    "OK",
                    &json!({"ok": true, "job": job, "dispatch": dispatch}),
                ),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "jobs", job_id, "milestones", ms_id, "submit"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.submit_milestone(
                job_id,
                ms_id,
                v["operator_id"].as_str().unwrap_or(""),
                v["proof_notes"].as_str().unwrap_or("").into(),
                v["proof_file"].as_str().unwrap_or("").into(),
            ) {
                Ok((job, dispatch)) => write_http_json(
                    &mut stream,
                    200,
                    "OK",
                    &json!({"ok": true, "job": job, "dispatch": dispatch}),
                ),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "jobs", job_id, "milestones", ms_id, "release"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let approver = v["approver"].as_str().unwrap_or("requester");
            let mut st = state.lock().unwrap();
            match st.release_milestone(job_id, ms_id, approver) {
                Ok((job, payout, dispatch)) => write_http_json(
                    &mut stream,
                    200,
                    "OK",
                    &json!({"ok": true, "job": job, "payout": payout, "dispatch": dispatch}),
                ),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "jobs", job_id, "refund"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let reason = v["reason"].as_str().unwrap_or("cancelled");
            let mut st = state.lock().unwrap();
            match st.refund_job(job_id, reason) {
                Ok(job) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "job": job})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("GET", ["v1", "wallets"]) => {
            let st = state.lock().unwrap();
            write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "wallets": st.snap.wallets}));
        }
        ("POST", ["v1", "wallet", "deposit"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.deposit(
                v["account_id"].as_str().unwrap_or(""),
                v["amount_kes"].as_f64().unwrap_or(0.0),
                v["receipt_ref"].as_str().unwrap_or(""),
                v["rail"].as_str().unwrap_or("mpesa"),
            ) {
                Ok((wallet, wal_hash)) => write_http_json(
                    &mut stream,
                    200,
                    "OK",
                    &json!({"ok": true, "wallet": wallet, "wal_hash": wal_hash}),
                ),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("GET", ["v1", "payouts"]) => {
            let st = state.lock().unwrap();
            write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "payouts": st.snap.payouts}));
        }
        ("POST", ["v1", "payouts", "export"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let only_queued = v["only_queued"].as_bool().unwrap_or(true);
            let mut st = state.lock().unwrap();
            match st.export_payout_batch(only_queued) {
                Ok(res) => write_http_json(&mut stream, 200, "OK", &res),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "payouts", payout_id, "confirm"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.confirm_payout(
                payout_id,
                v["receipt_code"].as_str().unwrap_or(""),
                v["confirmed_by"].as_str().unwrap_or("operator"),
            ) {
                Ok(p) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "payout": p})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("GET", ["v1", "verify-wal"]) => {
            let st = state.lock().unwrap();
            match verify_wal(&st.state_dir) {
                Ok((seq, tip)) => write_http_json(
                    &mut stream,
                    200,
                    "OK",
                    &json!({"ok": true, "verified": true, "wal_seq": seq, "wal_tip": tip}),
                ),
                Err(e) => write_http_json(
                    &mut stream,
                    500,
                    "Internal Server Error",
                    &json!({"ok": false, "verified": false, "error": e}),
                ),
            }
        }
        _ => write_http_json(
            &mut stream,
            404,
            "Not Found",
            &json!({"ok": false, "error": format!("unknown route {} {}", method, path)}),
        ),
    }
}

fn announce_registry(endpoint: &str) {
    let dir = registry_dir();
    let _ = fs::create_dir_all(&dir);
    let rec = json!({
        "schema": "ce-registry/cell@1",
        "cell": "jobs.local",
        "capability": "jobs.local@1",
        "cap": "jobs.local@1",
        "ce_uri": "ce://jobs/local",
        "endpoint": endpoint,
        "local_endpoint": endpoint,
        "pid": std::process::id(),
        "status": "live",
        "updated_unix": now_unix(),
    });
    let p = dir.join("jobs.local.cell.json");
    let tmp = p.with_extension("json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(&rec) {
        if fs::write(&tmp, s + "\n").is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}

pub fn start_server_background(
    state_dir: PathBuf,
    bind_addr: &str,
) -> Result<(String, Arc<Mutex<JobsState>>), String> {
    let mut state = JobsState::open(state_dir)?;
    let listener = TcpListener::bind(bind_addr).map_err(|e| format!("bind {}: {}", bind_addr, e))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let endpoint = format!("http://127.0.0.1:{}", port);
    state.endpoint = endpoint.clone();
    let shared = Arc::new(Mutex::new(state));
    announce_registry(&endpoint);

    let srv = Arc::clone(&shared);
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let st = Arc::clone(&srv);
            thread::spawn(move || handle_http(conn, st));
        }
    });
    Ok((endpoint, shared))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("serve");
    match cmd {
        "serve" => {
            let bind_addr = env::var("CE_JOBS_BIND").unwrap_or_else(|_| "127.0.0.1:0".into());
            let dir = default_state_dir();
            match start_server_background(dir.clone(), &bind_addr) {
                Ok((ep, _)) => {
                    println!(
                        "{}",
                        json!({
                            "ok": true,
                            "cell": "jobs.local@1",
                            "ce_uri": "ce://jobs/local",
                            "endpoint": ep,
                            "state_dir": dir.to_string_lossy(),
                        })
                    );
                    loop {
                        thread::sleep(Duration::from_secs(3600));
                    }
                }
                Err(e) => {
                    eprintln!("[ce-jobs] fatal: {}", e);
                    std::process::exit(1);
                }
            }
        }
        "status" => {
            let p = registry_dir().join("jobs.local.cell.json");
            if let Ok(raw) = fs::read_to_string(&p) {
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    if let Some(ep) = v["endpoint"].as_str() {
                        if let Ok(resp) = ureq::get(&format!("{}/v1/status", ep)).call() {
                            println!("{}", resp.into_string().unwrap_or_default());
                            return;
                        }
                    }
                }
            }
            eprintln!("{{\"ok\":false,\"error\":\"jobs.local@1 not running\"}}");
            std::process::exit(1);
        }
        "verify-wal" => match verify_wal(&default_state_dir()) {
            Ok((seq, tip)) => println!("{}", json!({"ok": true, "verified": true, "wal_seq": seq, "wal_tip": tip})),
            Err(e) => {
                eprintln!("{}", json!({"ok": false, "verified": false, "error": e}));
                std::process::exit(1);
            }
        },
        _ => {
            eprintln!("Usage: ce-jobs [serve | status | verify-wal]");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TC: AtomicU64 = AtomicU64::new(0);
    fn tdir(tag: &str) -> PathBuf {
        let n = TC.fetch_add(1, Ordering::Relaxed);
        let p = env::temp_dir().join(format!("ce-jobs-test-{}-{}-{}", tag, std::process::id(), n));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn full_nairobi_physical_job_escrow_milestone_mpesa_payout_lifecycle() {
        let dir = tdir("lifecycle");
        let reg = tdir("reg");
        env::set_var("CE_CELL_REGISTRY_DIR", &reg);

        let (ep, _st) = start_server_background(dir.clone(), "127.0.0.1:0").unwrap();

        // 1. Refuse unfunded auto_fund job (zero fake money!)
        let bad = ureq::post(&format!("{}/v1/jobs", ep)).send_json(json!({
            "title": "Install solar router",
            "description": "Mount roof CPE in Kilimani",
            "category": "installation",
            "city": "Nairobi",
            "location": "Kilimani, Nairobi",
            "requester_id": "req-leif",
            "requester_name": "Leif",
            "auto_fund": true,
            "milestones": [{"title": "Site visit & mount", "amount_kes": 3500.0}]
        }));
        assert!(bad.is_err());

        // 2. Deposit KES 5,000 via real M-Pesa receipt code
        let dep: Value = ureq::post(&format!("{}/v1/wallet/deposit", ep))
            .send_json(json!({
                "account_id": "req-leif",
                "amount_kes": 5000.0,
                "receipt_ref": "SLK8923XYZ",
                "rail": "mpesa"
            }))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(dep["wallet"]["available_kes_cents"], 500_000);

        // Reject replay of same M-Pesa receipt code!
        assert!(ureq::post(&format!("{}/v1/wallet/deposit", ep))
            .send_json(json!({
                "account_id": "req-leif",
                "amount_kes": 5000.0,
                "receipt_ref": "SLK8923XYZ",
                "rail": "mpesa"
            }))
            .is_err());

        // 3. Create 2-milestone physical job in Nairobi with escrow lock
        let created: Value = ureq::post(&format!("{}/v1/jobs", ep))
            .send_json(json!({
                "title": "Pick up & install ThinkPad SSD in Westlands",
                "description": "Buy 512GB NVMe from River Rd and install on ce-os laptop",
                "category": "hardware_repair",
                "city": "Nairobi",
                "location": "Westlands Hub, Nairobi",
                "currency": "KES",
                "requester_id": "req-leif",
                "requester_name": "Leif",
                "requester_email": "leif@rydenfalk.com",
                "auto_fund": true,
                "milestones": [
                    {"title": "Part pickup + photo receipt", "amount_kes": 1500.0},
                    {"title": "SSD installed & ce-os booted", "amount_kes": 2000.0}
                ]
            }))
            .unwrap()
            .into_json()
            .unwrap();
        let job_id = created["job"]["id"].as_str().unwrap().to_string();
        assert_eq!(created["job"]["status"], "funded");
        assert_eq!(created["job"]["escrow_locked_kes_cents"], 350_000);

        // 4. Operator claims job with real Kenyan M-Pesa phone
        let claimed: Value = ureq::post(&format!("{}/v1/jobs/{}/claim", ep, job_id))
            .send_json(json!({
                "operator_id": "op-daniel",
                "operator_name": "Daniel Kamau",
                "operator_email": "daniel@example.com",
                "operator_phone": "0712345678",
                "payout_rail": "mpesa"
            }))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(claimed["job"]["status"], "claimed");
        assert_eq!(claimed["job"]["assigned_operator_phone"], "+254712345678");

        // Anti-double-claim check!
        assert!(ureq::post(&format!("{}/v1/jobs/{}/claim", ep, job_id))
            .send_json(json!({
                "operator_id": "op-other",
                "operator_name": "Other",
                "operator_phone": "+254799999999",
                "payout_rail": "mpesa"
            }))
            .is_err());

        // 5. Submit real proof file for milestone 1
        let proof_path = dir.join("receipt.txt");
        fs::write(&proof_path, b"NVMe 512GB River Rd receipt #4419").unwrap();
        let sub: Value = ureq::post(&format!("{}/v1/jobs/{}/milestones/ms-1/submit", ep, job_id))
            .send_json(json!({
                "operator_id": "op-daniel",
                "proof_notes": "Picked up SSD, receipt attached",
                "proof_file": proof_path.to_string_lossy()
            }))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(sub["job"]["milestones"][0]["status"], "submitted");
        assert_eq!(
            sub["job"]["milestones"][0]["proof_sha256"].as_str().unwrap().len(),
            64
        );

        // 6. Release milestone 1 -> creates queued M-Pesa payout
        let rel: Value = ureq::post(&format!("{}/v1/jobs/{}/milestones/ms-1/release", ep, job_id))
            .send_json(json!({"approver": "req-leif"}))
            .unwrap()
            .into_json()
            .unwrap();
        let payout_id = rel["payout"]["payout_id"].as_str().unwrap().to_string();
        assert_eq!(rel["payout"]["amount_kes_cents"], 150_000);
        assert_eq!(rel["payout"]["status"], "queued");

        // 7. Export M-Pesa payout CSV batch & confirm M-Pesa receipt
        let batch: Value = ureq::post(&format!("{}/v1/payouts/export", ep))
            .send_json(json!({"only_queued": true}))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(batch["count"], 1);
        assert!(batch["csv"].as_str().unwrap().contains("+254712345678"));

        let conf: Value = ureq::post(&format!("{}/v1/payouts/{}/confirm", ep, payout_id))
            .send_json(json!({"receipt_code": "SLL9912MPX", "confirmed_by": "leif"}))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(conf["payout"]["status"], "confirmed_paid");

        // 8. Verify WAL integrity
        let vwal: Value = ureq::get(&format!("{}/v1/verify-wal", ep))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(vwal["verified"], true);
    }
}
