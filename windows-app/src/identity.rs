//! Pure-Rust Ed25519 node identity for ce-net on Windows 10/11 (zero OpenSSL/Python needed).
//!
//! Writes canonical RFC 8410 PKCS#8 PEM (`node.key`), SPKI PEM (`node.pub`), and
//! `ce-<sha256(node.pub)[..16]>` (`node-id`) into `~/.ce-net/identity/`, matching
//! `ce-net.com/join` and `ce-net.com/join.ps1` byte-for-byte.
//!
//! Security guarantees:
//! - Refuses symlinks / reparse points on every ancestor and target file.
//! - Atomic write (temp file + ACL lockdown + rename).
//! - Corrupt or non-Ed25519 key files are rejected / quarantined rather than silently overwritten.
//! - Windows ACL lockdown (`icacls /inheritance:r /grant:r "*<SID>:F"`) + POSIX `0600`/`0700`.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// RFC 8410 Ed25519 PrivateKeyInfo DER header (16 bytes) + 32-byte raw seed = 48 bytes.
const PKCS8_ED25519_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06,
    0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// RFC 8410 Ed25519 SubjectPublicKeyInfo (SPKI) DER header (12 bytes) + 32-byte pubkey = 44 bytes.
const SPKI_ED25519_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65,
    0x70, 0x03, 0x21, 0x00,
];

#[derive(Clone, Debug)]
pub struct NodeIdentity {
    pub node_id: String,
    pub public_key_hex: String,
    pub public_key_pem: String,
    pub identity_dir: PathBuf,
    pub created_new: bool,
    signing_key: SigningKey,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedProof {
    pub node_id: String,
    pub public_key_hex: String,
    pub nonce: String,
    pub ts_unix: u64,
    pub signature_hex: String,
}

impl NodeIdentity {
    /// Ensures an Ed25519 identity exists in `ce_home/identity` (never overwrites a valid key).
    pub fn ensure_in(ce_home: &Path) -> Result<Self, String> {
        let id_dir = ce_home.join("identity");
        refuse_symlink_path(ce_home)?;
        refuse_symlink_path(&id_dir)?;
        fs::create_dir_all(&id_dir).map_err(|e| format!("create identity dir: {e}"))?;
        lockdown_dir_permissions(&id_dir)?;

        let key_path = id_dir.join("node.key");
        let pub_path = id_dir.join("node.pub");
        let id_path = id_dir.join("node-id");

        refuse_symlink_path(&key_path)?;
        refuse_symlink_path(&pub_path)?;
        refuse_symlink_path(&id_path)?;

        let (signing_key, created_new) = if key_path.exists() {
            let pem = fs::read_to_string(&key_path)
                .map_err(|e| format!("read existing node.key: {e}"))?;
            let sk = parse_pkcs8_ed25519_pem(&pem)?;
            (sk, false)
        } else {
            let sk = SigningKey::generate(&mut OsRng);
            let pem = encode_pkcs8_ed25519_pem(&sk);
            write_file_atomic(&key_path, pem.as_bytes(), true)?;
            (sk, true)
        };

        let vk = signing_key.verifying_key();
        let pub_pem = encode_spki_ed25519_pem(&vk);
        if created_new || !pub_path.exists() {
            write_file_atomic(&pub_path, pub_pem.as_bytes(), false)?;
        }

        let actual_pub_bytes = fs::read(&pub_path).unwrap_or_else(|_| pub_pem.as_bytes().to_vec());
        let derived_id = derive_node_id(&actual_pub_bytes);
        if created_new || !id_path.exists() {
            write_file_atomic(&id_path, format!("{derived_id}\n").as_bytes(), false)?;
        }

        let node_id = fs::read_to_string(&id_path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| s.starts_with("ce-") && s.len() >= 11)
            .unwrap_or(derived_id);

        Ok(Self {
            node_id,
            public_key_hex: hex::encode(vk.as_bytes()),
            public_key_pem: pub_pem,
            identity_dir: id_dir,
            created_new,
            signing_key,
        })
    }

    pub fn ensure_default() -> Result<Self, String> {
        Self::ensure_in(&crate::theme::ce_net_home())
    }

    /// Quarantines a corrupt `node.key` (e.g., truncated or non-Ed25519 PEM) with a timestamp suffix
    /// and generates a clean Ed25519 keypair, returning the quarantined backup path.
    pub fn recover_corrupt_key(ce_home: &Path) -> Result<(Self, Option<PathBuf>), String> {
        let id_dir = ce_home.join("identity");
        let key_path = id_dir.join("node.key");
        refuse_symlink_path(&key_path)?;
        let mut quarantined = None;
        if key_path.exists() {
            let raw = fs::read_to_string(&key_path).unwrap_or_default();
            if parse_pkcs8_ed25519_pem(&raw).is_err() {
                let ts = now_unix();
                let backup = id_dir.join(format!("node.key.corrupt.{ts}"));
                fs::rename(&key_path, &backup)
                    .map_err(|e| format!("quarantine corrupt node.key: {e}"))?;
                let _ = fs::remove_file(id_dir.join("node.pub"));
                let _ = fs::remove_file(id_dir.join("node-id"));
                quarantined = Some(backup);
            }
        }
        let ident = Self::ensure_in(ce_home)?;
        Ok((ident, quarantined))
    }

    pub fn sign_bytes(&self, msg: &[u8]) -> [u8; 64] {
        self.signing_key.sign(msg).to_bytes()
    }

    pub fn sign_hex(&self, msg: &[u8]) -> String {
        hex::encode(self.sign_bytes(msg))
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing_key.verifying_key()
    }

    /// Produces a fresh Ed25519 proof-of-possession signature over `domain|node_id|nonce|ts|payload`.
    pub fn sign_pop(&self, domain: &str, payload: &str) -> SignedProof {
        let mut nonce_raw = [0u8; 16];
        OsRng.fill_bytes(&mut nonce_raw);
        let nonce = hex::encode(nonce_raw);
        let ts_unix = now_unix();
        let canonical = format!("{domain}|{}|{nonce}|{ts_unix}|{payload}", self.node_id);
        let signature_hex = self.sign_hex(canonical.as_bytes());
        SignedProof {
            node_id: self.node_id.clone(),
            public_key_hex: self.public_key_hex.clone(),
            nonce,
            ts_unix,
            signature_hex,
        }
    }
}

/// Verifies an Ed25519 `SignedProof` fail-closed against `domain` and `payload`.
pub fn verify_pop(proof: &SignedProof, domain: &str, payload: &str) -> Result<(), String> {
    let pk_bytes = hex::decode(&proof.public_key_hex)
        .map_err(|e| format!("invalid public_key_hex: {e}"))?;
    let pk_arr: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| "public_key_hex must be 32 bytes".to_string())?;
    let vk = VerifyingKey::from_bytes(&pk_arr)
        .map_err(|e| format!("invalid Ed25519 public key: {e}"))?;

    let sig_bytes = hex::decode(&proof.signature_hex)
        .map_err(|e| format!("invalid signature_hex: {e}"))?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| "signature_hex must be 64 bytes".to_string())?;
    let sig = Signature::from_bytes(&sig_arr);

    let canonical = format!(
        "{domain}|{}|{}|{}|{payload}",
        proof.node_id, proof.nonce, proof.ts_unix
    );
    vk.verify(canonical.as_bytes(), &sig)
        .map_err(|e| format!("Ed25519 signature verification failed: {e}"))
}

pub fn derive_node_id(pub_pem_bytes: &[u8]) -> String {
    let digest = Sha256::digest(pub_pem_bytes);
    format!("ce-{}", &hex::encode(digest)[..16])
}

pub fn encode_pkcs8_ed25519_pem(sk: &SigningKey) -> String {
    let mut der = Vec::with_capacity(48);
    der.extend_from_slice(&PKCS8_ED25519_PREFIX);
    der.extend_from_slice(sk.as_bytes());
    let b64 = B64.encode(der);
    format!("-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n")
}

pub fn encode_spki_ed25519_pem(vk: &VerifyingKey) -> String {
    let mut der = Vec::with_capacity(44);
    der.extend_from_slice(&SPKI_ED25519_PREFIX);
    der.extend_from_slice(vk.as_bytes());
    let b64 = B64.encode(der);
    format!("-----BEGIN PUBLIC KEY-----\n{b64}\n-----END PUBLIC KEY-----\n")
}

pub fn parse_pkcs8_ed25519_pem(pem: &str) -> Result<SigningKey, String> {
    let mut lines = Vec::new();
    let mut inside = false;
    for raw in pem.lines() {
        let line = raw.trim();
        if line == "-----BEGIN PRIVATE KEY-----" {
            inside = true;
            continue;
        }
        if line == "-----END PRIVATE KEY-----" {
            break;
        }
        if inside && !line.is_empty() {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return Err("missing PKCS#8 PRIVATE KEY PEM block (refusing non-Ed25519 or corrupt key)".into());
    }
    let b64 = lines.join("");
    let der = B64
        .decode(b64.as_bytes())
        .map_err(|e| format!("invalid base64 in node.key: {e}"))?;
    if der.len() != 48 || der[..16] != PKCS8_ED25519_PREFIX {
        return Err(format!(
            "unsupported private key format (expected 48-byte RFC 8410 Ed25519 PKCS#8 DER, got {} bytes)",
            der.len()
        ));
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&der[16..48]);
    Ok(SigningKey::from_bytes(&seed))
}

pub fn refuse_symlink_path(path: &Path) -> Result<(), String> {
    // Walk all existing ancestors (plus leaf) so an attacker cannot redirect a write
    // through an intermediate symlink or Windows NTFS directory junction (mklink /J).
    let mut cur = Some(path);
    while let Some(p) = cur {
        if let Ok(meta) = fs::symlink_metadata(p) {
            if is_reparse_or_symlink(&meta) {
                return Err(format!(
                    "refusing to read or write through symlink/reparse point: {}",
                    p.display()
                ));
            }
        }
        cur = p.parent().filter(|par| !par.as_os_str().is_empty() && *par != p);
    }
    Ok(())
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

pub fn write_file_atomic(dest: &Path, content: &[u8], secret: bool) -> Result<(), String> {
    refuse_symlink_path(dest)?;
    let parent = dest
        .parent()
        .ok_or_else(|| format!("destination has no parent dir: {}", dest.display()))?;
    refuse_symlink_path(parent)?;
    fs::create_dir_all(parent).map_err(|e| format!("create parent dir: {e}"))?;

    let mut rand_bytes = [0u8; 8];
    OsRng.fill_bytes(&mut rand_bytes);
    let tmp = parent.join(format!(
        ".{}.tmp.{}",
        dest.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
        hex::encode(rand_bytes)
    ));
    fs::write(&tmp, content).map_err(|e| format!("write temp file: {e}"))?;
    if secret {
        lockdown_file_permissions(&tmp)?;
    }
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("atomic rename to {}: {e}", dest.display())
    })?;
    Ok(())
}

fn lockdown_dir_permissions(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("chmod 700 {}: {e}", dir.display()))?;
    }
    #[cfg(target_os = "windows")]
    {
        lockdown_windows_acl(dir, true);
    }
    Ok(())
}

fn lockdown_file_permissions(file: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(file, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod 600 {}: {e}", file.display()))?;
    }
    #[cfg(target_os = "windows")]
    {
        lockdown_windows_acl(file, false);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn current_windows_sid() -> Option<String> {
    use std::process::Command;
    let out = Command::new("whoami")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let sid = line.trim().rsplit(',').next()?.trim().trim_matches('"');
    if sid.starts_with("S-1-") && sid.bytes().all(|b| b.is_ascii_digit() || b == b'-' || b == b'S') {
        Some(sid.to_string())
    } else {
        None
    }
}

#[cfg(target_os = "windows")]
fn lockdown_windows_acl(path: &Path, is_dir: bool) {
    use std::process::Command;
    // Prefer immutable current user SID (*S-1-...) over USERNAME env var.
    let principal = if let Some(sid) = current_windows_sid() {
        format!("*{sid}")
    } else if let Ok(user) = std::env::var("USERNAME") {
        user
    } else {
        return;
    };
    let grant = if is_dir {
        format!("{principal}:(OI)(CI)F")
    } else {
        format!("{principal}:F")
    };
    let _ = Command::new("icacls")
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &grant])
        .output();
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("ce-win-id-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn ed25519_identity_creates_loads_idempotently_and_signs_pop() {
        let home = temp_home("create");
        let id1 = NodeIdentity::ensure_in(&home).expect("create identity");
        assert!(id1.created_new);
        assert!(id1.node_id.starts_with("ce-"));
        assert_eq!(id1.node_id.len(), 19);
        assert_eq!(id1.public_key_hex.len(), 64);

        let id2 = NodeIdentity::ensure_in(&home).expect("reload identity");
        assert!(!id2.created_new);
        assert_eq!(id1.node_id, id2.node_id);
        assert_eq!(id1.public_key_hex, id2.public_key_hex);

        let pop = id2.sign_pop("ce://devices/register", "{\"os\":\"windows\"}");
        verify_pop(&pop, "ce://devices/register", "{\"os\":\"windows\"}")
            .expect("valid PoP must verify");

        // 1-bit tamper must fail closed.
        let mut tampered = pop.clone();
        let first = if tampered.signature_hex.starts_with('a') { 'b' } else { 'a' };
        tampered.signature_hex.replace_range(0..1, &first.to_string());
        assert!(verify_pop(&tampered, "ce://devices/register", "{\"os\":\"windows\"}").is_err());

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn rejects_rsa_pem_and_recovers_corrupt_key_by_quarantine() {
        let home = temp_home("corrupt");
        let id_dir = home.join("identity");
        fs::create_dir_all(&id_dir).unwrap();
        let fake_rsa = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----\n";
        fs::write(id_dir.join("node.key"), fake_rsa).unwrap();

        assert!(NodeIdentity::ensure_in(&home).is_err());

        let (recovered, backup) = NodeIdentity::recover_corrupt_key(&home).expect("recover");
        assert!(recovered.created_new);
        assert!(backup.expect("quarantine path").exists());
        let _ = fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn openssl_agrees_with_rfc8410_pem_and_refuses_symlinks() {
        let home = temp_home("ossl");
        let id = NodeIdentity::ensure_in(&home).expect("create");
        let key_path = home.join("identity/node.key");
        if let Ok(out) = std::process::Command::new("openssl")
            .args(["pkey", "-in"])
            .arg(&key_path)
            .arg("-pubout")
            .output()
        {
            if out.status.success() {
                let ossl_pub = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
                assert_eq!(ossl_pub, id.public_key_pem, "RFC 8410 SPKI must match OpenSSL byte-for-byte");
            }
        }

        // Symlink refusal check (direct leaf + intermediate ancestor)
        let link_home = temp_home("symlink");
        let real_dir = link_home.join("real");
        fs::create_dir_all(&real_dir).unwrap();
        let sym = link_home.join("identity");
        std::os::unix::fs::symlink(&real_dir, &sym).unwrap();
        assert!(NodeIdentity::ensure_in(&link_home).is_err());
        assert!(refuse_symlink_path(&sym.join("nested").join("node.key")).is_err());

        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&link_home);
    }
}
