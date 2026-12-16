//! [neon] Pure-Rust fail-closed, multi-instance-safe, Ed25519-signed `.cell` Compute Economy Ledger.
//!
//! 1:1 wire/hash/signature parity with `economy-cell/ledger.py`:
//! - Exact Python `canonical_json`: sorted keys, compact separators `","` / `":"`,
//!   ASCII-escaped non-ASCII (`\uXXXX` + surrogate pairs), non-finite floats rejected.
//! - Dual-Ed25519 receipts (`defab-work-receipt-v2:` + `defab-isolation-attestation-v2:`),
//!   self-attestation strictly refused.
//! - Signed journal rows (`defab-ledger-row-v2:`) + signed checkpoint (`defab-ledger-checkpoint-v2:`)
//!   under `Mutex` + `flock` with atomic `create_new` + `sync_all` + `rename` writes so both
//!   truncation rollbacks and forged row appends fail closed.
//! - Durable `flock`-locked `PopReplayCache` (TTL 600s > 300s `ce-pop-v1` max age).
//! - Fail-closed default authorizer: zero ambient allow.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub const WORKER_SHARE_BPS: i64 = 8500;
pub const COMMONS_SHARE_BPS: i64 = 1500;
pub const CREDIT_USD_MICROS: i64 = 100;
pub const KES_PER_USD: f64 = 129.0;

pub const WORKER_DOMAIN: &[u8] = b"defab-work-receipt-v2:";
pub const ATTESTER_DOMAIN: &[u8] = b"defab-isolation-attestation-v2:";
pub const LEDGER_ROW_DOMAIN: &[u8] = b"defab-ledger-row-v2:";
pub const LEDGER_CHECKPOINT_DOMAIN: &[u8] = b"defab-ledger-checkpoint-v2:";

pub const ALLOWED_ISOLATION: &[&str] = &["W", "I2", "I3", "bwrap+scope"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LedgerError {
    pub code: String,
    pub message: String,
}

impl LedgerError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for LedgerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for LedgerError {}

pub fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_hex128(s: &str) -> bool {
    s.len() == 128 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn now_epoch_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn now_epoch_i64() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Exact parity with Python's `json.dumps(obj, sort_keys=True, separators=(",", ":"), allow_nan=False).encode("utf-8")`.
/// Escapes all non-ASCII characters using `\uXXXX` (including UTF-16 surrogate pairs for > U+FFFF).
pub fn canonical_json(value: &Value) -> Result<Vec<u8>, LedgerError> {
    let mut out = String::new();
    write_canonical_value(value, &mut out)?;
    Ok(out.into_bytes())
}

fn write_canonical_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if (c as u32) <= 0x7F => out.push(c),
            c if (c as u32) <= 0xFFFF => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", unit));
                }
            }
        }
    }
    out.push('"');
}

fn write_canonical_value(value: &Value, out: &mut String) -> Result<(), LedgerError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    return Err(LedgerError::new("InvalidJson", "non-finite float refused"));
                }
                let s = format!("{}", f);
                if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                    out.push_str(&s);
                    out.push_str(".0");
                } else {
                    out.push_str(&s);
                }
            } else {
                return Err(LedgerError::new("InvalidJson", "unsupported JSON number"));
            }
        }
        Value::String(s) => write_canonical_str(s, out),
        Value::Array(arr) => {
            out.push('[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical_value(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let sorted: BTreeMap<&String, &Value> = map.iter().collect();
            for (i, (k, v)) in sorted.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical_str(k, out);
                out.push(':');
                write_canonical_value(v, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

pub fn verify_ed25519_sig(node_id_hex: &str, message: &[u8], sig_hex: &str) -> bool {
    if !is_hex64(node_id_hex) || !is_hex128(sig_hex) {
        return false;
    }
    let Ok(pk_bytes) = hex::decode(node_id_hex) else {
        return false;
    };
    let Ok(sig_bytes) = hex::decode(sig_hex) else {
        return false;
    };
    let Ok(pk_arr): Result<[u8; 32], _> = pk_bytes.try_into() else {
        return false;
    };
    let Ok(sig_arr): Result<[u8; 64], _> = sig_bytes.try_into() else {
        return false;
    };
    let Ok(vk) = VerifyingKey::from_bytes(&pk_arr) else {
        return false;
    };
    let sig = Signature::from_bytes(&sig_arr);
    vk.verify_strict(message, &sig).is_ok()
}

#[derive(Clone)]
pub struct NodeIdentity {
    pub signing_key: SigningKey,
    pub node_id: String,
}

impl NodeIdentity {
    pub fn from_seed_bytes(seed: [u8; 32]) -> Self {
        let signing_key = SigningKey::from_bytes(&seed);
        let node_id = hex::encode(signing_key.verifying_key().to_bytes());
        Self {
            signing_key,
            node_id,
        }
    }

    pub fn from_seed_hex(seed_hex: &str) -> Result<Self, LedgerError> {
        let bytes = hex::decode(seed_hex.trim())
            .map_err(|e| LedgerError::new("InvalidKey", format!("invalid hex seed: {e}")))?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| LedgerError::new("InvalidKey", "Ed25519 seed must be 32 bytes"))?;
        Ok(Self::from_seed_bytes(arr))
    }

    pub fn load_or_create_dir(dir: &Path) -> Result<Self, LedgerError> {
        let id_dir = dir.join("identity");
        let key_path = id_dir.join("node.key");
        if key_path.is_file() {
            let bytes = fs::read(&key_path)
                .map_err(|e| LedgerError::new("KeyIo", format!("read {}: {e}", key_path.display())))?;
            let arr: [u8; 32] = bytes
                .try_into()
                .map_err(|_| LedgerError::new("InvalidKey", "node.key must be 32 bytes"))?;
            return Ok(Self::from_seed_bytes(arr));
        }
        fs::create_dir_all(&id_dir)
            .map_err(|e| LedgerError::new("KeyIo", format!("mkdir {}: {e}", id_dir.display())))?;
        let _ = fs::set_permissions(&id_dir, fs::Permissions::from_mode(0o700));
        let mut seed = [0u8; 32];
        // Read 32 bytes from /dev/urandom directly (zero extra deps)
        let mut urandom = File::open("/dev/urandom")
            .map_err(|e| LedgerError::new("KeyIo", format!("open /dev/urandom: {e}")))?;
        use std::io::Read;
        urandom
            .read_exact(&mut seed)
            .map_err(|e| LedgerError::new("KeyIo", format!("read /dev/urandom: {e}")))?;
        // Publish exclusively via hard link so concurrent first-starters NEVER overwrite each other.
        let pid = std::process::id();
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = id_dir.join(format!(".node.key.{pid}.{seq}.{nanos}.tmp"));
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| LedgerError::new("KeyIo", format!("create tmp key: {e}")))?;
        if let Err(e) = f.write_all(&seed).and_then(|_| f.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(LedgerError::new("KeyIo", format!("write tmp key: {e}")));
        }
        drop(f);
        let link_res = fs::hard_link(&tmp, &key_path);
        let _ = fs::remove_file(&tmp);
        match link_res {
            Ok(()) => Ok(Self::from_seed_bytes(seed)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let bytes = fs::read(&key_path)
                    .map_err(|er| LedgerError::new("KeyIo", format!("read {}: {er}", key_path.display())))?;
                let arr: [u8; 32] = bytes
                    .try_into()
                    .map_err(|_| LedgerError::new("InvalidKey", "node.key must be 32 bytes"))?;
                Ok(Self::from_seed_bytes(arr))
            }
            Err(e) => Err(LedgerError::new("KeyIo", format!("link node.key: {e}"))),
        }
    }

    pub fn sign_ed25519(&self, message: &[u8]) -> String {
        hex::encode(self.signing_key.sign(message).to_bytes())
    }
}

fn atomic_write_bytes(path: &Path, data: &[u8], mode: u32) -> Result<(), LedgerError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| LedgerError::new("IoError", format!("mkdir failed: {e}")))?;
    }
    let pid = std::process::id();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let tmp = path.with_file_name(format!(".{name}.{pid}.{seq}.{nanos}.tmp"));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)
        .map_err(|e| LedgerError::new("IoError", format!("create tmp failed: {e}")))?;
    if let Err(e) = f.write_all(data).and_then(|_| f.sync_all()) {
        let _ = fs::remove_file(&tmp);
        return Err(LedgerError::new("IoError", format!("write tmp failed: {e}")));
    }
    drop(f);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        LedgerError::new("IoError", format!("rename tmp failed: {e}"))
    })?;
    Ok(())
}

struct FlockGuard {
    file: File,
}

impl FlockGuard {
    fn acquire(path: &Path) -> Result<Self, LedgerError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| LedgerError::new("LockError", format!("mkdir lock dir: {e}")))?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| LedgerError::new("LockError", format!("open lock file: {e}")))?;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err(LedgerError::new(
                "LockError",
                format!("flock failed: {}", std::io::Error::last_os_error()),
            ));
        }
        Ok(Self { file })
    }
}

impl Drop for FlockGuard {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn strip_receipt_sig_fields(obj: &Map<String, Value>) -> Value {
    let mut body = Map::new();
    for (k, v) in obj {
        if k != "receipt_hash"
            && k != "worker_sig"
            && k != "attester_node_id"
            && k != "attester_sig"
        {
            body.insert(k.clone(), v.clone());
        }
    }
    Value::Object(body)
}

fn int_field_or_zero(obj: &Map<String, Value>, key: &str) -> Result<i64, LedgerError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(n)) => n
            .as_i64()
            .ok_or_else(|| LedgerError::new("InvalidMeter", format!("{key} must be an integer"))),
        Some(Value::Bool(_)) => Err(LedgerError::new(
            "InvalidMeter",
            format!("{key} must be an integer, not bool"),
        )),
        Some(_) => Err(LedgerError::new(
            "InvalidMeter",
            format!("{key} must be an integer"),
        )),
    }
}

pub fn sign_work_receipt(receipt_body: &Value, worker: &NodeIdentity) -> Result<Value, LedgerError> {
    let obj = receipt_body
        .as_object()
        .ok_or_else(|| LedgerError::new("InvalidReceipt", "receipt must be a JSON object"))?;
    let body_val = strip_receipt_sig_fields(obj);
    let worker_id = body_val
        .get("worker_node_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if worker_id != worker.node_id {
        return Err(LedgerError::new(
            "WorkerMismatch",
            "receipt worker_node_id must match signing worker identity",
        ));
    }
    let raw = canonical_json(&body_val)?;
    let rh = sha256_hex(&raw);
    let mut msg = Vec::with_capacity(WORKER_DOMAIN.len() + raw.len());
    msg.extend_from_slice(WORKER_DOMAIN);
    msg.extend_from_slice(&raw);
    let worker_sig = worker.sign_ed25519(&msg);

    let mut out = body_val.as_object().cloned().unwrap_or_default();
    out.insert("receipt_hash".to_string(), Value::String(rh));
    out.insert("worker_sig".to_string(), Value::String(worker_sig));
    Ok(Value::Object(out))
}

pub fn attest_work_receipt(receipt: &Value, attester: &NodeIdentity) -> Result<Value, LedgerError> {
    let obj = receipt
        .as_object()
        .ok_or_else(|| LedgerError::new("InvalidReceipt", "receipt must be a JSON object"))?;
    if obj.get("worker_node_id").and_then(|v| v.as_str()) == Some(attester.node_id.as_str()) {
        return Err(LedgerError::new(
            "SelfAttestationRefused",
            "worker cannot self-attest its own isolation",
        ));
    }
    let rh = obj
        .get("receipt_hash")
        .and_then(|v| v.as_str())
        .filter(|s| is_hex64(s))
        .ok_or_else(|| {
            LedgerError::new("InvalidReceipt", "missing receipt_hash before attestation")
        })?;

    let mut att_map = Map::new();
    att_map.insert("receipt_hash".into(), Value::String(rh.to_string()));
    att_map.insert(
        "worker_node_id".into(),
        obj.get("worker_node_id").cloned().unwrap_or(Value::Null),
    );
    att_map.insert("job_id".into(), obj.get("job_id").cloned().unwrap_or(Value::Null));
    att_map.insert(
        "isolation".into(),
        obj.get("isolation").cloned().unwrap_or(Value::Null),
    );
    att_map.insert("fuel_units".into(), Value::from(int_field_or_zero(obj, "fuel_units")?));
    att_map.insert("cpu_ms".into(), Value::from(int_field_or_zero(obj, "cpu_ms")?));
    att_map.insert(
        "completion_tokens".into(),
        Value::from(int_field_or_zero(obj, "completion_tokens")?),
    );
    att_map.insert("ok".into(), obj.get("ok").cloned().unwrap_or(Value::Null));
    att_map.insert(
        "attester_node_id".into(),
        Value::String(attester.node_id.clone()),
    );
    let att_raw = canonical_json(&Value::Object(att_map))?;
    let mut msg = Vec::with_capacity(ATTESTER_DOMAIN.len() + att_raw.len());
    msg.extend_from_slice(ATTESTER_DOMAIN);
    msg.extend_from_slice(&att_raw);
    let attester_sig = attester.sign_ed25519(&msg);

    let mut out = obj.clone();
    out.insert(
        "attester_node_id".to_string(),
        Value::String(attester.node_id.clone()),
    );
    out.insert("attester_sig".to_string(), Value::String(attester_sig));
    Ok(Value::Object(out))
}

pub fn verify_attested_receipt(
    receipt: &Value,
    trusted_attesters: &HashSet<String>,
    registered_workers: &HashSet<String>,
) -> Result<String, LedgerError> {
    let obj = receipt
        .as_object()
        .ok_or_else(|| LedgerError::new("InvalidReceipt", "receipt must be a JSON object"))?;
    let rh = obj
        .get("receipt_hash")
        .and_then(|v| v.as_str())
        .filter(|s| is_hex64(s))
        .ok_or_else(|| LedgerError::new("InvalidReceipt", "missing or malformed receipt_hash"))?;
    let worker_id = obj
        .get("worker_node_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| LedgerError::new("UnknownWorker", "missing worker_node_id"))?;
    if !registered_workers.contains(worker_id) {
        return Err(LedgerError::new(
            "UnknownWorker",
            format!("unregistered worker {worker_id}"),
        ));
    }
    let attester_id = obj
        .get("attester_node_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| LedgerError::new("UntrustedAttester", "missing attester_node_id"))?;
    if !trusted_attesters.contains(attester_id) {
        return Err(LedgerError::new(
            "UntrustedAttester",
            format!("untrusted isolation attester {attester_id}"),
        ));
    }
    if attester_id == worker_id {
        return Err(LedgerError::new(
            "SelfAttestationRefused",
            "worker cannot self-attest isolation",
        ));
    }
    let worker_sig = obj
        .get("worker_sig")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            LedgerError::new("BadWorkerSignature", "worker Ed25519 signature invalid")
        })?;
    let attester_sig = obj
        .get("attester_sig")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            LedgerError::new(
                "BadAttesterSignature",
                "host attester Ed25519 signature invalid",
            )
        })?;

    let body = strip_receipt_sig_fields(obj);
    let raw = canonical_json(&body)?;
    let expected_rh = sha256_hex(&raw);
    if !bool::from(expected_rh.as_bytes().ct_eq(rh.as_bytes())) {
        return Err(LedgerError::new("TamperedReceipt", "receipt_hash mismatch"));
    }

    let mut worker_msg = Vec::with_capacity(WORKER_DOMAIN.len() + raw.len());
    worker_msg.extend_from_slice(WORKER_DOMAIN);
    worker_msg.extend_from_slice(&raw);
    if !verify_ed25519_sig(worker_id, &worker_msg, worker_sig) {
        return Err(LedgerError::new(
            "BadWorkerSignature",
            "worker Ed25519 signature invalid",
        ));
    }

    let mut att_map = Map::new();
    att_map.insert("receipt_hash".into(), Value::String(rh.to_string()));
    att_map.insert("worker_node_id".into(), Value::String(worker_id.to_string()));
    att_map.insert("job_id".into(), obj.get("job_id").cloned().unwrap_or(Value::Null));
    att_map.insert(
        "isolation".into(),
        obj.get("isolation").cloned().unwrap_or(Value::Null),
    );
    att_map.insert("fuel_units".into(), Value::from(int_field_or_zero(obj, "fuel_units")?));
    att_map.insert("cpu_ms".into(), Value::from(int_field_or_zero(obj, "cpu_ms")?));
    att_map.insert(
        "completion_tokens".into(),
        Value::from(int_field_or_zero(obj, "completion_tokens")?),
    );
    att_map.insert("ok".into(), obj.get("ok").cloned().unwrap_or(Value::Null));
    att_map.insert(
        "attester_node_id".into(),
        Value::String(attester_id.to_string()),
    );
    let att_raw = canonical_json(&Value::Object(att_map))?;
    let mut att_msg = Vec::with_capacity(ATTESTER_DOMAIN.len() + att_raw.len());
    att_msg.extend_from_slice(ATTESTER_DOMAIN);
    att_msg.extend_from_slice(&att_raw);
    if !verify_ed25519_sig(attester_id, &att_msg, attester_sig) {
        return Err(LedgerError::new(
            "BadAttesterSignature",
            "host attester Ed25519 signature invalid",
        ));
    }

    Ok(rh.to_string())
}

pub fn price_receipt(receipt: &Value) -> Result<i64, LedgerError> {
    let obj = receipt
        .as_object()
        .ok_or_else(|| LedgerError::new("InvalidReceipt", "receipt must be a JSON object"))?;
    let fuel_units = int_field_or_zero(obj, "fuel_units")?;
    let cpu_ms = int_field_or_zero(obj, "cpu_ms")?;
    let tokens = int_field_or_zero(obj, "completion_tokens")?;
    if fuel_units < 0 || cpu_ms < 0 || tokens < 0 {
        return Err(LedgerError::new(
            "InvalidMeter",
            "negative usage counters refused",
        ));
    }
    let cpu_cost = if cpu_ms > 0 {
        (cpu_ms / 100) + i64::from(cpu_ms % 100 != 0)
    } else {
        0
    };
    let cost = fuel_units
        .checked_add(cpu_cost)
        .and_then(|v| v.checked_add(tokens))
        .ok_or_else(|| LedgerError::new("InvalidMeter", "usage meter overflow"))?;
    Ok(cost.max(1))
}

pub struct PopReplayCache {
    cache_path: Option<PathBuf>,
    lock_path: Option<PathBuf>,
    ttl_s: f64,
    seen: Mutex<HashMap<String, f64>>,
}

impl PopReplayCache {
    pub fn new(cache_path: Option<PathBuf>, ttl_s: f64) -> Self {
        let lock_path = cache_path.as_ref().map(|p| {
            let mut os = p.as_os_str().to_os_string();
            os.push(".lock");
            PathBuf::from(os)
        });
        Self {
            cache_path,
            lock_path,
            ttl_s,
            seen: Mutex::new(HashMap::new()),
        }
    }

    pub fn check_and_consume(
        &self,
        requester: &str,
        pop_msg: &str,
        pop_sig: &str,
    ) -> Result<bool, LedgerError> {
        if !self.ttl_s.is_finite() || self.ttl_s < 300.0 {
            return Err(LedgerError::new(
                "InvalidPopTtl",
                "replay cache ttl_s must be finite and >= 300s",
            ));
        }
        let req_bytes = hex::decode(requester.trim())
            .map_err(|e| LedgerError::new("InvalidPop", format!("non-hex requester: {e}")))?;
        let msg_bytes = hex::decode(pop_msg.trim())
            .map_err(|e| LedgerError::new("InvalidPop", format!("non-hex pop_msg: {e}")))?;
        let sig_bytes = hex::decode(pop_sig.trim())
            .map_err(|e| LedgerError::new("InvalidPop", format!("non-hex pop_sig: {e}")))?;
        if req_bytes.is_empty() || msg_bytes.is_empty() || sig_bytes.is_empty() {
            return Err(LedgerError::new("InvalidPop", "empty PoP field"));
        }
        let req_norm = hex::encode(req_bytes);
        let msg_norm = hex::encode(msg_bytes);
        let sig_norm = hex::encode(sig_bytes);
        let key = sha256_hex(format!("{req_norm}|{msg_norm}|{sig_norm}").as_bytes());
        let now = now_epoch_f64();

        let mut guard = self
            .seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _flock = match &self.lock_path {
            Some(lp) => Some(FlockGuard::acquire(lp)?),
            None => None,
        };

        if let Some(cp) = &self.cache_path {
            if cp.is_file() {
                let raw = fs::read_to_string(cp).map_err(|e| {
                    LedgerError::new("CorruptedReplayCache", format!("unreadable replay cache: {e}"))
                })?;
                let disk: Value = serde_json::from_str(&raw).map_err(|e| {
                    LedgerError::new("CorruptedReplayCache", format!("invalid replay cache JSON: {e}"))
                })?;
                let obj = disk.as_object().ok_or_else(|| {
                    LedgerError::new("CorruptedReplayCache", "replay cache must be a JSON object")
                })?;
                let mut parsed = HashMap::with_capacity(obj.len());
                for (k, v) in obj {
                    let Some(fv) = v.as_f64() else {
                        return Err(LedgerError::new(
                            "CorruptedReplayCache",
                            format!("invalid timestamp type in replay cache for {k}"),
                        ));
                    };
                    if !fv.is_finite() || fv < 0.0 {
                        return Err(LedgerError::new(
                            "CorruptedReplayCache",
                            format!("non-finite or negative timestamp in replay cache for {k}"),
                        ));
                    }
                    parsed.insert(k.clone(), fv);
                }
                *guard = parsed;
            }
        }

        let cutoff = now - self.ttl_s;
        guard.retain(|_, ts| *ts >= cutoff);
        if guard.contains_key(&key) {
            return Ok(false);
        }
        guard.insert(key, now);

        if let Some(cp) = &self.cache_path {
            let mut map = Map::new();
            for (k, v) in guard.iter() {
                map.insert(k.clone(), Value::from(*v));
            }
            let bytes = canonical_json(&Value::Object(map))?;
            atomic_write_bytes(cp, &bytes, 0o600)?;
        }
        Ok(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EscrowRecord {
    pub job_id: String,
    pub client: String,
    pub escrow_account: String,
    pub locked: i64,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charged: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_pay: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commons_fee: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refund: Option<i64>,
}

pub type AuthorizerFn = Box<dyn Fn(&str, &str) -> bool + Send + Sync>;

pub fn deny_all_authorizer() -> AuthorizerFn {
    Box::new(|_caller, _right| false)
}

#[derive(Clone)]
struct LedgerState {
    balances: HashMap<String, i64>,
    escrows: HashMap<String, EscrowRecord>,
    settled_receipts: HashSet<String>,
    worker_strikes: HashMap<String, i64>,
    registered_workers: HashSet<String>,
    trusted_attesters: HashSet<String>,
    total_minted: i64,
    total_paid_out: i64,
    chain: Vec<Value>,
    head_hash: String,
}

impl LedgerState {
    fn empty() -> Self {
        let mut balances = HashMap::new();
        balances.insert("commons:stewardship".to_string(), 0);
        Self {
            balances,
            escrows: HashMap::new(),
            settled_receipts: HashSet::new(),
            worker_strikes: HashMap::new(),
            registered_workers: HashSet::new(),
            trusted_attesters: HashSet::new(),
            total_minted: 0,
            total_paid_out: 0,
            chain: Vec::new(),
            head_hash: "0".repeat(64),
        }
    }
}

pub struct ComputeEconomyLedger {
    journal_path: Option<PathBuf>,
    lock_path: Option<PathBuf>,
    checkpoint_path: Option<PathBuf>,
    signer: Option<NodeIdentity>,
    authorizer: AuthorizerFn,
    state: Mutex<LedgerState>,
}

impl ComputeEconomyLedger {
    pub fn open(
        journal_path: Option<PathBuf>,
        authorizer: Option<AuthorizerFn>,
        ledger_identity: Option<NodeIdentity>,
    ) -> Result<Self, LedgerError> {
        let lock_path = journal_path.as_ref().map(|p| {
            let mut os = p.as_os_str().to_os_string();
            os.push(".lock");
            PathBuf::from(os)
        });
        let checkpoint_path = journal_path.as_ref().map(|p| {
            let mut os = p.as_os_str().to_os_string();
            os.push(".checkpoint.json");
            PathBuf::from(os)
        });
        let signer = if let Some(id) = ledger_identity {
            Some(id)
        } else if let Some(jp) = &journal_path {
            let fname = jp.file_name().and_then(|s| s.to_str()).unwrap_or("journal");
            let signer_dir = jp
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(format!(".{fname}.signer"));
            Some(NodeIdentity::load_or_create_dir(&signer_dir)?)
        } else {
            None
        };

        let ledger = Self {
            journal_path,
            lock_path,
            checkpoint_path,
            signer,
            authorizer: authorizer.unwrap_or_else(deny_all_authorizer),
            state: Mutex::new(LedgerState::empty()),
        };
        if ledger.journal_path.is_some() {
            let mut st = ledger
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let _flock = ledger.acquire_flock()?;
            ledger.sync_from_journal_locked(&mut st, false)?;
        }
        Ok(ledger)
    }

    pub fn signer_node_id(&self) -> Option<&str> {
        self.signer.as_ref().map(|s| s.node_id.as_str())
    }

    fn acquire_flock(&self) -> Result<Option<FlockGuard>, LedgerError> {
        match &self.lock_path {
            Some(lp) => Ok(Some(FlockGuard::acquire(lp)?)),
            None => Ok(None),
        }
    }

    fn require(&self, caller: &str, right: &str) -> Result<String, LedgerError> {
        if caller.trim().is_empty() {
            return Err(LedgerError::new(
                "Unauthorized",
                format!("empty caller for {right}"),
            ));
        }
        if !(self.authorizer)(caller, right) {
            return Err(LedgerError::new(
                "CapabilityDenied",
                format!("caller {caller} lacks {right}"),
            ));
        }
        Ok(caller.to_string())
    }

    fn verify_checkpoint_locked(&self) -> Result<Option<(usize, String)>, LedgerError> {
        let Some(cp_path) = &self.checkpoint_path else {
            return Ok(None);
        };
        if !cp_path.is_file() {
            return Ok(None);
        }
        let raw = fs::read_to_string(cp_path).map_err(|e| {
            LedgerError::new("CorruptedCheckpoint", format!("invalid checkpoint JSON: {e}"))
        })?;
        let cp: Value = serde_json::from_str(&raw).map_err(|e| {
            LedgerError::new("CorruptedCheckpoint", format!("invalid checkpoint JSON: {e}"))
        })?;
        let obj = cp
            .as_object()
            .ok_or_else(|| LedgerError::new("CorruptedCheckpoint", "checkpoint must be an object"))?;
        let seq = obj
            .get("seq")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| LedgerError::new("CorruptedCheckpoint", "malformed checkpoint seq"))?
            as usize;
        let head = obj
            .get("head")
            .and_then(|v| v.as_str())
            .filter(|s| is_hex64(s))
            .ok_or_else(|| LedgerError::new("CorruptedCheckpoint", "malformed checkpoint head"))?;
        let signer_id = obj
            .get("ledger_node_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| LedgerError::new("BadCheckpointSignature", "missing checkpoint signer"))?;
        let sig = obj
            .get("checkpoint_sig")
            .and_then(|v| v.as_str())
            .ok_or_else(|| LedgerError::new("BadCheckpointSignature", "missing checkpoint sig"))?;

        if let Some(s) = &self.signer {
            if signer_id != s.node_id {
                return Err(LedgerError::new(
                    "BadCheckpointSignature",
                    "checkpoint signer mismatch",
                ));
            }
        }
        let mut body = Map::new();
        body.insert("seq".into(), Value::from(seq as u64));
        body.insert("head".into(), Value::String(head.to_string()));
        body.insert("ledger_node_id".into(), Value::String(signer_id.to_string()));
        let payload = canonical_json(&Value::Object(body))?;
        let mut msg = Vec::with_capacity(LEDGER_CHECKPOINT_DOMAIN.len() + payload.len());
        msg.extend_from_slice(LEDGER_CHECKPOINT_DOMAIN);
        msg.extend_from_slice(&payload);
        if !verify_ed25519_sig(signer_id, &msg, sig) {
            return Err(LedgerError::new(
                "BadCheckpointSignature",
                "Ed25519 checkpoint signature invalid",
            ));
        }
        Ok(Some((seq, head.to_string())))
    }

    fn write_checkpoint_locked(&self, st: &LedgerState) -> Result<(), LedgerError> {
        let (Some(cp_path), Some(signer)) = (&self.checkpoint_path, &self.signer) else {
            return Ok(());
        };
        let mut body = Map::new();
        body.insert("seq".into(), Value::from(st.chain.len() as u64));
        body.insert("head".into(), Value::String(st.head_hash.clone()));
        body.insert("ledger_node_id".into(), Value::String(signer.node_id.clone()));
        let payload = canonical_json(&Value::Object(body.clone()))?;
        let mut msg = Vec::with_capacity(LEDGER_CHECKPOINT_DOMAIN.len() + payload.len());
        msg.extend_from_slice(LEDGER_CHECKPOINT_DOMAIN);
        msg.extend_from_slice(&payload);
        let sig = signer.sign_ed25519(&msg);
        body.insert("checkpoint_sig".into(), Value::String(sig));
        let bytes = canonical_json(&Value::Object(body))?;
        atomic_write_bytes(cp_path, &bytes, 0o600)
    }

    fn verify_row_hash_and_sig(
        &self,
        row: &Value,
        expected_seq: usize,
        expected_prev: &str,
    ) -> Result<String, LedgerError> {
        let obj = row.as_object().ok_or_else(|| {
            LedgerError::new(
                "CorruptedJournal",
                format!("row at seq {expected_seq} must be a JSON object"),
            )
        })?;
        if obj.get("seq").and_then(|v| v.as_u64()) != Some(expected_seq as u64)
            || obj.get("prev").and_then(|v| v.as_str()) != Some(expected_prev)
        {
            return Err(LedgerError::new(
                "CorruptedJournal",
                format!("sequence/prev mismatch at seq {expected_seq}"),
            ));
        }
        let kind = obj.get("kind").and_then(|v| v.as_str()).ok_or_else(|| {
            LedgerError::new("CorruptedJournal", format!("missing kind at seq {expected_seq}"))
        })?;
        let entries = obj.get("entries").and_then(|v| v.as_array()).ok_or_else(|| {
            LedgerError::new(
                "CorruptedJournal",
                format!("missing entries at seq {expected_seq}"),
            )
        })?;
        if !obj.get("meta").is_some_and(|v| v.is_object()) {
            return Err(LedgerError::new(
                "CorruptedJournal",
                format!("missing meta at seq {expected_seq}"),
            ));
        }
        let mut delta_sum: i64 = 0;
        for entry in entries {
            let eobj = entry.as_object().ok_or_else(|| {
                LedgerError::new(
                    "CorruptedJournal",
                    format!("malformed entry at seq {expected_seq}"),
                )
            })?;
            if !eobj.get("account").is_some_and(|v| v.is_string()) {
                return Err(LedgerError::new(
                    "CorruptedJournal",
                    format!("malformed entry account at seq {expected_seq}"),
                ));
            }
            let delta = eobj.get("delta").and_then(|v| v.as_i64()).ok_or_else(|| {
                LedgerError::new(
                    "CorruptedJournal",
                    format!("malformed entry delta at seq {expected_seq}"),
                )
            })?;
            delta_sum = delta_sum.checked_add(delta).ok_or_else(|| {
                LedgerError::new("CorruptedJournal", "entry delta overflow")
            })?;
        }

        let mut body = Map::new();
        for (k, v) in obj {
            if k != "hash" && k != "ledger_node_id" && k != "ledger_sig" {
                body.insert(k.clone(), v.clone());
            }
        }
        let raw = canonical_json(&Value::Object(body))?;
        let expected_hash = sha256_hex(&raw);
        let actual_hash = obj.get("hash").and_then(|v| v.as_str()).unwrap_or("");
        if !bool::from(expected_hash.as_bytes().ct_eq(actual_hash.as_bytes())) {
            return Err(LedgerError::new(
                "CorruptedJournal",
                format!("hash mismatch at seq {expected_seq}"),
            ));
        }

        if let Some(signer) = &self.signer {
            let row_signer = obj.get("ledger_node_id").and_then(|v| v.as_str()).unwrap_or("");
            let row_sig = obj.get("ledger_sig").and_then(|v| v.as_str()).unwrap_or("");
            if row_signer != signer.node_id {
                return Err(LedgerError::new(
                    "BadRowSignature",
                    format!("row signer mismatch at seq {expected_seq}"),
                ));
            }
            let mut msg = Vec::with_capacity(LEDGER_ROW_DOMAIN.len() + expected_hash.len());
            msg.extend_from_slice(LEDGER_ROW_DOMAIN);
            msg.extend_from_slice(expected_hash.as_bytes());
            if !verify_ed25519_sig(row_signer, &msg, row_sig) {
                return Err(LedgerError::new(
                    "BadRowSignature",
                    format!("invalid Ed25519 row signature at seq {expected_seq}"),
                ));
            }
        }

        if !matches!(
            kind,
            "mint" | "payout" | "register_worker" | "register_attester"
        ) && delta_sum != 0
        {
            return Err(LedgerError::new(
                "CorruptedJournal",
                format!("unbalanced entries at seq {expected_seq}"),
            ));
        }
        Ok(expected_hash)
    }

    fn apply_row_to_state(row: &Value, st: &mut LedgerState) -> Result<(), LedgerError> {
        let obj = row
            .as_object()
            .ok_or_else(|| LedgerError::new("CorruptedJournal", "row not an object"))?;
        let kind = obj
            .get("kind")
            .and_then(|v| v.as_str())
            .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing kind"))?;
        let entries = obj
            .get("entries")
            .and_then(|v| v.as_array())
            .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing entries"))?;
        let meta = obj
            .get("meta")
            .and_then(|v| v.as_object())
            .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing meta"))?;

        for entry in entries {
            let acct = entry
                .get("account")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing entry account"))?;
            let delta = entry
                .get("delta")
                .and_then(|v| v.as_i64())
                .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing entry delta"))?;
            let bal = st.balances.entry(acct.to_string()).or_insert(0);
            *bal = bal
                .checked_add(delta)
                .ok_or_else(|| LedgerError::new("CorruptedJournal", "balance overflow"))?;
        }
        match kind {
            "register_worker" => {
                let nid = meta
                    .get("worker_node_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing worker_node_id"))?;
                st.registered_workers.insert(nid.to_string());
                st.balances.entry(format!("laptop:{nid}")).or_insert(0);
            }
            "register_attester" => {
                let nid = meta
                    .get("attester_node_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing attester_node_id"))?;
                st.trusted_attesters.insert(nid.to_string());
            }
            "mint" => {
                for e in entries {
                    let d = e
                        .get("delta")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing mint delta"))?;
                    st.total_minted = st
                        .total_minted
                        .checked_add(d)
                        .ok_or_else(|| LedgerError::new("CorruptedJournal", "total_minted overflow"))?;
                }
            }
            "escrow_lock" => {
                let job_id = meta
                    .get("job_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing escrow job_id"))?
                    .to_string();
                let client = meta
                    .get("client")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing escrow client"))?
                    .to_string();
                let locked = meta
                    .get("locked")
                    .and_then(|v| v.as_i64())
                    .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing escrow locked"))?;
                st.escrows.insert(
                    job_id.clone(),
                    EscrowRecord {
                        escrow_account: format!("escrow:{job_id}"),
                        job_id,
                        client,
                        locked,
                        state: "locked".to_string(),
                        receipt_hash: None,
                        charged: None,
                        worker_pay: None,
                        commons_fee: None,
                        refund: None,
                    },
                );
            }
            "settle" => {
                let job_id = meta
                    .get("job_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing settle job_id"))?;
                let rh = meta
                    .get("receipt_hash")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing settle receipt_hash"))?
                    .to_string();
                let esc = st.escrows.get_mut(job_id).ok_or_else(|| {
                    LedgerError::new("CorruptedJournal", format!("settle for missing escrow {job_id}"))
                })?;
                esc.state = "settled".to_string();
                esc.receipt_hash = Some(rh.clone());
                esc.charged = meta.get("charged").and_then(|v| v.as_i64());
                esc.worker_pay = meta.get("worker_pay").and_then(|v| v.as_i64());
                esc.commons_fee = meta.get("commons_fee").and_then(|v| v.as_i64());
                esc.refund = meta.get("refund").and_then(|v| v.as_i64());
                st.settled_receipts.insert(rh);
            }
            "sla_slash_refund" => {
                let job_id = meta
                    .get("job_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing slash job_id"))?;
                let esc = st.escrows.get_mut(job_id).ok_or_else(|| {
                    LedgerError::new("CorruptedJournal", format!("slash for missing escrow {job_id}"))
                })?;
                esc.state = "refunded".to_string();
                let w = meta
                    .get("worker_node_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing slash worker_node_id"))?
                    .to_string();
                let s = st.worker_strikes.entry(w).or_insert(0);
                *s = s
                    .checked_add(1)
                    .ok_or_else(|| LedgerError::new("CorruptedJournal", "strikes overflow"))?;
            }
            "payout" => {
                for e in entries {
                    let d = e
                        .get("delta")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| LedgerError::new("CorruptedJournal", "missing payout delta"))?;
                    let neg = d
                        .checked_neg()
                        .ok_or_else(|| LedgerError::new("CorruptedJournal", "payout delta overflow"))?;
                    st.total_paid_out = st
                        .total_paid_out
                        .checked_add(neg)
                        .ok_or_else(|| LedgerError::new("CorruptedJournal", "total_paid_out overflow"))?;
                }
            }
            other => {
                return Err(LedgerError::new(
                    "CorruptedJournal",
                    format!("unknown journal row kind {other}"),
                ));
            }
        }
        Ok(())
    }

    fn sync_from_journal_locked(
        &self,
        st: &mut LedgerState,
        full_disk_verify: bool,
    ) -> Result<(), LedgerError> {
        let Some(jp) = &self.journal_path else {
            return Ok(());
        };
        let cp = self.verify_checkpoint_locked()?;
        if !jp.is_file() {
            if let Some((cp_seq, _)) = cp {
                if cp_seq > 0 {
                    return Err(LedgerError::new(
                        "JournalTruncated",
                        format!("journal deleted while checkpoint expects seq {cp_seq}"),
                    ));
                }
            }
            return Ok(());
        }
        let file = File::open(jp)
            .map_err(|e| LedgerError::new("CorruptedJournal", format!("open journal: {e}")))?;
        let lines: Vec<String> = BufReader::new(file)
            .lines()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| LedgerError::new("CorruptedJournal", format!("read journal: {e}")))?
            .into_iter()
            .filter(|ln| !ln.trim().is_empty())
            .collect();

        if lines.len() < st.chain.len() {
            return Err(LedgerError::new(
                "JournalTruncated",
                format!("journal shrank on disk ({} < {})", lines.len(), st.chain.len()),
            ));
        }
        if let Some((cp_seq, _)) = &cp {
            if lines.len() < *cp_seq {
                return Err(LedgerError::new(
                    "JournalTruncated",
                    format!(
                        "journal truncated to {} rows; signed checkpoint requires seq {}",
                        lines.len(),
                        cp_seq
                    ),
                ));
            }
            if lines.len() > *cp_seq {
                return Err(LedgerError::new(
                    "CorruptedJournal",
                    format!(
                        "uncheckpointed/forged rows beyond signed checkpoint ({} > {})",
                        lines.len(),
                        cp_seq
                    ),
                ));
            }
        } else if !lines.is_empty() && self.signer.is_some() {
            return Err(LedgerError::new(
                "CorruptedCheckpoint",
                "missing signed checkpoint for non-empty journal",
            ));
        }

        let (mut staged, start_offset) = if full_disk_verify {
            (LedgerState::empty(), 0usize)
        } else {
            if lines.len() == st.chain.len() {
                if let Some((cp_seq, cp_head)) = &cp {
                    if st.chain.len() != *cp_seq || st.head_hash != *cp_head {
                        return Err(LedgerError::new(
                            "JournalTruncated",
                            "journal head does not match signed checkpoint",
                        ));
                    }
                }
                return Ok(());
            }
            (st.clone(), st.chain.len())
        };

        let mut prev = staged.head_hash.clone();
        for (offset, line) in lines[start_offset..].iter().enumerate() {
            let seq = start_offset + offset + 1;
            let row: Value = serde_json::from_str(line).map_err(|e| {
                LedgerError::new("CorruptedJournal", format!("invalid JSON at seq {seq}: {e}"))
            })?;
            let digest = self.verify_row_hash_and_sig(&row, seq, &prev)?;
            Self::apply_row_to_state(&row, &mut staged)?;
            staged.chain.push(row);
            prev = digest;
        }
        staged.head_hash = prev;

        if let Some((cp_seq, cp_head)) = &cp {
            if staged.chain.len() != *cp_seq || staged.head_hash != *cp_head {
                return Err(LedgerError::new(
                    "JournalTruncated",
                    "journal head does not match signed checkpoint",
                ));
            }
        }
        let total_balances: i128 = staged.balances.values().map(|&v| v as i128).sum();
        let expected_total: i128 = (staged.total_minted as i128) - (staged.total_paid_out as i128);
        if total_balances != expected_total {
            return Err(LedgerError::new(
                "CorruptedJournal",
                "conservation invariant failed on sync",
            ));
        }
        *st = staged;
        Ok(())
    }

    fn append_locked(
        &self,
        st: &mut LedgerState,
        kind: &str,
        actor: &str,
        entries: Vec<Value>,
        meta: Value,
    ) -> Result<Value, LedgerError> {
        let mut row = Map::new();
        row.insert("seq".into(), Value::from((st.chain.len() + 1) as u64));
        row.insert("at".into(), Value::from(now_epoch_i64()));
        row.insert("kind".into(), Value::String(kind.to_string()));
        row.insert("actor".into(), Value::String(actor.to_string()));
        row.insert("entries".into(), Value::Array(entries));
        row.insert("meta".into(), meta);
        row.insert("prev".into(), Value::String(st.head_hash.clone()));

        let raw = canonical_json(&Value::Object(row.clone()))?;
        let digest = sha256_hex(&raw);
        row.insert("hash".into(), Value::String(digest.clone()));
        if let Some(signer) = &self.signer {
            let mut msg = Vec::with_capacity(LEDGER_ROW_DOMAIN.len() + digest.len());
            msg.extend_from_slice(LEDGER_ROW_DOMAIN);
            msg.extend_from_slice(digest.as_bytes());
            let sig = signer.sign_ed25519(&msg);
            row.insert("ledger_node_id".into(), Value::String(signer.node_id.clone()));
            row.insert("ledger_sig".into(), Value::String(sig));
        }
        let row_val = Value::Object(row);
        if let Some(jp) = &self.journal_path {
            if let Some(parent) = jp.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| LedgerError::new("IoError", format!("mkdir journal dir: {e}")))?;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
            let line = canonical_json(&row_val)?;
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(jp)
                .map_err(|e| LedgerError::new("IoError", format!("open journal append: {e}")))?;
            f.write_all(&line)
                .and_then(|_| f.write_all(b"\n"))
                .and_then(|_| f.sync_all())
                .map_err(|e| LedgerError::new("IoError", format!("write journal: {e}")))?;
        }
        st.head_hash = digest;
        st.chain.push(row_val.clone());
        self.write_checkpoint_locked(st)?;
        Ok(row_val)
    }

    pub fn balance_of(&self, account: &str) -> Result<i64, LedgerError> {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let _flock = self.acquire_flock()?;
        self.sync_from_journal_locked(&mut st, false)?;
        Ok(*st.balances.get(account).unwrap_or(&0))
    }

    pub fn register_worker(&self, caller: &str, node_id: &str) -> Result<Value, LedgerError> {
        let actor = self.require(caller, "economy.admin:register")?;
        if !is_hex64(node_id) {
            return Err(LedgerError::new(
                "InvalidWorker",
                "worker node_id must be 64-hex Ed25519 public key",
            ));
        }
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let _flock = self.acquire_flock()?;
        self.sync_from_journal_locked(&mut st, false)?;
        let mut staged = st.clone();
        staged.registered_workers.insert(node_id.to_string());
        staged.balances.entry(format!("laptop:{node_id}")).or_insert(0);
        let row = self.append_locked(
            &mut staged,
            "register_worker",
            &actor,
            vec![],
            serde_json::json!({"worker_node_id": node_id}),
        )?;
        *st = staged;
        Ok(row)
    }

    pub fn register_attester(&self, caller: &str, node_id: &str) -> Result<Value, LedgerError> {
        let actor = self.require(caller, "economy.admin:register")?;
        if !is_hex64(node_id) {
            return Err(LedgerError::new(
                "InvalidAttester",
                "attester node_id must be 64-hex Ed25519 public key",
            ));
        }
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let _flock = self.acquire_flock()?;
        self.sync_from_journal_locked(&mut st, false)?;
        let mut staged = st.clone();
        staged.trusted_attesters.insert(node_id.to_string());
        let row = self.append_locked(
            &mut staged,
            "register_attester",
            &actor,
            vec![],
            serde_json::json!({"attester_node_id": node_id}),
        )?;
        *st = staged;
        Ok(row)
    }

    pub fn mint_credits(
        &self,
        caller: &str,
        account: &str,
        amount: i64,
        reason: &str,
    ) -> Result<Value, LedgerError> {
        let actor = self.require(caller, "economy.treasury:mint")?;
        if amount <= 0 {
            return Err(LedgerError::new(
                "InvalidAmount",
                "mint amount must be positive int",
            ));
        }
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let _flock = self.acquire_flock()?;
        self.sync_from_journal_locked(&mut st, false)?;
        let cur = *st.balances.get(account).unwrap_or(&0);
        let new_bal = cur
            .checked_add(amount)
            .ok_or_else(|| LedgerError::new("InvalidAmount", "balance overflow on mint"))?;
        let new_minted = st
            .total_minted
            .checked_add(amount)
            .ok_or_else(|| LedgerError::new("InvalidAmount", "total_minted overflow"))?;
        let mut staged = st.clone();
        staged.balances.insert(account.to_string(), new_bal);
        staged.total_minted = new_minted;
        let row = self.append_locked(
            &mut staged,
            "mint",
            &actor,
            vec![serde_json::json!({"account": account, "delta": amount})],
            serde_json::json!({"reason": reason}),
        )?;
        *st = staged;
        Ok(row)
    }

    pub fn lock_escrow(
        &self,
        caller: &str,
        client_account: &str,
        job_id: &str,
        max_credits: i64,
    ) -> Result<Value, LedgerError> {
        let actor = self.require(caller, "economy.escrow:lock")?;
        if max_credits <= 0 {
            return Err(LedgerError::new(
                "InvalidAmount",
                "escrow max_credits must be positive int",
            ));
        }
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let _flock = self.acquire_flock()?;
        self.sync_from_journal_locked(&mut st, false)?;
        if st.escrows.contains_key(job_id) {
            return Err(LedgerError::new(
                "DuplicateJob",
                format!("escrow already exists for {job_id}"),
            ));
        }
        let avail = *st.balances.get(client_account).unwrap_or(&0);
        if avail < max_credits {
            return Err(LedgerError::new(
                "InsufficientFunds",
                format!("{client_account} has {avail} < {max_credits}"),
            ));
        }
        let escrow_acct = format!("escrow:{job_id}");
        let rem = avail
            .checked_sub(max_credits)
            .ok_or_else(|| LedgerError::new("InvalidAmount", "client balance underflow"))?;
        let mut staged = st.clone();
        staged.balances.insert(client_account.to_string(), rem);
        staged.balances.insert(escrow_acct.clone(), max_credits);
        staged.escrows.insert(
            job_id.to_string(),
            EscrowRecord {
                job_id: job_id.to_string(),
                client: client_account.to_string(),
                escrow_account: escrow_acct.clone(),
                locked: max_credits,
                state: "locked".to_string(),
                receipt_hash: None,
                charged: None,
                worker_pay: None,
                commons_fee: None,
                refund: None,
            },
        );
        let row = self.append_locked(
            &mut staged,
            "escrow_lock",
            &actor,
            vec![
                serde_json::json!({"account": client_account, "delta": -max_credits}),
                serde_json::json!({"account": escrow_acct, "delta": max_credits}),
            ],
            serde_json::json!({"job_id": job_id, "client": client_account, "locked": max_credits}),
        )?;
        *st = staged;
        Ok(row)
    }

    pub fn settle_receipt(&self, caller: &str, receipt: &Value) -> Result<Value, LedgerError> {
        let actor = self.require(caller, "economy.receipt:settle")?;
        let obj = receipt
            .as_object()
            .ok_or_else(|| LedgerError::new("InvalidReceipt", "receipt must be a JSON object"))?;
        let job_id = obj.get("job_id").and_then(|v| v.as_str()).unwrap_or("");
        let worker_id = obj
            .get("worker_node_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let isolation = obj.get("isolation").and_then(|v| v.as_str()).unwrap_or("");
        if !ALLOWED_ISOLATION.contains(&isolation) {
            return Err(LedgerError::new(
                "UnsandboxedRefused",
                format!("isolation {isolation:?} not allowed"),
            ));
        }
        if obj.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return Err(LedgerError::new(
                "FailedJobRefused",
                "cannot settle a failed job; use slash_and_refund",
            ));
        }

        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let _flock = self.acquire_flock()?;
        self.sync_from_journal_locked(&mut st, false)?;

        let (locked, escrow_acct, client_acct) = {
            let esc = st
                .escrows
                .get(job_id)
                .ok_or_else(|| LedgerError::new("NoEscrow", format!("unknown escrow for job {job_id}")))?;
            if esc.state != "locked" {
                return Err(LedgerError::new(
                    "EscrowClosed",
                    format!("escrow for {job_id} already {}", esc.state),
                ));
            }
            (esc.locked, esc.escrow_account.clone(), esc.client.clone())
        };

        let rh = verify_attested_receipt(receipt, &st.trusted_attesters, &st.registered_workers)?;
        if st.settled_receipts.contains(&rh) {
            return Err(LedgerError::new(
                "DoubleSpend",
                format!("receipt {} already settled", &rh[..12]),
            ));
        }

        let cost = price_receipt(receipt)?;
        let charged = cost.min(locked);
        let refund = locked - charged;
        let worker_pay = ((charged as i128 * WORKER_SHARE_BPS as i128) / 10_000i128) as i64;
        let commons_fee = charged - worker_pay;
        let worker_acct = format!("laptop:{worker_id}");

        let mut staged = st.clone();
        let esc_bal = staged.balances.entry(escrow_acct.clone()).or_insert(0);
        *esc_bal = esc_bal
            .checked_sub(locked)
            .ok_or_else(|| LedgerError::new("InvalidAmount", "escrow balance underflow"))?;
        let w_bal = staged.balances.entry(worker_acct.clone()).or_insert(0);
        *w_bal = w_bal
            .checked_add(worker_pay)
            .ok_or_else(|| LedgerError::new("InvalidAmount", "worker balance overflow"))?;
        let c_bal = staged.balances.entry("commons:stewardship".to_string()).or_insert(0);
        *c_bal = c_bal
            .checked_add(commons_fee)
            .ok_or_else(|| LedgerError::new("InvalidAmount", "commons balance overflow"))?;
        if refund > 0 {
            let cl_bal = staged.balances.entry(client_acct.clone()).or_insert(0);
            *cl_bal = cl_bal
                .checked_add(refund)
                .ok_or_else(|| LedgerError::new("InvalidAmount", "client refund overflow"))?;
        }

        if let Some(esc) = staged.escrows.get_mut(job_id) {
            esc.state = "settled".to_string();
            esc.receipt_hash = Some(rh.clone());
            esc.charged = Some(charged);
            esc.worker_pay = Some(worker_pay);
            esc.commons_fee = Some(commons_fee);
            esc.refund = Some(refund);
        }
        staged.settled_receipts.insert(rh.clone());

        let mut entries = vec![
            serde_json::json!({"account": escrow_acct, "delta": -locked}),
            serde_json::json!({"account": worker_acct, "delta": worker_pay}),
            serde_json::json!({"account": "commons:stewardship", "delta": commons_fee}),
        ];
        if refund > 0 {
            entries.push(serde_json::json!({"account": client_acct, "delta": refund}));
        }
        let attester_id = obj
            .get("attester_node_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let row = self.append_locked(
            &mut staged,
            "settle",
            &actor,
            entries,
            serde_json::json!({
                "job_id": job_id,
                "worker_node_id": worker_id,
                "attester_node_id": attester_id,
                "isolation": isolation,
                "receipt_hash": rh,
                "charged": charged,
                "worker_pay": worker_pay,
                "commons_fee": commons_fee,
                "refund": refund,
            }),
        )?;
        *st = staged;
        Ok(row)
    }

    pub fn slash_and_refund(
        &self,
        caller: &str,
        job_id: &str,
        worker_node_id: &str,
        reason: &str,
    ) -> Result<Value, LedgerError> {
        let actor = self.require(caller, "economy.escrow:slash")?;
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let _flock = self.acquire_flock()?;
        self.sync_from_journal_locked(&mut st, false)?;
        let (locked, escrow_acct, client_acct) = {
            let esc = st
                .escrows
                .get(job_id)
                .ok_or_else(|| LedgerError::new("NoEscrow", format!("unknown escrow {job_id}")))?;
            if esc.state != "locked" {
                return Err(LedgerError::new(
                    "EscrowClosed",
                    format!("escrow already {}", esc.state),
                ));
            }
            (esc.locked, esc.escrow_account.clone(), esc.client.clone())
        };
        let mut staged = st.clone();
        let esc_bal = staged.balances.entry(escrow_acct.clone()).or_insert(0);
        *esc_bal = esc_bal
            .checked_sub(locked)
            .ok_or_else(|| LedgerError::new("InvalidAmount", "escrow balance underflow on slash"))?;
        let cl_bal = staged.balances.entry(client_acct.clone()).or_insert(0);
        *cl_bal = cl_bal
            .checked_add(locked)
            .ok_or_else(|| LedgerError::new("InvalidAmount", "client balance overflow on slash"))?;
        if let Some(esc) = staged.escrows.get_mut(job_id) {
            esc.state = "refunded".to_string();
        }
        let strikes = {
            let e = staged.worker_strikes.entry(worker_node_id.to_string()).or_insert(0);
            *e = e
                .checked_add(1)
                .ok_or_else(|| LedgerError::new("InvalidAmount", "worker strikes overflow"))?;
            *e
        };
        let row = self.append_locked(
            &mut staged,
            "sla_slash_refund",
            &actor,
            vec![
                serde_json::json!({"account": escrow_acct, "delta": -locked}),
                serde_json::json!({"account": client_acct, "delta": locked}),
            ],
            serde_json::json!({
                "job_id": job_id,
                "worker_node_id": worker_node_id,
                "reason": reason,
                "strikes": strikes,
            }),
        )?;
        *st = staged;
        Ok(row)
    }

    pub fn approve_payout(
        &self,
        caller: &str,
        worker_node_id: &str,
        credits: i64,
        rail: &str,
    ) -> Result<Value, LedgerError> {
        let actor = self.require(caller, "economy.payout:approve")?;
        if credits <= 0 {
            return Err(LedgerError::new(
                "InvalidAmount",
                "payout credits must be positive int",
            ));
        }
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let _flock = self.acquire_flock()?;
        self.sync_from_journal_locked(&mut st, false)?;
        let acct = format!("laptop:{worker_node_id}");
        let avail = *st.balances.get(&acct).unwrap_or(&0);
        if avail < credits {
            return Err(LedgerError::new(
                "InsufficientFunds",
                format!("{acct} has {avail} < {credits}"),
            ));
        }
        let rem = avail
            .checked_sub(credits)
            .ok_or_else(|| LedgerError::new("InvalidAmount", "worker balance underflow on payout"))?;
        let new_paid = st
            .total_paid_out
            .checked_add(credits)
            .ok_or_else(|| LedgerError::new("InvalidAmount", "total_paid_out overflow"))?;
        let mut staged = st.clone();
        staged.balances.insert(acct.clone(), rem);
        staged.total_paid_out = new_paid;
        let usd = (credits as f64 * CREDIT_USD_MICROS as f64) / 1_000_000.0;
        let usd_r = (usd * 10000.0).round() / 10000.0;
        let kes_r = (usd * KES_PER_USD * 100.0).round() / 100.0;
        let row = self.append_locked(
            &mut staged,
            "payout",
            &actor,
            vec![serde_json::json!({"account": acct, "delta": -credits})],
            serde_json::json!({
                "worker_node_id": worker_node_id,
                "rail": rail,
                "usd": usd_r,
                "kes": kes_r,
            }),
        )?;
        *st = staged;
        Ok(row)
    }

    pub fn verify_integrity(&self) -> Value {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let _flock = match self.acquire_flock() {
            Ok(g) => g,
            Err(e) => {
                return serde_json::json!({
                    "ok": false,
                    "broken_at": st.chain.len(),
                    "reason": format!("{}:{}", e.code, e.message),
                });
            }
        };
        if let Err(e) = self.sync_from_journal_locked(&mut st, true) {
            return serde_json::json!({
                "ok": false,
                "broken_at": st.chain.len(),
                "reason": format!("{}:{}", e.code, e.message),
            });
        }
        let mut prev = "0".repeat(64);
        for (i, row) in st.chain.iter().enumerate() {
            let idx = i + 1;
            match self.verify_row_hash_and_sig(row, idx, &prev) {
                Ok(h) => prev = h,
                Err(e) => {
                    return serde_json::json!({
                        "ok": false,
                        "broken_at": idx,
                        "reason": format!("{}:{}", e.code, e.message),
                    });
                }
            }
        }
        let total_balances: i128 = st.balances.values().map(|&v| v as i128).sum();
        let expected_total: i128 = (st.total_minted as i128) - (st.total_paid_out as i128);
        if total_balances != expected_total {
            return serde_json::json!({
                "ok": false,
                "broken_at": st.chain.len(),
                "reason": format!("conservation_mismatch:{total_balances}!={expected_total}"),
            });
        }
        serde_json::json!({
            "ok": true,
            "rows": st.chain.len(),
            "head": st.head_hash,
            "signed_journal": self.signer.is_some(),
            "total_minted": st.total_minted,
            "total_paid_out": st.total_paid_out,
            "circulating_credits": i64::try_from(total_balances).unwrap_or(i64::MAX),
            "settled_receipts": st.settled_receipts.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allow_all() -> AuthorizerFn {
        Box::new(|_, _| true)
    }

    #[test]
    fn fail_closed_default_authorizer() {
        let ledger = ComputeEconomyLedger::open(None, None, None).unwrap();
        let err = ledger.mint_credits("any", "client:a", 100, "test").unwrap_err();
        assert_eq!(err.code, "CapabilityDenied");
    }

    #[test]
    fn canonical_json_escapes_unicode_like_python() {
        let v = serde_json::json!({"b": "Habari 🌍", "a": 1});
        let raw = String::from_utf8(canonical_json(&v).unwrap()).unwrap();
        assert_eq!(raw, r#"{"a":1,"b":"Habari \ud83c\udf0d"}"#);
    }

    #[test]
    fn end_to_end_dual_ed25519_receipt_and_conservation() {
        let worker = NodeIdentity::from_seed_bytes([11u8; 32]);
        let attester = NodeIdentity::from_seed_bytes([22u8; 32]);
        let ledger_id = NodeIdentity::from_seed_bytes([33u8; 32]);
        let ledger = ComputeEconomyLedger::open(None, Some(allow_all()), Some(ledger_id)).unwrap();

        ledger.register_worker("admin", &worker.node_id).unwrap();
        ledger.register_attester("admin", &attester.node_id).unwrap();
        ledger.mint_credits("treasury", "client:nairobi", 5000, "topup").unwrap();
        ledger.lock_escrow("client", "client:nairobi", "job-1", 1000).unwrap();

        let body = serde_json::json!({
            "job_id": "job-1",
            "worker_node_id": worker.node_id,
            "isolation": "W",
            "fuel_units": 300,
            "cpu_ms": 250,
            "completion_tokens": 100,
            "ok": true,
        });
        let signed = sign_work_receipt(&body, &worker).unwrap();
        // Self-attestation must fail closed
        assert_eq!(
            attest_work_receipt(&signed, &worker).unwrap_err().code,
            "SelfAttestationRefused"
        );
        let attested = attest_work_receipt(&signed, &attester).unwrap();
        let row = ledger.settle_receipt("settler", &attested).unwrap();
        // Cost = 300 + ceil(250/100)=3 + 100 = 403; worker_pay = (403*8500)/10000 = 342; commons = 61; refund = 597
        assert_eq!(row["meta"]["charged"].as_i64(), Some(403));
        assert_eq!(row["meta"]["worker_pay"].as_i64(), Some(342));
        assert_eq!(row["meta"]["commons_fee"].as_i64(), Some(61));
        assert_eq!(row["meta"]["refund"].as_i64(), Some(597));
        assert_eq!(ledger.balance_of(&format!("laptop:{}", worker.node_id)).unwrap(), 342);
        assert_eq!(ledger.balance_of("commons:stewardship").unwrap(), 61);
        assert_eq!(ledger.balance_of("client:nairobi").unwrap(), 4597);
        let v = ledger.verify_integrity();
        assert_eq!(v["ok"], Value::Bool(true));
        assert_eq!(v["circulating_credits"], Value::from(5000));
    }

    #[test]
    fn pop_replay_cache_blocks_reuse() {
        let cache = PopReplayCache::new(None, 600.0);
        let req = "aa".repeat(32);
        let msg = "bb".repeat(32);
        let sig = "cc".repeat(64);
        assert!(cache.check_and_consume(&req, &msg, &sig).unwrap());
        assert!(!cache.check_and_consume(&req, &msg, &sig).unwrap());
    }
}
