//! [neon] `ce-mail-server` — Pure-Rust Laptop Local/Relay Email Server & Human Auto-Dispatch Cell
//! (`mail.server.local@1`, `ce://mail/local`).
//!
//! Zero mocks, zero hardcoded ports:
//! - Real RFC 5321 local SMTP receiver (`127.0.0.1:0` by default) saving into durable Maildir (`tmp/new/cur`).
//! - Real RFC 5321 outbound SMTP relay client (direct TCP + optional `AUTH PLAIN` + `STARTTLS`/`SMTPS` via
//!   `openssl s_client` when configured) with durable offline spool (`outbox/pending/`) & automatic retry.
//! - Truthful delivery statuses: NEVER claims `"sent_smtp"` unless a real SMTP server returned `250 OK`.
//! - Real Auto-Dispatch API (`POST /v1/dispatch`): always emails Leif (`leif@rydenfalk.com`) + matching
//!   regional/category local operators AND delivers a structured notification to Kindly's inbox
//!   (`/var/lib/ce-os/messages/inbox.jsonl` / `ce-comms`) with a SHA-256 hash-chained WAL receipt.

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_LEIF_EMAIL: &str = "leif@rydenfalk.com";
const MAX_SMTP_BYTES: usize = 2 * 1024 * 1024;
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

fn hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ce-laptop".into())
}

fn home_dir() -> PathBuf {
    PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/home/defab".into()))
}

fn default_state_dir() -> PathBuf {
    if let Ok(d) = env::var("CE_MAIL_STATE_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    let sys = PathBuf::from("/var/lib/ce-os/mail-server");
    if fs::create_dir_all(&sys).is_ok() {
        return sys;
    }
    home_dir().join(".local/share/ce-os/mail-server")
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

fn leif_email() -> String {
    env::var("CE_MAIL_LEIF_EMAIL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| is_valid_email(s))
        .unwrap_or_else(|| DEFAULT_LEIF_EMAIL.to_string())
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

fn sanitize_header(s: &str) -> String {
    s.replace(['\r', '\n'], " ").trim().to_string()
}

fn is_valid_email(email: &str) -> bool {
    let e = email.trim();
    if e.len() < 5 || e.len() > 254 {
        return false;
    }
    if e.contains(['\r', '\n', ' ', '\t', '<', '>']) {
        return false;
    }
    let Some((local, domain)) = e.split_once('@') else {
        return false;
    };
    !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayConfig {
    #[serde(default)]
    pub smtp_host: String,
    #[serde(default = "default_smtp_port")]
    pub smtp_port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// "plain" | "starttls" | "smtps"
    #[serde(default = "default_tls_mode")]
    pub tls_mode: String,
    #[serde(default)]
    pub from_addr: String,
    /// Optional HTTP proxy or SOCKS5 note; direct TCP is used for SMTP
    #[serde(default)]
    pub allow_sendmail_fallback: bool,
}

fn default_smtp_port() -> u16 {
    587
}

fn default_tls_mode() -> String {
    "starttls".into()
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            smtp_host: String::new(),
            smtp_port: 587,
            username: String::new(),
            password: String::new(),
            tls_mode: "starttls".into(),
            from_addr: format!("dispatch@{}.ce-net.local", hostname()),
            allow_sendmail_fallback: true,
        }
    }
}

impl RelayConfig {
    fn load(state_dir: &Path) -> Self {
        let mut cfg = Self::default();
        let candidates = [
            state_dir.join("relay.json"),
            PathBuf::from("/etc/ce-os/mail/relay.json"),
            home_dir().join(".ce-net/mail-relay.json"),
        ];
        for p in candidates {
            if let Ok(raw) = fs::read_to_string(&p) {
                if let Ok(parsed) = serde_json::from_str::<RelayConfig>(&raw) {
                    cfg = parsed;
                    break;
                }
            }
        }
        if let Ok(v) = env::var("CE_MAIL_SMTP_HOST") {
            if !v.trim().is_empty() {
                cfg.smtp_host = v.trim().to_string();
            }
        }
        if let Ok(v) = env::var("CE_MAIL_SMTP_PORT") {
            if let Ok(p) = v.trim().parse::<u16>() {
                cfg.smtp_port = p;
            }
        }
        if let Ok(v) = env::var("CE_MAIL_SMTP_USER") {
            cfg.username = v.trim().to_string();
        }
        if let Ok(v) = env::var("CE_MAIL_SMTP_PASS") {
            cfg.password = v;
        }
        if let Ok(v) = env::var("CE_MAIL_SMTP_TLS") {
            if !v.trim().is_empty() {
                cfg.tls_mode = v.trim().to_ascii_lowercase();
            }
        }
        if let Ok(v) = env::var("CE_MAIL_FROM") {
            if is_valid_email(&v) {
                cfg.from_addr = v.trim().to_string();
            }
        }
        if !is_valid_email(&cfg.from_addr) {
            cfg.from_addr = format!("dispatch@{}.ce-net.local", hostname());
        }
        cfg
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperatorRecord {
    pub id: String,
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub mpesa_phone: String,
    #[serde(default)]
    pub kindly_handle: String,
    #[serde(default)]
    pub regions: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default = "default_true")]
    pub active: bool,
    #[serde(default)]
    pub role: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchRequest {
    pub capability: String,
    pub subject: String,
    pub body: String,
    #[serde(default = "default_region")]
    pub region: String,
    #[serde(default)]
    pub reference_id: String,
    #[serde(default)]
    pub requester: String,
    #[serde(default)]
    pub extra_recipients: Vec<String>,
    #[serde(default)]
    pub metadata: Value,
    #[serde(default = "default_true")]
    pub include_leif: bool,
    #[serde(default = "default_true")]
    pub notify_kindly: bool,
}

fn default_region() -> String {
    "nairobi".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryAttempt {
    pub recipient: String,
    /// "sent_smtp" | "sent_sendmail" | "queued_offline_retry" | "queued_relay_unconfigured" | "failed"
    pub status: String,
    pub detail: String,
    pub ts: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KindlyNotifyResult {
    pub inbox_written: bool,
    pub inbox_path: String,
    pub comms_notified: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchRecord {
    pub dispatch_id: String,
    pub capability: String,
    pub region: String,
    pub reference_id: String,
    pub requester: String,
    pub from: String,
    pub recipients: Vec<String>,
    pub subject: String,
    pub maildir_file: String,
    pub deliveries: Vec<DeliveryAttempt>,
    pub kindly: KindlyNotifyResult,
    pub receipt_sha256: String,
    pub ts: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingOutboxItem {
    id: String,
    dispatch_id: String,
    from: String,
    recipient: String,
    subject: String,
    eml_file: String,
    attempts: u32,
    last_error: String,
    created_unix: u64,
    next_retry_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WalEntry {
    seq: u64,
    ts: u64,
    event: String,
    prev_hash: String,
    payload: Value,
    entry_hash: String,
}

pub struct MailServerState {
    pub state_dir: PathBuf,
    pub relay: RelayConfig,
    pub operators: Vec<OperatorRecord>,
    pub dispatches: Vec<DispatchRecord>,
    pub wal_seq: u64,
    pub wal_tip: String,
    pub http_endpoint: String,
    pub smtp_endpoint: String,
    pub kindly_inbox_path: PathBuf,
}

impl MailServerState {
    pub fn open(state_dir: PathBuf) -> Result<Self, String> {
        for sub in [
            "maildir/new",
            "maildir/cur",
            "maildir/tmp",
            "outbox/pending",
            "outbox/sent",
        ] {
            fs::create_dir_all(state_dir.join(sub))
                .map_err(|e| format!("create_dir_all {}: {}", sub, e))?;
        }
        let relay = RelayConfig::load(&state_dir);
        let operators = load_or_seed_operators(&state_dir);
        let dispatches = load_dispatches(&state_dir);
        let (wal_seq, wal_tip) = verify_and_load_wal(&state_dir)?;
        Ok(Self {
            state_dir,
            relay,
            operators,
            dispatches,
            wal_seq,
            wal_tip,
            http_endpoint: String::new(),
            smtp_endpoint: String::new(),
            kindly_inbox_path: default_kindly_inbox_path(),
        })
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
        let row = WalEntry {
            seq,
            ts,
            event: event.to_string(),
            prev_hash,
            payload,
            entry_hash: entry_hash.clone(),
        };
        let wal_path = self.state_dir.join("wal.jsonl");
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&wal_path)
            .map_err(|e| format!("open wal: {}", e))?;
        writeln!(f, "{}", serde_json::to_string(&row).unwrap_or_default())
            .map_err(|e| format!("write wal: {}", e))?;
        f.sync_data().ok();
        self.wal_seq = seq;
        self.wal_tip = entry_hash.clone();
        Ok(entry_hash)
    }

    fn save_operators(&self) {
        let p = self.state_dir.join("operators.json");
        let tmp = p.with_extension("json.tmp");
        if let Ok(raw) = serde_json::to_string_pretty(&self.operators) {
            if fs::write(&tmp, raw + "\n").is_ok() {
                let _ = fs::rename(&tmp, &p);
            }
        }
    }

    fn save_dispatches(&self) {
        let p = self.state_dir.join("dispatches.json");
        let tmp = p.with_extension("json.tmp");
        let slice = if self.dispatches.len() > 500 {
            &self.dispatches[self.dispatches.len() - 500..]
        } else {
            &self.dispatches[..]
        };
        if let Ok(raw) = serde_json::to_string_pretty(slice) {
            if fs::write(&tmp, raw + "\n").is_ok() {
                let _ = fs::rename(&tmp, &p);
            }
        }
    }

    fn write_maildir(&self, tag: &str, eml: &str) -> Result<String, String> {
        let filename = format!("{}.{}.{}.eml", now_millis(), std::process::id(), tag);
        let tmp_p = self.state_dir.join("maildir/tmp").join(&filename);
        let new_p = self.state_dir.join("maildir/new").join(&filename);
        fs::write(&tmp_p, eml).map_err(|e| format!("maildir write tmp: {}", e))?;
        fs::rename(&tmp_p, &new_p).map_err(|e| format!("maildir rename new: {}", e))?;
        Ok(new_p.to_string_lossy().to_string())
    }

    fn resolve_recipients(&self, req: &DispatchRequest) -> Vec<String> {
        let mut out = BTreeSet::new();
        if req.include_leif {
            out.insert(leif_email());
        }
        let region_lc = req.region.trim().to_ascii_lowercase();
        let cap_lc = req.capability.trim().to_ascii_lowercase();
        for op in &self.operators {
            if !op.active || !is_valid_email(&op.email) {
                continue;
            }
            let region_match = op.regions.is_empty()
                || op.regions.iter().any(|r| {
                    let rl = r.to_ascii_lowercase();
                    rl == "*" || rl == "global" || rl == region_lc || region_lc.contains(&rl)
                });
            let cap_match = op.capabilities.is_empty()
                || op.capabilities.iter().any(|c| {
                    let cl = c.to_ascii_lowercase();
                    cl == "*"
                        || cl == cap_lc
                        || cap_lc.starts_with(&cl)
                        || (cl.ends_with(".*") && cap_lc.starts_with(cl.trim_end_matches(".*")))
                });
            if region_match && cap_match {
                out.insert(op.email.trim().to_string());
            }
        }
        for e in &req.extra_recipients {
            if is_valid_email(e) {
                out.insert(e.trim().to_string());
            }
        }
        out.into_iter().collect()
    }

    pub fn dispatch(&mut self, req: DispatchRequest) -> Result<DispatchRecord, String> {
        if req.subject.trim().is_empty() {
            return Err("subject is required".into());
        }
        if req.body.trim().is_empty() {
            return Err("body is required".into());
        }
        let recipients = self.resolve_recipients(&req);
        if recipients.is_empty() {
            return Err("no valid recipients resolved".into());
        }

        let ts = now_unix();
        let dispatch_id = format!(
            "disp-{}-{}",
            ts,
            &sha256_hex(format!("{}:{}:{}", req.capability, req.reference_id, now_millis()).as_bytes())[..8]
        );
        let from = self.relay.from_addr.clone();
        let subj = sanitize_header(&format!(
            "[ce-net DISPATCH][{}][{}] {}",
            req.capability,
            if req.reference_id.is_empty() {
                &dispatch_id
            } else {
                &req.reference_id
            },
            req.subject
        ));

        let full_body = format!(
            "{}\n\n---\nce-net Human Capability Dispatch\nDispatch ID: {}\nCapability:  {}\nRegion:      {}\nReference:   {}\nRequester:   {}\nOrigin Node: {}\nTimestamp:   {}\nMetadata:    {}\n",
            req.body.trim(),
            dispatch_id,
            req.capability,
            req.region,
            req.reference_id,
            if req.requester.is_empty() { "local-user" } else { &req.requester },
            hostname(),
            ts,
            serde_json::to_string(&req.metadata).unwrap_or_else(|_| "{}".into()),
        );

        let eml = build_rfc5322_message(
            &from,
            &recipients,
            &subj,
            &full_body,
            &dispatch_id,
            &req.capability,
        );
        let maildir_file = self.write_maildir(&dispatch_id, &eml)?;

        let mut deliveries = Vec::new();
        for rcpt in &recipients {
            let attempt = deliver_or_spool(&self.state_dir, &self.relay, &dispatch_id, &from, rcpt, &subj, &eml);
            deliveries.push(attempt);
        }

        let kindly = if req.notify_kindly {
            notify_kindly_inbox(&self.kindly_inbox_path, &dispatch_id, &req, &recipients, &deliveries)
        } else {
            KindlyNotifyResult {
                inbox_written: false,
                inbox_path: String::new(),
                comms_notified: false,
                detail: "notify_kindly=false".into(),
            }
        };

        let receipt_sha256 = self.append_wal(
            "dispatch",
            json!({
                "dispatch_id": dispatch_id,
                "capability": req.capability,
                "region": req.region,
                "reference_id": req.reference_id,
                "recipients": recipients,
                "deliveries": deliveries,
                "kindly_inbox_written": kindly.inbox_written,
            }),
        )?;

        let rec = DispatchRecord {
            dispatch_id,
            capability: req.capability,
            region: req.region,
            reference_id: req.reference_id,
            requester: req.requester,
            from,
            recipients,
            subject: subj,
            maildir_file,
            deliveries,
            kindly,
            receipt_sha256,
            ts,
        };
        self.dispatches.push(rec.clone());
        self.save_dispatches();
        Ok(rec)
    }

    pub fn flush_outbox(&mut self) -> Value {
        let pending_dir = self.state_dir.join("outbox/pending");
        let sent_dir = self.state_dir.join("outbox/sent");
        let mut attempted = 0u32;
        let mut delivered = 0u32;
        let mut still_pending = 0u32;

        let Ok(rd) = fs::read_dir(&pending_dir) else {
            return json!({"ok": true, "attempted": 0, "delivered": 0, "pending": 0});
        };
        let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        files.sort();

        for p in files {
            if p.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&p) else {
                continue;
            };
            let Ok(mut item) = serde_json::from_str::<PendingOutboxItem>(&raw) else {
                continue;
            };
            let eml_path = PathBuf::from(&item.eml_file);
            let Ok(eml) = fs::read_to_string(&eml_path) else {
                continue;
            };
            attempted += 1;
            match try_real_outbound_delivery(&self.relay, &item.from, &item.recipient, &eml) {
                Ok((mode, detail)) => {
                    delivered += 1;
                    let _ = fs::rename(&p, sent_dir.join(p.file_name().unwrap()));
                    if let Some(en) = eml_path.file_name() {
                        let _ = fs::rename(&eml_path, sent_dir.join(en));
                    }
                    let _ = self.append_wal(
                        "outbox_delivered",
                        json!({
                            "id": item.id,
                            "dispatch_id": item.dispatch_id,
                            "recipient": item.recipient,
                            "mode": mode,
                            "detail": detail,
                        }),
                    );
                }
                Err(err) => {
                    still_pending += 1;
                    item.attempts += 1;
                    item.last_error = err;
                    let backoff = (15u64 * (1u64 << item.attempts.min(6))).min(900);
                    item.next_retry_unix = now_unix() + backoff;
                    if let Ok(s) = serde_json::to_string_pretty(&item) {
                        let _ = fs::write(&p, s + "\n");
                    }
                }
            }
        }
        json!({
            "ok": true,
            "attempted": attempted,
            "delivered": delivered,
            "pending": still_pending,
        })
    }

    pub fn pending_count(&self) -> usize {
        fs::read_dir(self.state_dir.join("outbox/pending"))
            .ok()
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
                    .count()
            })
            .unwrap_or(0)
    }

    pub fn maildir_list(&self) -> Vec<Value> {
        let mut items = Vec::new();
        for sub in ["maildir/new", "maildir/cur"] {
            if let Ok(rd) = fs::read_dir(self.state_dir.join(sub)) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_file() {
                        let meta = ent.metadata().ok();
                        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                        let raw = fs::read_to_string(&p).unwrap_or_default();
                        let subject = raw
                            .lines()
                            .find(|l| l.to_ascii_lowercase().starts_with("subject:"))
                            .map(|l| l[8..].trim().to_string())
                            .unwrap_or_default();
                        let to = raw
                            .lines()
                            .find(|l| l.to_ascii_lowercase().starts_with("to:"))
                            .map(|l| l[3..].trim().to_string())
                            .unwrap_or_default();
                        items.push(json!({
                            "folder": sub,
                            "file": p.file_name().and_then(|s| s.to_str()).unwrap_or(""),
                            "size_bytes": size,
                            "to": to,
                            "subject": subject,
                        }));
                    }
                }
            }
        }
        items.sort_by(|a, b| b["file"].as_str().cmp(&a["file"].as_str()));
        items.truncate(100);
        items
    }
}

fn load_or_seed_operators(state_dir: &Path) -> Vec<OperatorRecord> {
    let p = state_dir.join("operators.json");
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(ops) = serde_json::from_str::<Vec<OperatorRecord>>(&raw) {
            if !ops.is_empty() {
                return ops;
            }
        }
    }
    let seeded = vec![OperatorRecord {
        id: "op-leif".into(),
        name: "Leif Rydenfalk".into(),
        email: leif_email(),
        mpesa_phone: String::new(),
        kindly_handle: "@leif".into(),
        regions: vec!["global".into(), "nairobi".into(), "stockholm".into()],
        capabilities: vec!["*".into()],
        active: true,
        role: "founder".into(),
    }];
    if let Ok(raw) = serde_json::to_string_pretty(&seeded) {
        let _ = fs::write(&p, raw + "\n");
    }
    seeded
}

fn load_dispatches(state_dir: &Path) -> Vec<DispatchRecord> {
    let p = state_dir.join("dispatches.json");
    fs::read_to_string(&p)
        .ok()
        .and_then(|r| serde_json::from_str(&r).ok())
        .unwrap_or_default()
}

pub fn verify_and_load_wal(state_dir: &Path) -> Result<(u64, String), String> {
    let wal_path = state_dir.join("wal.jsonl");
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
        let row: WalEntry =
            serde_json::from_str(t).map_err(|e| format!("corrupt wal line {}: {}", idx + 1, e))?;
        if row.seq != seq + 1 {
            return Err(format!("wal sequence mismatch at line {}", idx + 1));
        }
        if row.prev_hash != prev {
            return Err(format!("wal prev_hash mismatch at line {}", idx + 1));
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
            return Err(format!("wal hash tamper detected at line {}", idx + 1));
        }
        seq = row.seq;
        prev = row.entry_hash;
    }
    Ok((seq, prev))
}

pub fn build_rfc5322_message(
    from: &str,
    to: &[String],
    subject: &str,
    body: &str,
    dispatch_id: &str,
    capability: &str,
) -> String {
    let msg_id = format!("<{}@{}.ce-net.local>", dispatch_id, hostname());
    let to_hdr = to
        .iter()
        .map(|s| sanitize_header(s))
        .collect::<Vec<_>>()
        .join(", ");
    let clean_body = body.replace("\r\n", "\n").replace('\n', "\r\n");
    format!(
        "From: ce-net Dispatch <{from}>\r\n\
         To: {to_hdr}\r\n\
         Subject: {subj}\r\n\
         Message-ID: {msg_id}\r\n\
         X-CE-Dispatch-ID: {disp}\r\n\
         X-CE-Capability: {cap}\r\n\
         MIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         \r\n\
         {clean_body}\r\n",
        from = sanitize_header(from),
        to_hdr = to_hdr,
        subj = sanitize_header(subject),
        msg_id = msg_id,
        disp = sanitize_header(dispatch_id),
        cap = sanitize_header(capability),
        clean_body = clean_body
    )
}

fn dot_stuff(eml: &str) -> String {
    let mut out = String::with_capacity(eml.len() + 32);
    for line in eml.split("\r\n") {
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out
}

fn read_smtp_reply<R: BufRead>(reader: &mut R) -> Result<(u16, String), String> {
    let mut full = String::new();
    let mut code = 0u16;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("smtp read error: {}", e))?;
        if n == 0 {
            return Err("smtp connection closed unexpectedly".into());
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        full.push_str(trimmed);
        full.push('\n');
        if trimmed.len() >= 3 {
            code = trimmed[..3].parse().unwrap_or(0);
            if trimmed.len() == 3 || trimmed.as_bytes()[3] == b' ' {
                break;
            }
        } else {
            break;
        }
    }
    Ok((code, full.trim().to_string()))
}

fn send_smtp_cmd<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    cmd: &str,
) -> Result<(u16, String), String> {
    writer
        .write_all(cmd.as_bytes())
        .and_then(|_| writer.write_all(b"\r\n"))
        .and_then(|_| writer.flush())
        .map_err(|e| format!("smtp write error: {}", e))?;
    read_smtp_reply(reader)
}

pub fn send_via_smtp_plain(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    from: &str,
    rcpt: &str,
    eml: &str,
) -> Result<String, String> {
    let addr = format!("{}:{}", host, port);
    let stream = TcpStream::connect(&addr).map_err(|e| format!("connect {}: {}", addr, e))?;
    stream.set_read_timeout(Some(Duration::from_secs(12))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(12))).ok();
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut writer = stream;

    let (c, msg) = read_smtp_reply(&mut reader)?;
    if c != 220 {
        return Err(format!("expected 220 greeting, got {}: {}", c, msg));
    }
    let (c, msg) = send_smtp_cmd(&mut reader, &mut writer, &format!("EHLO {}.ce-net.local", hostname()))?;
    if c != 250 {
        return Err(format!("EHLO rejected {}: {}", c, msg));
    }
    if !username.is_empty() {
        let auth_raw = format!("\0{}\0{}", username, password);
        let b64 = base64::engine::general_purpose::STANDARD.encode(auth_raw.as_bytes());
        let (c, msg) = send_smtp_cmd(&mut reader, &mut writer, &format!("AUTH PLAIN {}", b64))?;
        if c != 235 {
            return Err(format!("AUTH PLAIN rejected {}: {}", c, msg));
        }
    }
    let (c, msg) = send_smtp_cmd(&mut reader, &mut writer, &format!("MAIL FROM:<{}>", sanitize_header(from)))?;
    if c != 250 {
        return Err(format!("MAIL FROM rejected {}: {}", c, msg));
    }
    let (c, msg) = send_smtp_cmd(&mut reader, &mut writer, &format!("RCPT TO:<{}>", sanitize_header(rcpt)))?;
    if c != 250 && c != 251 {
        return Err(format!("RCPT TO rejected {}: {}", c, msg));
    }
    let (c, msg) = send_smtp_cmd(&mut reader, &mut writer, "DATA")?;
    if c != 354 {
        return Err(format!("DATA rejected {}: {}", c, msg));
    }
    let stuffed = dot_stuff(eml);
    writer
        .write_all(stuffed.as_bytes())
        .and_then(|_| writer.write_all(b".\r\n"))
        .and_then(|_| writer.flush())
        .map_err(|e| format!("DATA write error: {}", e))?;
    let (c, msg) = read_smtp_reply(&mut reader)?;
    if c != 250 {
        return Err(format!("DATA finalize rejected {}: {}", c, msg));
    }
    let _ = send_smtp_cmd(&mut reader, &mut writer, "QUIT");
    Ok(format!("smtp {} -> 250 {}", addr, msg))
}

fn send_via_smtp_openssl(
    cfg: &RelayConfig,
    from: &str,
    rcpt: &str,
    eml: &str,
) -> Result<String, String> {
    let mut args = vec!["s_client".to_string(), "-quiet".to_string(), "-crlf".to_string()];
    if cfg.tls_mode == "starttls" {
        args.push("-starttls".into());
        args.push("smtp".into());
    }
    args.push("-connect".into());
    args.push(format!("{}:{}", cfg.smtp_host, cfg.smtp_port));

    let mut child = Command::new("openssl")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn openssl s_client: {}", e))?;

    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let mut script = format!("EHLO {}.ce-net.local\r\n", hostname());
    if !cfg.username.is_empty() {
        let auth_raw = format!("\0{}\0{}", cfg.username, cfg.password);
        let b64 = base64::engine::general_purpose::STANDARD.encode(auth_raw.as_bytes());
        script.push_str(&format!("AUTH PLAIN {}\r\n", b64));
    }
    script.push_str(&format!("MAIL FROM:<{}>\r\n", sanitize_header(from)));
    script.push_str(&format!("RCPT TO:<{}>\r\n", sanitize_header(rcpt)));
    script.push_str("DATA\r\n");
    script.push_str(&dot_stuff(eml));
    script.push_str(".\r\nQUIT\r\n");

    let _ = stdin.write_all(script.as_bytes());
    drop(stdin);

    let out = child
        .wait_with_output()
        .map_err(|e| format!("openssl wait: {}", e))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let mut saw_data_354 = false;
    let mut accepted_after_data = false;
    let mut rejected = false;
    for line in stdout.lines() {
        let t = line.trim();
        if t.starts_with("354") {
            saw_data_354 = true;
        } else if saw_data_354 && t.starts_with("250") {
            accepted_after_data = true;
        } else if (t.starts_with('4') || t.starts_with('5'))
            && t.len() >= 3
            && t.as_bytes()[1].is_ascii_digit()
            && t.as_bytes()[2].is_ascii_digit()
        {
            rejected = true;
        }
    }
    if saw_data_354 && accepted_after_data && !rejected {
        Ok(format!(
            "smtp-tls {}:{} accepted",
            cfg.smtp_host, cfg.smtp_port
        ))
    } else {
        Err(format!(
            "smtp-tls failed: {} {}",
            stdout.trim(),
            stderr.trim()
        ))
    }
}

fn try_real_outbound_delivery(
    cfg: &RelayConfig,
    from: &str,
    rcpt: &str,
    eml: &str,
) -> Result<(String, String), String> {
    if !cfg.smtp_host.trim().is_empty() {
        let res = if cfg.tls_mode == "plain" || cfg.tls_mode == "none" {
            send_via_smtp_plain(
                &cfg.smtp_host,
                cfg.smtp_port,
                &cfg.username,
                &cfg.password,
                from,
                rcpt,
                eml,
            )
        } else {
            send_via_smtp_openssl(cfg, from, rcpt, eml)
        };
        return res.map(|d| ("sent_smtp".to_string(), d));
    }

    if cfg.allow_sendmail_fallback {
        for bin in ["/usr/bin/msmtp", "/usr/sbin/sendmail"] {
            if Path::new(bin).is_file() {
                if let Ok(mut child) = Command::new(bin)
                    .args(["-f", from, rcpt])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                {
                    if let Some(mut st) = child.stdin.take() {
                        let _ = st.write_all(eml.as_bytes());
                    }
                    if let Ok(o) = child.wait_with_output() {
                        if o.status.success() {
                            return Ok((
                                "sent_sendmail".into(),
                                format!("delivered via {}", bin),
                            ));
                        }
                    }
                }
            }
        }
    }

    Err("no SMTP relay configured (set CE_MAIL_SMTP_HOST or /etc/ce-os/mail/relay.json)".into())
}

fn deliver_or_spool(
    state_dir: &Path,
    cfg: &RelayConfig,
    dispatch_id: &str,
    from: &str,
    rcpt: &str,
    subject: &str,
    eml: &str,
) -> DeliveryAttempt {
    let ts = now_unix();
    match try_real_outbound_delivery(cfg, from, rcpt, eml) {
        Ok((status, detail)) => DeliveryAttempt {
            recipient: rcpt.to_string(),
            status,
            detail,
            ts,
        },
        Err(err) => {
            let item_id = format!(
                "{}-{}",
                dispatch_id,
                &sha256_hex(rcpt.as_bytes())[..8]
            );
            let pending_dir = state_dir.join("outbox/pending");
            let eml_path = pending_dir.join(format!("{}.eml", item_id));
            let meta_path = pending_dir.join(format!("{}.json", item_id));
            let _ = fs::write(&eml_path, eml);
            let pending = PendingOutboxItem {
                id: item_id,
                dispatch_id: dispatch_id.to_string(),
                from: from.to_string(),
                recipient: rcpt.to_string(),
                subject: subject.to_string(),
                eml_file: eml_path.to_string_lossy().to_string(),
                attempts: 1,
                last_error: err.clone(),
                created_unix: ts,
                next_retry_unix: ts + 30,
            };
            if let Ok(s) = serde_json::to_string_pretty(&pending) {
                let _ = fs::write(&meta_path, s + "\n");
            }
            let status = if cfg.smtp_host.trim().is_empty() {
                "queued_relay_unconfigured".to_string()
            } else {
                "queued_offline_retry".to_string()
            };
            DeliveryAttempt {
                recipient: rcpt.to_string(),
                status,
                detail: err,
                ts,
            }
        }
    }
}

fn default_kindly_inbox_path() -> PathBuf {
    if let Ok(p) = env::var("CE_KINDLY_INBOX_PATH") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    let sys = PathBuf::from("/var/lib/ce-os/messages/inbox.jsonl");
    if sys.parent().map(|d| fs::create_dir_all(d).is_ok()).unwrap_or(false)
        && OpenOptions::new().create(true).append(true).open(&sys).is_ok()
    {
        sys
    } else {
        home_dir().join(".local/share/ce-chat/inbox.jsonl")
    }
}

fn notify_kindly_inbox(
    inbox_path: &Path,
    dispatch_id: &str,
    req: &DispatchRequest,
    recipients: &[String],
    deliveries: &[DeliveryAttempt],
) -> KindlyNotifyResult {
    if let Some(par) = inbox_path.parent() {
        let _ = fs::create_dir_all(par);
    }

    let summary_status = deliveries
        .iter()
        .map(|d| format!("{}:{}", d.recipient, d.status))
        .collect::<Vec<_>>()
        .join(", ");

    let record = json!({
        "id": format!("kindly-{}", dispatch_id),
        "dispatch_id": dispatch_id,
        "from": "mail.server.local@1",
        "from_name": "Human Dispatch · ce-net",
        "sender": "Human Dispatch · ce-net",
        "to": "kindly",
        "contact_id": "kindly",
        "capability": req.capability,
        "region": req.region,
        "reference_id": req.reference_id,
        "recipients": recipients,
        "text": format!(
            "[DISPATCH {}] {} ({})\n{}\nEmail status: {}",
            req.capability, req.subject, req.region, req.body.trim(), summary_status
        ),
        "badge": format!("dispatch · {}", req.capability),
        "ts": now_unix(),
    });

    let inbox_written = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&inbox_path)
        .and_then(|mut f| writeln!(f, "{}", serde_json::to_string(&record).unwrap_or_default()))
        .is_ok();

    // Also notify local ce-comms hub if registered in cell-registry
    let mut comms_notified = false;
    let mut detail = if inbox_written {
        format!("written to {}", inbox_path.display())
    } else {
        format!("failed writing {}", inbox_path.display())
    };

    if let Some(comms_ep) = lookup_registry_endpoint("ce-comms") {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_millis(800))
            .timeout_read(Duration::from_millis(1200))
            .build();
        let url = format!("{}/v1/messages", comms_ep.trim_end_matches('/'));
        if let Ok(resp) = agent.post(&url).send_json(record.clone()) {
            if resp.status() < 300 {
                comms_notified = true;
                detail.push_str(&format!("; ce-comms {}", resp.status()));
            }
        }
    }

    KindlyNotifyResult {
        inbox_written,
        inbox_path: inbox_path.to_string_lossy().to_string(),
        comms_notified,
        detail,
    }
}

fn lookup_registry_endpoint(cap_hint: &str) -> Option<String> {
    let dir = registry_dir();
    let rd = fs::read_dir(dir).ok()?;
    for ent in rd.flatten() {
        let p = ent.path();
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let cap = v["capability"]
                    .as_str()
                    .or_else(|| v["cap"].as_str())
                    .or_else(|| v["cell"].as_str())
                    .unwrap_or("");
                if cap.contains(cap_hint) {
                    if let Some(ep) = v["endpoint"].as_str() {
                        if !ep.is_empty() {
                            return Some(ep.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

/// Real RFC 5321 local SMTP server handler.
fn handle_smtp_client(mut stream: TcpStream, state: Arc<Mutex<MailServerState>>) {
    stream.set_read_timeout(Some(Duration::from_secs(30))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(30))).ok();
    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);

    let greet = format!(
        "220 {}.ce-net.local ESMTP mail.server.local@1 ready\r\n",
        hostname()
    );
    if stream.write_all(greet.as_bytes()).is_err() {
        return;
    }

    let mut mail_from: Option<String> = None;
    let mut rcpt_to: Vec<String> = Vec::new();
    let mut line = String::new();

    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        let cmd_line = line.trim_end_matches(['\r', '\n']);
        let upper = cmd_line.to_ascii_uppercase();

        if upper.starts_with("EHLO ") || upper == "EHLO" {
            let resp = format!(
                "250-{}.ce-net.local Hello\r\n250-SIZE {}\r\n250-8BITMIME\r\n250 OK\r\n",
                hostname(),
                MAX_SMTP_BYTES
            );
            let _ = stream.write_all(resp.as_bytes());
        } else if upper.starts_with("HELO ") || upper == "HELO" {
            let resp = format!("250 {}.ce-net.local Hello\r\n", hostname());
            let _ = stream.write_all(resp.as_bytes());
        } else if upper.starts_with("MAIL FROM:") {
            let addr = cmd_line[10..]
                .trim()
                .trim_start_matches('<')
                .split('>')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            mail_from = Some(addr);
            rcpt_to.clear();
            let _ = stream.write_all(b"250 2.1.0 Originator OK\r\n");
        } else if upper.starts_with("RCPT TO:") {
            let addr = cmd_line[8..]
                .trim()
                .trim_start_matches('<')
                .split('>')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if addr.is_empty() || addr.len() > 254 {
                let _ = stream.write_all(b"501 5.1.3 Invalid recipient\r\n");
            } else {
                rcpt_to.push(addr);
                let _ = stream.write_all(b"250 2.1.5 Recipient OK\r\n");
            }
        } else if upper == "DATA" {
            if mail_from.is_none() || rcpt_to.is_empty() {
                let _ = stream.write_all(b"503 5.5.1 Need MAIL FROM and RCPT TO first\r\n");
                continue;
            }
            let _ = stream.write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n");
            let mut data_buf = String::new();
            let mut exceeded = false;
            loop {
                let mut dline = String::new();
                let Ok(dn) = reader.read_line(&mut dline) else {
                    return;
                };
                if dn == 0 {
                    return;
                }
                if dline == ".\r\n" || dline == ".\n" {
                    break;
                }
                if data_buf.len() + dline.len() > MAX_SMTP_BYTES {
                    exceeded = true;
                } else if !exceeded {
                    if let Some(stripped) = dline.strip_prefix("..") {
                        data_buf.push('.');
                        data_buf.push_str(stripped);
                    } else {
                        data_buf.push_str(&dline);
                    }
                }
            }
            if exceeded {
                let _ = stream.write_all(b"552 5.3.4 Message size exceeds limit\r\n");
            } else {
                let id_tag = format!("smtp-{}", &sha256_hex(data_buf.as_bytes())[..10]);
                let mut guard = state.lock().unwrap();
                match guard.write_maildir(&id_tag, &data_buf) {
                    Ok(path) => {
                        let _ = guard.append_wal(
                            "smtp_received",
                            json!({
                                "id": id_tag,
                                "mail_from": mail_from.clone().unwrap_or_default(),
                                "rcpt_to": rcpt_to,
                                "bytes": data_buf.len(),
                                "maildir_file": path,
                            }),
                        );
                        let resp = format!("250 2.0.0 Queued as {}\r\n", id_tag);
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    Err(e) => {
                        let resp = format!("451 4.3.0 Storage failure: {}\r\n", sanitize_header(&e));
                        let _ = stream.write_all(resp.as_bytes());
                    }
                }
            }
            mail_from = None;
            rcpt_to.clear();
        } else if upper == "RSET" {
            mail_from = None;
            rcpt_to.clear();
            let _ = stream.write_all(b"250 2.0.0 Reset OK\r\n");
        } else if upper == "NOOP" {
            let _ = stream.write_all(b"250 2.0.0 OK\r\n");
        } else if upper.starts_with("VRFY") {
            let _ = stream.write_all(b"252 2.5.0 Cannot VRFY user, will accept message\r\n");
        } else if upper == "QUIT" {
            let _ = stream.write_all(b"221 2.0.0 Bye\r\n");
            break;
        } else {
            let _ = stream.write_all(b"500 5.5.1 Unrecognized command\r\n");
        }
    }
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
    let mut content_len: usize = 0;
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

fn handle_http_client(mut stream: TcpStream, state: Arc<Mutex<MailServerState>>) {
    let Some((method, path_full, body)) = read_http_request(&mut stream) else {
        return;
    };
    let path = path_full.split('?').next().unwrap_or(&path_full);

    match (method.as_str(), path) {
        ("GET", "/health") | ("GET", "/v1/status") => {
            let st = state.lock().unwrap();
            let v = json!({
                "ok": true,
                "cell": "mail.server.local@1",
                "ce_uri": "ce://mail/local",
                "http_endpoint": st.http_endpoint,
                "smtp_endpoint": st.smtp_endpoint,
                "leif_email": leif_email(),
                "relay_configured": !st.relay.smtp_host.is_empty(),
                "relay_host": st.relay.smtp_host,
                "relay_port": st.relay.smtp_port,
                "operators_count": st.operators.len(),
                "dispatches_count": st.dispatches.len(),
                "outbox_pending": st.pending_count(),
                "wal_seq": st.wal_seq,
                "wal_tip": st.wal_tip,
            });
            write_http_json(&mut stream, 200, "OK", &v);
        }
        ("GET", "/v1/operators") => {
            let st = state.lock().unwrap();
            write_http_json(
                &mut stream,
                200,
                "OK",
                &json!({"ok": true, "operators": st.operators}),
            );
        }
        ("POST", "/v1/operators") => {
            match serde_json::from_str::<OperatorRecord>(&body) {
                Ok(mut op) => {
                    if !is_valid_email(&op.email) {
                        write_http_json(
                            &mut stream,
                            400,
                            "Bad Request",
                            &json!({"ok": false, "error": "invalid operator email"}),
                        );
                        return;
                    }
                    if op.id.trim().is_empty() {
                        op.id = format!("op-{}", &sha256_hex(op.email.as_bytes())[..8]);
                    }
                    let mut st = state.lock().unwrap();
                    st.operators.retain(|x| x.id != op.id);
                    st.operators.push(op.clone());
                    st.save_operators();
                    let _ = st.append_wal("operator_upsert", json!({"id": op.id, "email": op.email}));
                    write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "operator": op}));
                }
                Err(e) => {
                    write_http_json(
                        &mut stream,
                        400,
                        "Bad Request",
                        &json!({"ok": false, "error": format!("invalid json: {}", e)}),
                    );
                }
            }
        }
        ("GET", "/v1/dispatches") => {
            let st = state.lock().unwrap();
            write_http_json(
                &mut stream,
                200,
                "OK",
                &json!({"ok": true, "dispatches": st.dispatches}),
            );
        }
        ("GET", "/v1/maildir") => {
            let st = state.lock().unwrap();
            write_http_json(
                &mut stream,
                200,
                "OK",
                &json!({"ok": true, "messages": st.maildir_list()}),
            );
        }
        ("POST", "/v1/dispatch") | ("POST", "/v1/send") => {
            match serde_json::from_str::<DispatchRequest>(&body) {
                Ok(req) => {
                    let mut st = state.lock().unwrap();
                    match st.dispatch(req) {
                        Ok(rec) => write_http_json(
                            &mut stream,
                            200,
                            "OK",
                            &json!({"ok": true, "dispatch": rec}),
                        ),
                        Err(e) => write_http_json(
                            &mut stream,
                            400,
                            "Bad Request",
                            &json!({"ok": false, "error": e}),
                        ),
                    }
                }
                Err(e) => write_http_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({"ok": false, "error": format!("invalid dispatch json: {}", e)}),
                ),
            }
        }
        ("POST", "/v1/flush") => {
            let mut st = state.lock().unwrap();
            let res = st.flush_outbox();
            write_http_json(&mut stream, 200, "OK", &res);
        }
        ("POST", "/v1/relay") => {
            match serde_json::from_str::<RelayConfig>(&body) {
                Ok(cfg) => {
                    let mut st = state.lock().unwrap();
                    st.relay = cfg.clone();
                    let p = st.state_dir.join("relay.json");
                    if let Ok(s) = serde_json::to_string_pretty(&cfg) {
                        if fs::write(&p, s + "\n").is_ok() {
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
                            }
                        }
                    }
                    let _ = st.append_wal(
                        "relay_updated",
                        json!({"smtp_host": cfg.smtp_host, "smtp_port": cfg.smtp_port, "tls_mode": cfg.tls_mode}),
                    );
                    write_http_json(
                        &mut stream,
                        200,
                        "OK",
                        &json!({"ok": true, "relay_host": cfg.smtp_host, "relay_port": cfg.smtp_port}),
                    );
                }
                Err(e) => write_http_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({"ok": false, "error": format!("invalid relay config: {}", e)}),
                ),
            }
        }
        ("GET", "/v1/verify-wal") => {
            let st = state.lock().unwrap();
            match verify_and_load_wal(&st.state_dir) {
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

fn announce_registry(http_ep: &str, smtp_ep: &str) {
    let dir = registry_dir();
    let _ = fs::create_dir_all(&dir);
    let rec = json!({
        "schema": "ce-registry/cell@1",
        "cell": "mail.server.local",
        "capability": "mail.server.local@1",
        "cap": "mail.server.local@1",
        "ce_uri": "ce://mail/local",
        "endpoint": http_ep,
        "local_endpoint": http_ep,
        "smtp_endpoint": smtp_ep,
        "pid": std::process::id(),
        "status": "live",
        "updated_unix": now_unix(),
    });
    let p = dir.join("mail.server.local.cell.json");
    let tmp = p.with_extension("json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(&rec) {
        if fs::write(&tmp, s + "\n").is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}

pub fn start_server_background(
    state_dir: PathBuf,
    http_bind: &str,
    smtp_bind: &str,
) -> Result<(String, String, Arc<Mutex<MailServerState>>), String> {
    let mut state = MailServerState::open(state_dir)?;
    let http_listener =
        TcpListener::bind(http_bind).map_err(|e| format!("bind http {}: {}", http_bind, e))?;
    let smtp_listener =
        TcpListener::bind(smtp_bind).map_err(|e| format!("bind smtp {}: {}", smtp_bind, e))?;
    let http_addr = http_listener.local_addr().map_err(|e| e.to_string())?;
    let smtp_addr = smtp_listener.local_addr().map_err(|e| e.to_string())?;
    let http_ep = format!("http://127.0.0.1:{}", http_addr.port());
    let smtp_ep = format!("127.0.0.1:{}", smtp_addr.port());
    state.http_endpoint = http_ep.clone();
    state.smtp_endpoint = smtp_ep.clone();

    let shared = Arc::new(Mutex::new(state));
    announce_registry(&http_ep, &smtp_ep);

    // SMTP accept loop
    let smtp_state = Arc::clone(&shared);
    thread::spawn(move || {
        for conn in smtp_listener.incoming().flatten() {
            let st = Arc::clone(&smtp_state);
            thread::spawn(move || handle_smtp_client(conn, st));
        }
    });

    // HTTP accept loop
    let http_state = Arc::clone(&shared);
    thread::spawn(move || {
        for conn in http_listener.incoming().flatten() {
            let st = Arc::clone(&http_state);
            thread::spawn(move || handle_http_client(conn, st));
        }
    });

    // Background outbox retry loop (every 30s)
    let retry_state = Arc::clone(&shared);
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(30));
        let mut st = retry_state.lock().unwrap();
        if !st.relay.smtp_host.is_empty() && st.pending_count() > 0 {
            let _ = st.flush_outbox();
        }
    });

    Ok((http_ep, smtp_ep, shared))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("serve");

    match cmd {
        "serve" => {
            let http_bind = env::var("CE_MAIL_HTTP_BIND").unwrap_or_else(|_| "127.0.0.1:0".into());
            let smtp_bind = env::var("CE_MAIL_SMTP_BIND").unwrap_or_else(|_| "127.0.0.1:0".into());
            let state_dir = default_state_dir();
            match start_server_background(state_dir.clone(), &http_bind, &smtp_bind) {
                Ok((http_ep, smtp_ep, _)) => {
                    println!(
                        "{}",
                        json!({
                            "ok": true,
                            "cell": "mail.server.local@1",
                            "ce_uri": "ce://mail/local",
                            "http_endpoint": http_ep,
                            "smtp_endpoint": smtp_ep,
                            "state_dir": state_dir.to_string_lossy(),
                            "leif_email": leif_email(),
                        })
                    );
                    loop {
                        thread::sleep(Duration::from_secs(3600));
                    }
                }
                Err(e) => {
                    eprintln!("[ce-mail-server] fatal: {}", e);
                    std::process::exit(1);
                }
            }
        }
        "status" => {
            if let Some(ep) = lookup_registry_endpoint("mail.server.local") {
                if let Ok(resp) = ureq::get(&format!("{}/v1/status", ep)).call() {
                    if let Ok(txt) = resp.into_string() {
                        println!("{}", txt);
                        return;
                    }
                }
            }
            eprintln!("{{\"ok\":false,\"error\":\"mail.server.local@1 not running\"}}");
            std::process::exit(1);
        }
        "dispatch" => {
            // CLI: ce-mail-server dispatch <capability> <region> <subject> <body>
            let cap = args.get(2).cloned().unwrap_or_else(|| "human.fulfill@1".into());
            let region = args.get(3).cloned().unwrap_or_else(|| "nairobi".into());
            let subject = args.get(4).cloned().unwrap_or_else(|| "Manual Dispatch".into());
            let body = args.get(5).cloned().unwrap_or_else(|| "Action requested via ce-mail-server CLI.".into());
            let req = DispatchRequest {
                capability: cap,
                subject,
                body,
                region,
                reference_id: format!("cli-{}", now_unix()),
                requester: hostname(),
                extra_recipients: vec![],
                metadata: json!({"source": "cli"}),
                include_leif: true,
                notify_kindly: true,
            };
            if let Some(ep) = lookup_registry_endpoint("mail.server.local") {
                match ureq::post(&format!("{}/v1/dispatch", ep)).send_json(&req) {
                    Ok(resp) => {
                        println!("{}", resp.into_string().unwrap_or_default());
                        return;
                    }
                    Err(e) => {
                        eprintln!("[ce-mail-server] remote dispatch failed, falling back to local state: {}", e);
                    }
                }
            }
            match MailServerState::open(default_state_dir()).and_then(|mut s| s.dispatch(req)) {
                Ok(rec) => println!("{}", serde_json::to_string_pretty(&rec).unwrap_or_default()),
                Err(e) => {
                    eprintln!("[ce-mail-server] dispatch error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        "flush" => {
            if let Some(ep) = lookup_registry_endpoint("mail.server.local") {
                if let Ok(resp) = ureq::post(&format!("{}/v1/flush", ep)).call() {
                    println!("{}", resp.into_string().unwrap_or_default());
                    return;
                }
            }
            match MailServerState::open(default_state_dir()) {
                Ok(mut s) => println!("{}", s.flush_outbox()),
                Err(e) => {
                    eprintln!("[ce-mail-server] flush error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        "verify-wal" => match verify_and_load_wal(&default_state_dir()) {
            Ok((seq, tip)) => println!(
                "{}",
                json!({"ok": true, "verified": true, "wal_seq": seq, "wal_tip": tip})
            ),
            Err(e) => {
                eprintln!("{}", json!({"ok": false, "verified": false, "error": e}));
                std::process::exit(1);
            }
        },
        _ => {
            eprintln!("Usage: ce-mail-server [serve | status | dispatch <cap> <region> <subject> <body> | flush | verify-wal]");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let p = env::temp_dir().join(format!("ce-mail-test-{}-{}-{}", name, std::process::id(), n));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn real_smtp_loopback_dispatch_delivers_to_leif_operator_and_kindly() {
        let dir_recv = temp_dir("recv");
        let dir_send = temp_dir("send");
        let reg_dir = temp_dir("reg");
        let kindly_inbox = dir_send.join("kindly_inbox.jsonl");

        env::set_var("CE_CELL_REGISTRY_DIR", &reg_dir);
        env::set_var("CE_KINDLY_INBOX_PATH", &kindly_inbox);

        // Start a REAL local RFC 5321 SMTP server instance acting as the relay target
        let (_recv_http, recv_smtp, recv_state) =
            start_server_background(dir_recv.clone(), "127.0.0.1:0", "127.0.0.1:0").unwrap();
        let recv_port: u16 = recv_smtp.rsplit(':').next().unwrap().parse().unwrap();

        // Start a second laptop mail server configured to relay over real TCP SMTP to recv_smtp
        let (send_http, _send_smtp, send_state) =
            start_server_background(dir_send.clone(), "127.0.0.1:0", "127.0.0.1:0").unwrap();
        send_state.lock().unwrap().kindly_inbox_path = kindly_inbox.clone();

        // Configure relay to real loopback SMTP server
        let resp = ureq::post(&format!("{}/v1/relay", send_http))
            .send_json(json!({
                "smtp_host": "127.0.0.1",
                "smtp_port": recv_port,
                "tls_mode": "plain",
                "from_addr": "laptop-nairobi@ce-net.local",
                "allow_sendmail_fallback": false
            }))
            .unwrap();
        assert_eq!(resp.status(), 200);

        // Register a Nairobi local operator
        let op_resp = ureq::post(&format!("{}/v1/operators", send_http))
            .send_json(json!({
                "id": "op-nairobi-rider",
                "name": "Brian Mwangi",
                "email": "brian.nairobi@example.com",
                "mpesa_phone": "+254712345678",
                "kindly_handle": "@brian-nbo",
                "regions": ["nairobi"],
                "capabilities": ["fulfill.food@1", "jobs.local@1"],
                "active": true,
                "role": "operator"
            }))
            .unwrap();
        assert_eq!(op_resp.status(), 200);

        // Trigger auto-dispatch for a Nairobi food/job order
        let d_resp = ureq::post(&format!("{}/v1/dispatch", send_http))
            .send_json(json!({
                "capability": "jobs.local@1",
                "region": "nairobi",
                "reference_id": "job-nbo-001",
                "requester": "alice@ce-net",
                "subject": "Deliver 3D printer parts to Westlands",
                "body": "Pick up NEMA17 motors from River Road and deliver to Westlands Hub. Escrow: KES 1500.",
                "include_leif": true,
                "notify_kindly": true
            }))
            .unwrap();
        assert_eq!(d_resp.status(), 200);
        let dj: Value = d_resp.into_json().unwrap();
        assert_eq!(dj["ok"], true);
        let deliveries = dj["dispatch"]["deliveries"].as_array().unwrap();
        // Both Leif and Nairobi operator must receive REAL SMTP 250 OK!
        assert_eq!(deliveries.len(), 2);
        assert!(deliveries.iter().all(|d| d["status"] == "sent_smtp"));
        assert!(deliveries.iter().any(|d| d["recipient"] == "leif@rydenfalk.com"));
        assert!(deliveries.iter().any(|d| d["recipient"] == "brian.nairobi@example.com"));

        // Verify receiving SMTP server actually stored BOTH messages in its real Maildir!
        let recv_msgs = recv_state.lock().unwrap().maildir_list();
        assert_eq!(recv_msgs.len(), 2);

        // Verify Kindly inbox JSONL was written with real notification
        let kindly_raw = fs::read_to_string(&kindly_inbox).unwrap();
        assert!(kindly_raw.contains("job-nbo-001"));
        assert!(kindly_raw.contains("leif@rydenfalk.com"));

        // Verify SHA-256 WAL chain integrity
        let (seq, _tip) = verify_and_load_wal(&send_state.lock().unwrap().state_dir).unwrap();
        assert!(seq >= 3);
    }

    #[test]
    fn offline_dispatch_spools_truthfully_and_flushes_when_relay_comes_online() {
        let dir_send = temp_dir("offline");
        let dir_recv = temp_dir("offline-recv");
        let kindly_inbox = dir_send.join("kindly_offline.jsonl");
        env::set_var("CE_KINDLY_INBOX_PATH", &kindly_inbox);

        // Create sender with unconfigured relay (offline / no SMTP)
        let mut st = MailServerState::open(dir_send.clone()).unwrap();
        st.kindly_inbox_path = kindly_inbox.clone();
        st.relay.allow_sendmail_fallback = false;
        st.relay.smtp_host.clear();

        let rec = st
            .dispatch(DispatchRequest {
                capability: "human.fulfill@1".into(),
                subject: "Offline fulfillment test".into(),
                body: "Needs local sourcing in Kilimani.".into(),
                region: "nairobi".into(),
                reference_id: "hf-99".into(),
                requester: "offline-laptop".into(),
                extra_recipients: vec![],
                metadata: json!({}),
                include_leif: true,
                notify_kindly: true,
            })
            .unwrap();
        // MUST report truthful queued status, NEVER fake "sent_smtp"
        assert_eq!(rec.deliveries[0].status, "queued_relay_unconfigured");
        assert_eq!(st.pending_count(), 1);

        // Now bring a real SMTP server online and flush!
        let (_h, recv_smtp, recv_state) =
            start_server_background(dir_recv.clone(), "127.0.0.1:0", "127.0.0.1:0").unwrap();
        let recv_port: u16 = recv_smtp.rsplit(':').next().unwrap().parse().unwrap();
        st.relay.smtp_host = "127.0.0.1".into();
        st.relay.smtp_port = recv_port;
        st.relay.tls_mode = "plain".into();

        let flush = st.flush_outbox();
        assert_eq!(flush["delivered"], 1);
        assert_eq!(flush["pending"], 0);
        assert_eq!(st.pending_count(), 0);
        assert_eq!(recv_state.lock().unwrap().maildir_list().len(), 1);
    }

    #[test]
    fn wal_detects_tampering() {
        let dir = temp_dir("wal-tamper");
        let mut st = MailServerState::open(dir.clone()).unwrap();
        st.append_wal("test", json!({"a": 1})).unwrap();
        assert!(verify_and_load_wal(&dir).is_ok());
        // Corrupt the WAL
        let wp = dir.join("wal.jsonl");
        let raw = fs::read_to_string(&wp).unwrap().replace("\"a\":1", "\"a\":9");
        fs::write(&wp, raw).unwrap();
        assert!(verify_and_load_wal(&dir).is_err());
    }
}
