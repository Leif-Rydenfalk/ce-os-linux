//! [neon] author: neon
//! Real Ed25519 `ce-cap/v1` cryptographic capability & sovereign device identity engine
//! for `ce-installer`.
//!
//! Wire-compatible with `ce-os-shell`'s `ce-cap/v1` canonical SHA-256 digest & Ed25519
//! signature format. Every privileged installation action (disk partition, SquashFS
//! unpack, boot-chain install, skin/ceiling provisioning, mesh join) requires a
//! cryptographically verified Ed25519 capability chain rooted at the sovereign device key.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

pub const CAP_VERSION: &str = "ce-cap/v1";

pub const SCOPE_INSTALL_DISK: &str = "ce.install.disk";
pub const SCOPE_INSTALL_ROOTFS: &str = "ce.install.rootfs";
pub const SCOPE_INSTALL_BOOT: &str = "ce.install.boot";
pub const SCOPE_OS_SKIN_SET: &str = "ce.os.skin.set";
pub const SCOPE_OS_CEILING_SET: &str = "ce.os.ceiling.set";
pub const SCOPE_MESH_JOIN: &str = "ce.mesh.join";
pub const SCOPE_BUILDER_PUBLISH: &str = "ce.builder.publish";
pub const SCOPE_OTA_APPLY: &str = "ce.ota.apply";
pub const SCOPE_OTA_ROLLBACK: &str = "ce.ota.rollback";

// [neon] Defab Org Owner full sovereign capability scopes (Leif / Defab org root)
pub const SCOPE_CELL_BUILD: &str = "cell.build";
pub const SCOPE_CELL_INSTALL: &str = "cell.install";
pub const SCOPE_SRC_CHECKOUT: &str = "src.checkout";
pub const SCOPE_CE_MOUNT: &str = "ce.mount";
pub const SCOPE_AI_AGENTS: &str = "ai.agents";
pub const SCOPE_AI_LLM_ALL: &str = "ai.llm.*";
pub const SCOPE_UI_WINDOW_OPEN: &str = "ui.window.open";
pub const SCOPE_GPU_EXEC: &str = "gpu.exec";
pub const SCOPE_OTA_APPLY_SHORT: &str = "ota.apply";
pub const SCOPE_NET_SCALE_ALL: &str = "net.scale:*";

// [neon] Strict least-privilege bwrap+scope isolation caps for non-owner strangers/community callers
pub const SCOPE_COMMUNITY_BWRAP_SANDBOX: &str = "bwrap.sandbox:read-only";
pub const SCOPE_COMMUNITY_PUBLIC_INFER: &str = "ce.public.infer";

/// [neon] Canonical full capability grant for Leif / Defab Org Owner on onboarded devices.
pub fn owner_full_caps() -> Vec<String> {
    vec![
        SCOPE_CELL_BUILD.to_string(),
        SCOPE_CELL_INSTALL.to_string(),
        SCOPE_SRC_CHECKOUT.to_string(),
        SCOPE_CE_MOUNT.to_string(),
        SCOPE_AI_AGENTS.to_string(),
        SCOPE_AI_LLM_ALL.to_string(),
        SCOPE_UI_WINDOW_OPEN.to_string(),
        SCOPE_GPU_EXEC.to_string(),
        SCOPE_OTA_APPLY_SHORT.to_string(),
        SCOPE_NET_SCALE_ALL.to_string(),
        // Backwards-compatible ce.* installer/OTA/mesh scopes
        SCOPE_INSTALL_DISK.to_string(),
        SCOPE_INSTALL_ROOTFS.to_string(),
        SCOPE_INSTALL_BOOT.to_string(),
        SCOPE_OS_SKIN_SET.to_string(),
        SCOPE_OS_CEILING_SET.to_string(),
        SCOPE_MESH_JOIN.to_string(),
        SCOPE_BUILDER_PUBLISH.to_string(),
        SCOPE_OTA_APPLY.to_string(),
        SCOPE_OTA_ROLLBACK.to_string(),
    ]
}

/// [neon] Least-privilege sandboxed capability set for non-owner strangers/community callers.
/// Enforces bubblewrap (`bwrap`) filesystem/namespace isolation and denies all owner scopes.
pub fn stranger_bwrap_caps() -> Vec<String> {
    vec![
        SCOPE_COMMUNITY_BWRAP_SANDBOX.to_string(),
        SCOPE_COMMUNITY_PUBLIC_INFER.to_string(),
    ]
}

/// Match a granted scope against a required scope (supports `prefix:*` / `prefix.*` wildcards
/// and `ota.apply` <-> `ce.ota.apply` canonical equivalence).
pub fn scope_satisfies(granted: &str, required: &str) -> bool {
    if granted == required {
        return true;
    }
    if (granted == SCOPE_OTA_APPLY_SHORT && required == SCOPE_OTA_APPLY)
        || (granted == SCOPE_OTA_APPLY && required == SCOPE_OTA_APPLY_SHORT)
    {
        return true;
    }
    if let Some(prefix) = granted.strip_suffix('*') {
        if required.starts_with(prefix) {
            return true;
        }
    }
    false
}

#[derive(Debug, Error)]
pub enum CapError {
    #[error("invalid hex encoding in {field}: {msg}")]
    InvalidHex { field: &'static str, msg: String },
    #[error("invalid Ed25519 key in {field}: {msg}")]
    InvalidKey { field: &'static str, msg: String },
    #[error("invalid Ed25519 signature: {0}")]
    InvalidSignature(String),
    #[error("untrusted root issuer: {0}")]
    UntrustedRoot(String),
    #[error("delegation chain broken: child issuer {child_issuer} != parent subject {parent_subject}")]
    BrokenChain {
        child_issuer: String,
        parent_subject: String,
    },
    #[error("capability escalation rejected: child scope '{scope}' not granted by parent")]
    ScopeEscalation { scope: String },
    #[error("capability expiry escalation: child expires {child_exp} > parent expires {parent_exp}")]
    ExpiryEscalation { child_exp: u64, parent_exp: u64 },
    #[error("capability expired at {expires_at} (now={now})")]
    Expired { expires_at: u64, now: u64 },
    #[error("capability not yet valid until {issued_at} (now={now})")]
    NotYetValid { issued_at: u64, now: u64 },
    #[error("capability does not grant required scope '{required}'")]
    ScopeDenied { required: String },
    #[error("capability bound to node '{token_node}', cannot act on '{target_node}'")]
    NodeMismatch {
        token_node: String,
        target_node: String,
    },
    #[error("unsupported capability version '{0}'")]
    UnsupportedVersion(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Cryptographically signed, attenuating `ce-cap/v1` capability token.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapabilityToken {
    pub version: String,
    pub issuer_pk_hex: String,
    pub subject_pk_hex: String,
    pub node_id: String,
    pub scopes: Vec<String>,
    pub issued_at_unix: u64,
    pub expires_at_unix: u64,
    pub nonce_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Box<CapabilityToken>>,
    pub signature_hex: String,
}

/// Sovereign Ed25519 identity material provisioned per device (never shared or centralized).
#[derive(Debug, Clone)]
pub struct SovereignIdentity {
    pub signing_key: SigningKey,
    pub verifying_key: VerifyingKey,
    pub node_id: String,
    pub public_key_hex: String,
}

/// Serializable public half of a sovereign identity stored in manifests & rootfs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SovereignPublicIdentity {
    pub node_id: String,
    pub public_key_hex: String,
    pub algorithm: String,
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Derive canonical sovereign node ID from Ed25519 verifying key (`ce-node-<12 hex>`).
pub fn derive_node_id(vk: &VerifyingKey) -> String {
    let digest = Sha256::digest(vk.as_bytes());
    format!("ce-node-{}", &hex::encode(digest)[..12])
}

impl SovereignIdentity {
    /// Generate a fresh sovereign Ed25519 controller keypair from OS CSPRNG.
    pub fn generate() -> Self {
        let signing_key = SigningKey::generate(&mut OsRng);
        Self::from_signing_key(signing_key)
    }

    pub fn from_signing_key(signing_key: SigningKey) -> Self {
        let verifying_key = signing_key.verifying_key();
        let node_id = derive_node_id(&verifying_key);
        let public_key_hex = hex::encode(verifying_key.as_bytes());
        Self {
            signing_key,
            verifying_key,
            node_id,
            public_key_hex,
        }
    }

    pub fn public_identity(&self) -> SovereignPublicIdentity {
        SovereignPublicIdentity {
            node_id: self.node_id.clone(),
            public_key_hex: self.public_key_hex.clone(),
            algorithm: "ed25519".to_string(),
        }
    }

    /// Sign arbitrary canonical bytes with this sovereign device's Ed25519 private key.
    pub fn sign_bytes(&self, payload: &[u8]) -> String {
        let sig: Signature = self.signing_key.sign(payload);
        hex::encode(sig.to_bytes())
    }

    /// Mint a root `ce-cap/v1` install capability covering all required install & Defab owner scopes.
    pub fn mint_install_capability(&self, ttl_secs: u64) -> CapabilityToken {
        CapabilityToken::mint_root(
            &self.signing_key,
            &self.verifying_key,
            self.node_id.clone(),
            owner_full_caps(),
            now_unix(),
            ttl_secs,
        )
    }

    /// [neon] Mint a full Defab Org Owner root capability (`owner_full_caps()`) for an onboarded laptop.
    pub fn mint_defab_owner_capability(
        &self,
        subject_pk: &VerifyingKey,
        node_id: impl Into<String>,
        ttl_secs: u64,
    ) -> CapabilityToken {
        CapabilityToken::mint_root(
            &self.signing_key,
            subject_pk,
            node_id,
            owner_full_caps(),
            now_unix(),
            ttl_secs,
        )
    }

    /// [neon] Mint a strictly isolated `bwrap+scope` least-privilege capability for a non-owner caller.
    pub fn mint_stranger_bwrap_capability(
        &self,
        stranger_pk: &VerifyingKey,
        node_id: impl Into<String>,
        ttl_secs: u64,
    ) -> CapabilityToken {
        CapabilityToken::mint_root(
            &self.signing_key,
            stranger_pk,
            node_id,
            stranger_bwrap_caps(),
            now_unix(),
            ttl_secs,
        )
    }

    /// Persist sovereign private key (`0600`), public key (`0644`), and node-id (`0644`) into `<dir>`
    /// using durable atomic write (`.tmp` + `sync_all` + `rename` + directory `fsync`).
    pub fn write_to_dir(&self, dir: &Path) -> Result<(), CapError> {
        fs::create_dir_all(dir)?;
        let write_atomic = |path: &Path, data: &[u8], mode: u32| -> Result<(), CapError> {
            use std::io::Write;
            let parent = path.parent().unwrap_or_else(|| Path::new("."));
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("identity");
            let tmp_path = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));
            let _ = fs::remove_file(&tmp_path);

            let write_res = (|| -> std::io::Result<()> {
                let mut opts = fs::OpenOptions::new();
                opts.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(mode);
                }
                let mut f = opts.open(&tmp_path)?;
                f.write_all(data)?;
                f.sync_all()?;
                drop(f);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&tmp_path, fs::Permissions::from_mode(mode))?;
                }
                fs::rename(&tmp_path, path)?;
                if let Ok(dir_fd) = fs::File::open(parent) {
                    let _ = dir_fd.sync_all();
                }
                Ok(())
            })();
            if write_res.is_err() {
                let _ = fs::remove_file(&tmp_path);
            }
            write_res?;
            Ok(())
        };

        let key_path = dir.join("sovereign.key");
        let pub_path = dir.join("sovereign.pub");
        let id_path = dir.join("node-id");

        write_atomic(
            &key_path,
            hex::encode(self.signing_key.to_bytes()).as_bytes(),
            0o600,
        )?;
        write_atomic(&pub_path, format!("{}\n", self.public_key_hex).as_bytes(), 0o644)?;
        write_atomic(&id_path, format!("{}\n", self.node_id).as_bytes(), 0o644)?;
        Ok(())
    }

    /// Load a previously persisted sovereign identity from `<dir>`.
    pub fn load_from_dir(dir: &Path) -> Result<Self, CapError> {
        let raw = fs::read_to_string(dir.join("sovereign.key"))?;
        let bytes = hex::decode(raw.trim()).map_err(|e| CapError::InvalidHex {
            field: "sovereign.key",
            msg: e.to_string(),
        })?;
        let arr: [u8; 32] = bytes.try_into().map_err(|_| CapError::InvalidKey {
            field: "sovereign.key",
            msg: "expected 32-byte Ed25519 secret key".to_string(),
        })?;
        Ok(Self::from_signing_key(SigningKey::from_bytes(&arr)))
    }
}

/// Verify an Ed25519 signature over arbitrary bytes using a hex-encoded public key.
pub fn verify_detached_signature(
    public_key_hex: &str,
    payload: &[u8],
    signature_hex: &str,
) -> Result<(), CapError> {
    let vk = decode_verifying_key(public_key_hex, "public_key_hex")?;
    let sig = decode_signature(signature_hex)?;
    vk.verify(payload, &sig)
        .map_err(|e| CapError::InvalidSignature(e.to_string()))
}

impl CapabilityToken {
    /// Deterministic SHA-256 digest matching `ce-os-shell` `ce-cap/v1` specification.
    pub fn canonical_digest(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"ce-cap/v1\n");
        h.update(self.version.as_bytes());
        h.update(b"\n");
        h.update(self.issuer_pk_hex.as_bytes());
        h.update(b"\n");
        h.update(self.subject_pk_hex.as_bytes());
        h.update(b"\n");
        h.update(self.node_id.as_bytes());
        h.update(b"\n");
        for s in &self.scopes {
            h.update(s.as_bytes());
            h.update(b",");
        }
        h.update(b"\n");
        h.update(self.issued_at_unix.to_be_bytes());
        h.update(self.expires_at_unix.to_be_bytes());
        h.update(self.nonce_hex.as_bytes());
        h.update(b"\n");
        if let Some(parent) = &self.parent {
            h.update(parent.canonical_digest());
            h.update(parent.signature_hex.as_bytes());
        } else {
            h.update(b"ROOT");
        }
        h.finalize().into()
    }

    pub fn mint_root(
        issuer_key: &SigningKey,
        subject_pk: &VerifyingKey,
        node_id: impl Into<String>,
        scopes: Vec<String>,
        issued_at_unix: u64,
        ttl_secs: u64,
    ) -> Self {
        let mut nonce = [0u8; 16];
        OsRng.fill_bytes(&mut nonce);
        let mut tok = Self {
            version: CAP_VERSION.to_string(),
            issuer_pk_hex: hex::encode(issuer_key.verifying_key().as_bytes()),
            subject_pk_hex: hex::encode(subject_pk.as_bytes()),
            node_id: node_id.into(),
            scopes,
            issued_at_unix,
            expires_at_unix: issued_at_unix.saturating_add(ttl_secs),
            nonce_hex: hex::encode(nonce),
            parent: None,
            signature_hex: String::new(),
        };
        let digest = tok.canonical_digest();
        let sig: Signature = issuer_key.sign(&digest);
        tok.signature_hex = hex::encode(sig.to_bytes());
        tok
    }

    /// Delegate an attenuated child token (subset of scopes, <= parent expiry).
    pub fn delegate(
        &self,
        delegator_key: &SigningKey,
        new_subject_pk: &VerifyingKey,
        attenuated_scopes: Vec<String>,
        issued_at_unix: u64,
        expires_at_unix: u64,
    ) -> Result<Self, CapError> {
        let parent_scopes: BTreeSet<&str> = self.scopes.iter().map(|s| s.as_str()).collect();
        for s in &attenuated_scopes {
            if !parent_scopes.contains(s.as_str()) {
                return Err(CapError::ScopeEscalation { scope: s.clone() });
            }
        }
        if expires_at_unix > self.expires_at_unix {
            return Err(CapError::ExpiryEscalation {
                child_exp: expires_at_unix,
                parent_exp: self.expires_at_unix,
            });
        }
        let mut nonce = [0u8; 16];
        OsRng.fill_bytes(&mut nonce);
        let mut tok = Self {
            version: CAP_VERSION.to_string(),
            issuer_pk_hex: hex::encode(delegator_key.verifying_key().as_bytes()),
            subject_pk_hex: hex::encode(new_subject_pk.as_bytes()),
            node_id: self.node_id.clone(),
            scopes: attenuated_scopes,
            issued_at_unix,
            expires_at_unix,
            nonce_hex: hex::encode(nonce),
            parent: Some(Box::new(self.clone())),
            signature_hex: String::new(),
        };
        let digest = tok.canonical_digest();
        let sig: Signature = delegator_key.sign(&digest);
        tok.signature_hex = hex::encode(sig.to_bytes());
        Ok(tok)
    }

    /// Cryptographically verify the entire chain, timestamps, root trust, node binding, and required scopes.
    pub fn verify(
        &self,
        trusted_roots_hex: &[String],
        target_node_id: &str,
        required_scopes: &[&str],
        now: u64,
    ) -> Result<(), CapError> {
        self.verify_chain_inner(trusted_roots_hex, now, 0)?;
        if self.node_id != "*" && self.node_id != target_node_id {
            return Err(CapError::NodeMismatch {
                token_node: self.node_id.clone(),
                target_node: target_node_id.to_string(),
            });
        }
        for req in required_scopes {
            if !self.scopes.iter().any(|g| scope_satisfies(g, req)) {
                return Err(CapError::ScopeDenied {
                    required: (*req).to_string(),
                });
            }
        }
        Ok(())
    }

    fn verify_chain_inner(
        &self,
        trusted_roots_hex: &[String],
        now: u64,
        depth: usize,
    ) -> Result<(), CapError> {
        const MAX_CAP_CHAIN_DEPTH: usize = 16;
        if depth > MAX_CAP_CHAIN_DEPTH {
            return Err(CapError::BrokenChain {
                child_issuer: format!("depth>{MAX_CAP_CHAIN_DEPTH}"),
                parent_subject: "max_chain_depth_exceeded".to_string(),
            });
        }
        if self.version != CAP_VERSION {
            return Err(CapError::UnsupportedVersion(self.version.clone()));
        }
        if self.node_id.contains('\n') || self.node_id.contains('\r') {
            return Err(CapError::NodeMismatch {
                token_node: "invalid_control_char".to_string(),
                target_node: "clean_node_id".to_string(),
            });
        }
        if self
            .scopes
            .iter()
            .any(|s| s.is_empty() || s.contains(',') || s.contains('\n') || s.contains('\r'))
        {
            return Err(CapError::ScopeDenied {
                required: "invalid_scope_delimiter".to_string(),
            });
        }
        if now < self.issued_at_unix {
            return Err(CapError::NotYetValid {
                issued_at: self.issued_at_unix,
                now,
            });
        }
        if now > self.expires_at_unix {
            return Err(CapError::Expired {
                expires_at: self.expires_at_unix,
                now,
            });
        }

        // Verify parent chain BEFORE calling canonical_digest() so unbounded recursion cannot stack-overflow!
        if let Some(parent) = &self.parent {
            parent.verify_chain_inner(trusted_roots_hex, now, depth + 1)?;
            if self.issuer_pk_hex != parent.subject_pk_hex {
                return Err(CapError::BrokenChain {
                    child_issuer: self.issuer_pk_hex.clone(),
                    parent_subject: parent.subject_pk_hex.clone(),
                });
            }
            // Enforce strict node_id attenuation: a child cannot widen a parent's node binding to "*" or another node!
            if parent.node_id != "*" && self.node_id != parent.node_id {
                return Err(CapError::NodeMismatch {
                    token_node: self.node_id.clone(),
                    target_node: parent.node_id.clone(),
                });
            }
            if self.expires_at_unix > parent.expires_at_unix {
                return Err(CapError::ExpiryEscalation {
                    child_exp: self.expires_at_unix,
                    parent_exp: parent.expires_at_unix,
                });
            }
            let parent_scopes: BTreeSet<&str> = parent.scopes.iter().map(|s| s.as_str()).collect();
            for s in &self.scopes {
                if !parent_scopes.contains(s.as_str()) {
                    return Err(CapError::ScopeEscalation { scope: s.clone() });
                }
            }
        } else if !trusted_roots_hex.iter().any(|r| r == &self.issuer_pk_hex) {
            return Err(CapError::UntrustedRoot(self.issuer_pk_hex.clone()));
        }

        let issuer_vk = decode_verifying_key(&self.issuer_pk_hex, "issuer_pk_hex")?;
        let _subject_vk = decode_verifying_key(&self.subject_pk_hex, "subject_pk_hex")?;
        let sig = decode_signature(&self.signature_hex)?;
        let digest = self.canonical_digest();
        issuer_vk
            .verify(&digest, &sig)
            .map_err(|e| CapError::InvalidSignature(e.to_string()))?;

        Ok(())
    }
}

fn decode_verifying_key(hex_str: &str, field: &'static str) -> Result<VerifyingKey, CapError> {
    let bytes = hex::decode(hex_str).map_err(|e| CapError::InvalidHex {
        field,
        msg: e.to_string(),
    })?;
    let arr: [u8; 32] = bytes.try_into().map_err(|_| CapError::InvalidKey {
        field,
        msg: "expected 32-byte Ed25519 verifying key".to_string(),
    })?;
    VerifyingKey::from_bytes(&arr).map_err(|e| CapError::InvalidKey {
        field,
        msg: e.to_string(),
    })
}

fn decode_signature(hex_str: &str) -> Result<Signature, CapError> {
    let bytes = hex::decode(hex_str).map_err(|e| CapError::InvalidHex {
        field: "signature_hex",
        msg: e.to_string(),
    })?;
    let arr: [u8; 64] = bytes
        .try_into()
        .map_err(|_| CapError::InvalidSignature("expected 64-byte Ed25519 signature".to_string()))?;
    Ok(Signature::from_bytes(&arr))
}

/// [neon] Device-local capability policy pinning the Defab Org Owner root key with full rights
/// while strictly confining non-owner strangers/community callers to `bwrap+scope` least-privilege caps.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DefabOwnerPolicy {
    pub org_name: String,
    pub owner_root_pk_hex: String,
    pub device_sovereign_pk_hex: String,
    pub node_id: String,
    pub stranger_isolation: String,
}

impl DefabOwnerPolicy {
    pub fn new(
        owner_root_pk_hex: impl Into<String>,
        device_sovereign_pk_hex: impl Into<String>,
        node_id: impl Into<String>,
    ) -> Self {
        Self {
            org_name: "defab".to_string(),
            owner_root_pk_hex: owner_root_pk_hex.into(),
            device_sovereign_pk_hex: device_sovereign_pk_hex.into(),
            node_id: node_id.into(),
            stranger_isolation: "bwrap+scope".to_string(),
        }
    }

    pub fn trusted_owner_roots(&self) -> Vec<String> {
        if self.owner_root_pk_hex == self.device_sovereign_pk_hex {
            vec![self.owner_root_pk_hex.clone()]
        } else {
            vec![
                self.owner_root_pk_hex.clone(),
                self.device_sovereign_pk_hex.clone(),
            ]
        }
    }

    /// Authorize a privileged owner action (`cell.build`, `ui.window.open`, `gpu.exec`, `ota.apply`, etc.).
    /// Strictly rejects any token not rooted at the Defab Org Owner / sovereign root key.
    pub fn verify_owner_action(
        &self,
        token: &CapabilityToken,
        required_scopes: &[&str],
        now: u64,
    ) -> Result<(), CapError> {
        token.verify(&self.trusted_owner_roots(), &self.node_id, required_scopes, now)
    }

    /// Authorize a non-owner community caller strictly within `bwrap+scope` least-privilege bounds.
    pub fn verify_stranger_sandboxed_action(
        &self,
        token: &CapabilityToken,
        required_scope: &str,
        now: u64,
    ) -> Result<(), CapError> {
        let allowed = stranger_bwrap_caps();
        if !allowed.iter().any(|s| s == required_scope) {
            return Err(CapError::ScopeDenied {
                required: format!("{required_scope} (denied for bwrap+scope stranger caller)"),
            });
        }
        token.verify(
            &self.trusted_owner_roots(),
            &self.node_id,
            &[SCOPE_COMMUNITY_BWRAP_SANDBOX, required_scope],
            now,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mint_and_verify_root_and_delegated_cap() {
        let root = SovereignIdentity::generate();
        let delegate_id = SovereignIdentity::generate();
        let now = now_unix();
        let root_tok = root.mint_install_capability(3600);
        let trusted = vec![root.public_key_hex.clone()];

        root_tok
            .verify(&trusted, &root.node_id, &[SCOPE_INSTALL_DISK, SCOPE_INSTALL_BOOT], now)
            .expect("root token should verify");

        let child = root_tok
            .delegate(
                &root.signing_key,
                &delegate_id.verifying_key,
                vec![SCOPE_OS_SKIN_SET.to_string()],
                now,
                now + 600,
            )
            .expect("delegation should succeed");

        child
            .verify(&trusted, &root.node_id, &[SCOPE_OS_SKIN_SET], now)
            .expect("delegated token should verify");

        // Escalation to disk install must fail
        assert!(child
            .verify(&trusted, &root.node_id, &[SCOPE_INSTALL_DISK], now)
            .is_err());

        // Tampered signature must fail
        let mut tampered = child.clone();
        tampered.scopes.push(SCOPE_INSTALL_DISK.to_string());
        assert!(tampered
            .verify(&trusted, &root.node_id, &[SCOPE_OS_SKIN_SET], now)
            .is_err());

        // Delegated child attempting to widen node_id to "*" MUST fail!
        let mut widened = CapabilityToken {
            node_id: "*".to_string(),
            signature_hex: String::new(),
            ..child.clone()
        };
        let d = widened.canonical_digest();
        widened.signature_hex = hex::encode(root.signing_key.sign(&d).to_bytes());
        assert!(matches!(
            widened.verify(&trusted, "other-laptop", &[SCOPE_OS_SKIN_SET], now),
            Err(CapError::NodeMismatch { .. })
        ));

        // Delimiter-injected scope containing comma MUST fail!
        let bad_delim = CapabilityToken::mint_root(
            &root.signing_key,
            &delegate_id.verifying_key,
            root.node_id.clone(),
            vec!["a,b".to_string()],
            now,
            600,
        );
        assert!(matches!(
            bad_delim.verify(&trusted, &root.node_id, &["a,b"], now),
            Err(CapError::ScopeDenied { .. })
        ));

        // Chain exceeding MAX_CAP_CHAIN_DEPTH (16) MUST fail cleanly without stack overflow!
        let mut cur = root_tok.clone();
        for _ in 0..18 {
            cur = cur
                .delegate(
                    &root.signing_key,
                    &root.verifying_key,
                    vec![SCOPE_OS_SKIN_SET.to_string()],
                    now,
                    now + 600,
                )
                .unwrap();
        }
        assert!(matches!(
            cur.verify(&trusted, &root.node_id, &[SCOPE_OS_SKIN_SET], now),
            Err(CapError::BrokenChain { .. })
        ));
    }
}
