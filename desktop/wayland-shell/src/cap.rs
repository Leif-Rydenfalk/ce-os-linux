//! [neon] author: neon
//! Real Ed25519 `ce-cap` cryptographic capability engine for `ce-os-shell`.
//!
//! Every privileged OS action (power control, owner compute ceiling changes,
//! skin reconfiguration, app/cell installation, system updates) MUST present a
//! cryptographically verified Ed25519 capability chain rooted at this device's
//! sovereign controller key or an explicitly trusted root key.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

pub const CAP_VERSION: &str = "ce-cap/v1";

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
    #[error("capability node escalation: child node '{child}' not allowed by parent '{parent}'")]
    NodeEscalation { child: String, parent: String },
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
    #[error("delegation chain exceeds maximum depth ({0})")]
    ChainTooDeep(usize),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Cryptographically signed, attenuating `ce-cap` capability token.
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

impl CapabilityToken {
    /// Deterministic SHA-256 digest of the canonical payload covered by the Ed25519 signature.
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

    /// Mint a root capability signed by `issuer_key`.
    pub fn mint_root(
        issuer_key: &SigningKey,
        subject_pk: &VerifyingKey,
        node_id: impl Into<String>,
        scopes: Vec<String>,
        issued_at_unix: u64,
        ttl_secs: u64,
    ) -> Self {
        let mut nonce = [0u8; 16];
        use rand::RngCore;
        OsRng.fill_bytes(&mut nonce);

        let mut token = Self {
            version: CAP_VERSION.to_string(),
            issuer_pk_hex: hex::encode(issuer_key.verifying_key().to_bytes()),
            subject_pk_hex: hex::encode(subject_pk.to_bytes()),
            node_id: node_id.into(),
            scopes,
            issued_at_unix,
            expires_at_unix: issued_at_unix.saturating_add(ttl_secs),
            nonce_hex: hex::encode(nonce),
            parent: None,
            signature_hex: String::new(),
        };
        let digest = token.canonical_digest();
        let sig = issuer_key.sign(&digest);
        token.signature_hex = hex::encode(sig.to_bytes());
        token
    }

    /// Attenuate (delegate downward) this capability to a new subject with equal or narrower authority.
    pub fn delegate(
        &self,
        delegator_key: &SigningKey,
        new_subject_pk: &VerifyingKey,
        node_id: impl Into<String>,
        scopes: Vec<String>,
        issued_at_unix: u64,
        expires_at_unix: u64,
    ) -> Result<Self, CapError> {
        let delegator_hex = hex::encode(delegator_key.verifying_key().to_bytes());
        if delegator_hex != self.subject_pk_hex {
            return Err(CapError::BrokenChain {
                child_issuer: delegator_hex,
                parent_subject: self.subject_pk_hex.clone(),
            });
        }
        if expires_at_unix > self.expires_at_unix {
            return Err(CapError::ExpiryEscalation {
                child_exp: expires_at_unix,
                parent_exp: self.expires_at_unix,
            });
        }
        let child_node = node_id.into();
        if self.node_id != "*" && child_node != self.node_id {
            return Err(CapError::NodeEscalation {
                child: child_node,
                parent: self.node_id.clone(),
            });
        }
        for scope in &scopes {
            if !scopes_allow(&self.scopes, scope) {
                return Err(CapError::ScopeEscalation {
                    scope: scope.clone(),
                });
            }
        }

        let mut nonce = [0u8; 16];
        use rand::RngCore;
        OsRng.fill_bytes(&mut nonce);

        let mut child = Self {
            version: CAP_VERSION.to_string(),
            issuer_pk_hex: delegator_hex,
            subject_pk_hex: hex::encode(new_subject_pk.to_bytes()),
            node_id: child_node,
            scopes,
            issued_at_unix,
            expires_at_unix,
            nonce_hex: hex::encode(nonce),
            parent: Some(Box::new(self.clone())),
            signature_hex: String::new(),
        };
        let digest = child.canonical_digest();
        let sig = delegator_key.sign(&digest);
        child.signature_hex = hex::encode(sig.to_bytes());
        Ok(child)
    }

    pub fn verify_self_signature(&self) -> Result<(), CapError> {
        if self.version != CAP_VERSION {
            return Err(CapError::UnsupportedVersion(self.version.clone()));
        }
        let pk_bytes = hex::decode(&self.issuer_pk_hex).map_err(|e| CapError::InvalidHex {
            field: "issuer_pk_hex",
            msg: e.to_string(),
        })?;
        let pk_arr: [u8; 32] = pk_bytes.try_into().map_err(|_| CapError::InvalidKey {
            field: "issuer_pk_hex",
            msg: "expected 32 bytes".to_string(),
        })?;
        let vk = VerifyingKey::from_bytes(&pk_arr).map_err(|e| CapError::InvalidKey {
            field: "issuer_pk_hex",
            msg: e.to_string(),
        })?;

        // Validate subject_pk_hex is also a valid 32-byte Ed25519 key.
        let sub_bytes = hex::decode(&self.subject_pk_hex).map_err(|e| CapError::InvalidHex {
            field: "subject_pk_hex",
            msg: e.to_string(),
        })?;
        let sub_arr: [u8; 32] = sub_bytes.try_into().map_err(|_| CapError::InvalidKey {
            field: "subject_pk_hex",
            msg: "expected 32 bytes".to_string(),
        })?;
        let _ = VerifyingKey::from_bytes(&sub_arr).map_err(|e| CapError::InvalidKey {
            field: "subject_pk_hex",
            msg: e.to_string(),
        })?;

        let sig_bytes = hex::decode(&self.signature_hex).map_err(|e| CapError::InvalidHex {
            field: "signature_hex",
            msg: e.to_string(),
        })?;
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| CapError::InvalidSignature("expected 64 bytes".to_string()))?;
        let sig = Signature::from_bytes(&sig_arr);
        let digest = self.canonical_digest();
        vk.verify(&digest, &sig)
            .map_err(|e| CapError::InvalidSignature(e.to_string()))
    }

    pub fn fingerprint(&self) -> String {
        let digest = self.canonical_digest();
        hex::encode(&digest[..8])
    }
}

/// Result of a verified capability check.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifiedGrant {
    pub root_issuer_pk_hex: String,
    pub subject_pk_hex: String,
    pub node_id: String,
    pub granted_scope: String,
    pub chain_depth: usize,
    pub expires_at_unix: u64,
    pub fingerprint: String,
}

/// Cryptographic enforcement gate for `ce-os-shell` privileged operations.
#[derive(Debug, Clone)]
pub struct CapabilityGate {
    trusted_roots: BTreeSet<String>,
    max_chain_depth: usize,
}

impl CapabilityGate {
    pub fn new(trusted_roots: impl IntoIterator<Item = VerifyingKey>) -> Self {
        let roots = trusted_roots
            .into_iter()
            .map(|k| hex::encode(k.to_bytes()))
            .collect();
        Self {
            trusted_roots: roots,
            max_chain_depth: 8,
        }
    }

    pub fn from_root_hexes(roots: impl IntoIterator<Item = String>) -> Self {
        Self {
            trusted_roots: roots.into_iter().collect(),
            max_chain_depth: 8,
        }
    }

    pub fn add_trusted_root(&mut self, vk: &VerifyingKey) {
        self.trusted_roots.insert(hex::encode(vk.to_bytes()));
    }

    /// Verify a capability chain end-to-end for `required_scope` on `target_node` at `now_unix`.
    pub fn verify_action(
        &self,
        token: &CapabilityToken,
        required_scope: &str,
        target_node: &str,
        now_unix: u64,
    ) -> Result<VerifiedGrant, CapError> {
        let (root_issuer, depth) = self.verify_chain_recursive(token, now_unix, 1)?;

        if !self.trusted_roots.contains(&root_issuer) {
            return Err(CapError::UntrustedRoot(root_issuer));
        }

        if token.node_id != "*" && token.node_id != target_node {
            return Err(CapError::NodeMismatch {
                token_node: token.node_id.clone(),
                target_node: target_node.to_string(),
            });
        }

        if !scopes_allow(&token.scopes, required_scope) {
            return Err(CapError::ScopeDenied {
                required: required_scope.to_string(),
            });
        }

        Ok(VerifiedGrant {
            root_issuer_pk_hex: root_issuer,
            subject_pk_hex: token.subject_pk_hex.clone(),
            node_id: token.node_id.clone(),
            granted_scope: required_scope.to_string(),
            chain_depth: depth,
            expires_at_unix: token.expires_at_unix,
            fingerprint: token.fingerprint(),
        })
    }

    fn verify_chain_recursive(
        &self,
        token: &CapabilityToken,
        now_unix: u64,
        depth: usize,
    ) -> Result<(String, usize), CapError> {
        if depth > self.max_chain_depth {
            return Err(CapError::ChainTooDeep(self.max_chain_depth));
        }

        token.verify_self_signature()?;

        if now_unix < token.issued_at_unix {
            return Err(CapError::NotYetValid {
                issued_at: token.issued_at_unix,
                now: now_unix,
            });
        }
        if now_unix > token.expires_at_unix {
            return Err(CapError::Expired {
                expires_at: token.expires_at_unix,
                now: now_unix,
            });
        }

        if let Some(parent) = &token.parent {
            let (root_issuer, total_depth) =
                self.verify_chain_recursive(parent, now_unix, depth + 1)?;

            if token.issuer_pk_hex != parent.subject_pk_hex {
                return Err(CapError::BrokenChain {
                    child_issuer: token.issuer_pk_hex.clone(),
                    parent_subject: parent.subject_pk_hex.clone(),
                });
            }
            if token.expires_at_unix > parent.expires_at_unix {
                return Err(CapError::ExpiryEscalation {
                    child_exp: token.expires_at_unix,
                    parent_exp: parent.expires_at_unix,
                });
            }
            if parent.node_id != "*" && token.node_id != parent.node_id {
                return Err(CapError::NodeEscalation {
                    child: token.node_id.clone(),
                    parent: parent.node_id.clone(),
                });
            }
            for scope in &token.scopes {
                if !scopes_allow(&parent.scopes, scope) {
                    return Err(CapError::ScopeEscalation {
                        scope: scope.clone(),
                    });
                }
            }
            Ok((root_issuer, total_depth))
        } else {
            Ok((token.issuer_pk_hex.clone(), depth))
        }
    }
}

/// Checks if any pattern in `granted` covers `requested`.
/// Supports exact matches, `"*"`, and suffix wildcards (`"os.*"`, `"ce.launch:*"`).
pub fn scopes_allow(granted: &[String], requested: &str) -> bool {
    granted.iter().any(|pattern| scope_matches(pattern, requested))
}

pub fn scope_matches(pattern: &str, requested: &str) -> bool {
    if pattern == "*" || pattern == requested {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return requested.starts_with(prefix);
    }
    false
}

/// Local device sovereign Ed25519 identity.
pub struct SovereignIdentity {
    signing_key: SigningKey,
    path: PathBuf,
}

impl SovereignIdentity {
    /// Load or create the device's sovereign Ed25519 keypair at `path`.
    pub fn load_or_create(path: impl AsRef<Path>) -> Result<Self, CapError> {
        let path = path.as_ref().to_path_buf();
        if path.exists() {
            let content = fs::read_to_string(&path)?;
            let raw = hex::decode(content.trim()).map_err(|e| CapError::InvalidHex {
                field: "sovereign_key",
                msg: e.to_string(),
            })?;
            let arr: [u8; 32] = raw.try_into().map_err(|_| CapError::InvalidKey {
                field: "sovereign_key",
                msg: "expected 32-byte seed".to_string(),
            })?;
            Ok(Self {
                signing_key: SigningKey::from_bytes(&arr),
                path,
            })
        } else {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let signing_key = SigningKey::generate(&mut OsRng);
            let encoded = hex::encode(signing_key.to_bytes());
            fs::write(&path, format!("{encoded}\n"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            }
            Ok(Self { signing_key, path })
        }
    }

    pub fn ephemeral() -> Self {
        Self {
            signing_key: SigningKey::generate(&mut OsRng),
            path: PathBuf::new(),
        }
    }

    pub fn signing_key(&self) -> &SigningKey {
        &self.signing_key
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing_key.verifying_key()
    }

    pub fn public_key_hex(&self) -> String {
        hex::encode(self.verifying_key().to_bytes())
    }

    /// Canonical `ce-scale` / `ce-net` sovereign node identifier (`nodekey:<hex>`).
    pub fn node_id(&self) -> String {
        format!("nodekey:{}", self.public_key_hex())
    }

    pub fn short_node_id(&self) -> String {
        let pk = self.public_key_hex();
        format!("nodekey:{}..{}", &pk[..8], &pk[pk.len() - 4..])
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Build a `CapabilityGate` trusting this sovereign device as root.
    pub fn gate(&self) -> CapabilityGate {
        CapabilityGate::new([self.verifying_key()])
    }

    /// Mint a self-issued operator session capability valid for `ttl_secs`.
    pub fn mint_local_session_cap(&self, scopes: Vec<String>, ttl_secs: u64) -> CapabilityToken {
        let now = unix_now();
        CapabilityToken::mint_root(
            &self.signing_key,
            &self.verifying_key(),
            self.node_id(),
            scopes,
            now,
            ttl_secs,
        )
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_capability_verifies_and_rejects_tampering() {
        let root = SovereignIdentity::ephemeral();
        let user = SovereignIdentity::ephemeral();
        let gate = root.gate();
        let now = 1_800_000_000;

        let mut token = CapabilityToken::mint_root(
            root.signing_key(),
            &user.verifying_key(),
            root.node_id(),
            vec!["os.ceiling".into(), "os.skin".into()],
            now,
            3600,
        );

        let grant = gate
            .verify_action(&token, "os.ceiling", &root.node_id(), now + 10)
            .expect("valid root cap must verify");
        assert_eq!(grant.chain_depth, 1);
        assert_eq!(grant.granted_scope, "os.ceiling");

        // Wrong scope must fail
        assert!(matches!(
            gate.verify_action(&token, "os.power", &root.node_id(), now + 10),
            Err(CapError::ScopeDenied { .. })
        ));

        // Expired token must fail
        assert!(matches!(
            gate.verify_action(&token, "os.ceiling", &root.node_id(), now + 3601),
            Err(CapError::Expired { .. })
        ));

        // Tampering with scopes after signing MUST fail cryptographic signature check
        token.scopes.push("os.power".into());
        assert!(matches!(
            gate.verify_action(&token, "os.power", &root.node_id(), now + 10),
            Err(CapError::InvalidSignature(_))
        ));
    }

    #[test]
    fn attenuating_delegation_chain_enforces_monotonic_narrowing() {
        let root = SovereignIdentity::ephemeral();
        let operator = SovereignIdentity::ephemeral();
        let app = SovereignIdentity::ephemeral();
        let gate = root.gate();
        let now = 1_800_000_000;

        let parent = CapabilityToken::mint_root(
            root.signing_key(),
            &operator.verifying_key(),
            "*",
            vec!["os.*".into(), "ce.launch:*".into()],
            now,
            7200,
        );

        // Valid attenuated delegation to specific node & narrower scope
        let child = parent
            .delegate(
                operator.signing_key(),
                &app.verifying_key(),
                root.node_id(),
                vec!["os.ceiling".into(), "ce.launch:mesh".into()],
                now,
                now + 1800,
            )
            .expect("valid attenuation");

        let grant = gate
            .verify_action(&child, "os.ceiling", &root.node_id(), now + 100)
            .expect("delegated cap verifies");
        assert_eq!(grant.chain_depth, 2);

        // Cannot escalate scope beyond parent
        assert!(matches!(
            parent.delegate(
                operator.signing_key(),
                &app.verifying_key(),
                root.node_id(),
                vec!["kernel.root".into()],
                now,
                now + 1800,
            ),
            Err(CapError::ScopeEscalation { .. })
        ));

        // Cannot extend expiry beyond parent
        assert!(matches!(
            parent.delegate(
                operator.signing_key(),
                &app.verifying_key(),
                root.node_id(),
                vec!["os.ceiling".into()],
                now,
                now + 99999,
            ),
            Err(CapError::ExpiryEscalation { .. })
        ));
    }

    #[test]
    fn untrusted_root_is_rejected() {
        let device = SovereignIdentity::ephemeral();
        let attacker = SovereignIdentity::ephemeral();
        let gate = device.gate();
        let now = 1_800_000_000;

        let forged = CapabilityToken::mint_root(
            attacker.signing_key(),
            &attacker.verifying_key(),
            device.node_id(),
            vec!["*".into()],
            now,
            3600,
        );
        assert!(matches!(
            gate.verify_action(&forged, "os.power", &device.node_id(), now + 5),
            Err(CapError::UntrustedRoot(_))
        ));
    }
}
