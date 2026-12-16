// [neon] Cryptographic ce-cap Ed25519 Capability Engine (Zero Ambient Trust)
// author: neon
//
// Every GPU lease acquisition and kernel dispatch MUST carry a valid Ed25519-signed
// ce-cap token scoped to action, vendor/device, max VRAM, workload digest, and expiry.
// Verification is strictly fail-closed on untrusted issuer, bad signature, expiry,
// revocation, scope mismatch, VRAM over-request, or workload digest mismatch.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

pub const CAP_DOMAIN_SEPARATOR: &[u8] = b"ce-cap-v1:gpu-fabric\n";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapAction {
    #[serde(rename = "gpu.fabric:list")]
    List,
    #[serde(rename = "gpu.fabric:lease")]
    Lease,
    #[serde(rename = "gpu.fabric:dispatch")]
    Dispatch,
    #[serde(rename = "gpu.fabric:admin")]
    Admin,
}

impl CapAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            CapAction::List => "gpu.fabric:list",
            CapAction::Lease => "gpu.fabric:lease",
            CapAction::Dispatch => "gpu.fabric:dispatch",
            CapAction::Admin => "gpu.fabric:admin",
        }
    }

    pub fn from_short_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "list" | "gpu.fabric:list" => Some(CapAction::List),
            "lease" | "gpu.fabric:lease" => Some(CapAction::Lease),
            "dispatch" | "gpu.fabric:dispatch" => Some(CapAction::Dispatch),
            "admin" | "gpu.fabric:admin" => Some(CapAction::Admin),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapabilityClaims {
    pub token_id: String,
    pub issuer_pubkey_hex: String,
    pub subject: String,
    pub actions: Vec<CapAction>,
    /// Empty or containing "*" allows any vendor; otherwise restricts to lowercase vendor names ("nvidia", "amd", "apple", "cpu").
    pub allowed_vendors: Vec<String>,
    /// Empty or containing "*" allows any device id; otherwise restricts to exact local_id or vgpu id.
    pub allowed_devices: Vec<String>,
    pub max_vram_mb: u64,
    /// Optional SHA-256 hex digest pinning the exact workload command/code permitted on DispatchKernel.
    pub code_sha256: Option<String>,
    pub issued_at_unix: u64,
    pub expires_at_unix: u64,
    pub nonce_hex: String,
    pub author: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SignedCapability {
    pub claims: CapabilityClaims,
    pub signature_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeypairHex {
    pub signing_key_hex: String,
    pub verifying_key_hex: String,
    pub author: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapError {
    UntrustedIssuer(String),
    InvalidPublicKey(String),
    InvalidSignatureEncoding(String),
    SignatureMismatch,
    TokenRevoked(String),
    TokenExpired { now: u64, expires_at: u64 },
    TokenNotYetValid { now: u64, issued_at: u64 },
    ActionDenied(String),
    VendorDenied { requested: String },
    DeviceDenied { requested: String },
    VramLimitExceeded { requested_mb: u64, max_mb: u64 },
    WorkloadDigestMismatch { expected: String, actual: String },
    WorkloadDigestRequired,
    SerializationError(String),
}

impl fmt::Display for CapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CapError::UntrustedIssuer(k) => write!(f, "ce-cap denied: untrusted issuer {k}"),
            CapError::InvalidPublicKey(e) => write!(f, "ce-cap denied: invalid issuer pubkey: {e}"),
            CapError::InvalidSignatureEncoding(e) => {
                write!(f, "ce-cap denied: invalid signature encoding: {e}")
            }
            CapError::SignatureMismatch => write!(f, "ce-cap denied: Ed25519 signature invalid"),
            CapError::TokenRevoked(id) => write!(f, "ce-cap denied: token {id} is revoked"),
            CapError::TokenExpired { now, expires_at } => {
                write!(f, "ce-cap denied: token expired at {expires_at} (now={now})")
            }
            CapError::TokenNotYetValid { now, issued_at } => {
                write!(
                    f,
                    "ce-cap denied: token issued in future at {issued_at} (now={now})"
                )
            }
            CapError::ActionDenied(a) => write!(f, "ce-cap denied: missing action scope {a}"),
            CapError::VendorDenied { requested } => {
                write!(f, "ce-cap denied: vendor '{requested}' not in token scope")
            }
            CapError::DeviceDenied { requested } => {
                write!(f, "ce-cap denied: device '{requested}' not in token scope")
            }
            CapError::VramLimitExceeded {
                requested_mb,
                max_mb,
            } => write!(
                f,
                "ce-cap denied: requested {requested_mb} MiB exceeds cap max {max_mb} MiB"
            ),
            CapError::WorkloadDigestMismatch { expected, actual } => write!(
                f,
                "ce-cap denied: workload code_sha256 mismatch (expected {expected}, got {actual})"
            ),
            CapError::WorkloadDigestRequired => {
                write!(f, "ce-cap denied: workload digest required for dispatch")
            }
            CapError::SerializationError(e) => write!(f, "ce-cap serialization error: {e}"),
        }
    }
}

impl std::error::Error for CapError {}

#[derive(Debug, Clone)]
pub struct VerificationContext<'a> {
    pub required_action: CapAction,
    pub target_vendor: Option<&'a str>,
    pub target_device: Option<&'a str>,
    pub requested_vram_mb: u64,
    pub workload_sha256: Option<&'a str>,
    pub now_unix: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct CapabilityVerifier {
    trusted_issuers: HashSet<String>,
    revoked_tokens: HashSet<String>,
    pub clock_skew_secs: u64,
}

impl CapabilityVerifier {
    pub fn new(trusted_issuers: impl IntoIterator<Item = String>) -> Self {
        let mut set = HashSet::new();
        for key in trusted_issuers {
            let norm = key.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                set.insert(norm);
            }
        }
        Self {
            trusted_issuers: set,
            revoked_tokens: HashSet::new(),
            clock_skew_secs: 30,
        }
    }

    pub fn add_trusted_issuer(&mut self, pubkey_hex: impl Into<String>) {
        let norm = pubkey_hex.into().trim().to_ascii_lowercase();
        if !norm.is_empty() {
            self.trusted_issuers.insert(norm);
        }
    }

    pub fn revoke_token(&mut self, token_id: impl Into<String>) {
        let norm = token_id.into().trim().to_ascii_lowercase();
        if !norm.is_empty() {
            self.revoked_tokens.insert(norm);
        }
    }

    pub fn trusted_issuer_count(&self) -> usize {
        self.trusted_issuers.len()
    }

    pub fn revoked_count(&self) -> usize {
        self.revoked_tokens.len()
    }

    /// Strict fail-closed verification of an Ed25519 ce-cap token.
    pub fn verify(
        &self,
        token: &SignedCapability,
        ctx: &VerificationContext<'_>,
    ) -> Result<(), CapError> {
        let issuer_norm = token.claims.issuer_pubkey_hex.trim().to_ascii_lowercase();
        if !self.trusted_issuers.contains(&issuer_norm) {
            return Err(CapError::UntrustedIssuer(issuer_norm));
        }

        let token_id_norm = token.claims.token_id.trim().to_ascii_lowercase();
        if self.revoked_tokens.contains(&token_id_norm) {
            return Err(CapError::TokenRevoked(token.claims.token_id.clone()));
        }

        let pk_bytes = hex::decode(&issuer_norm)
            .map_err(|e| CapError::InvalidPublicKey(format!("hex decode: {e}")))?;
        let pk_arr: [u8; 32] = pk_bytes
            .try_into()
            .map_err(|_| CapError::InvalidPublicKey("expected 32-byte Ed25519 pubkey".into()))?;
        let verifying_key = VerifyingKey::from_bytes(&pk_arr)
            .map_err(|e| CapError::InvalidPublicKey(format!("ed25519 parse: {e}")))?;

        let sig_bytes = hex::decode(token.signature_hex.trim())
            .map_err(|e| CapError::InvalidSignatureEncoding(format!("hex decode: {e}")))?;
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| CapError::InvalidSignatureEncoding("expected 64-byte signature".into()))?;
        let signature = Signature::from_bytes(&sig_arr);

        let payload = canonical_signing_bytes(&token.claims)?;
        verifying_key
            .verify(&payload, &signature)
            .map_err(|_| CapError::SignatureMismatch)?;

        let now = ctx.now_unix.unwrap_or_else(unix_now_secs);
        if now >= token.claims.expires_at_unix {
            return Err(CapError::TokenExpired {
                now,
                expires_at: token.claims.expires_at_unix,
            });
        }
        let now_with_skew = now
            .checked_add(self.clock_skew_secs)
            .ok_or(CapError::TokenExpired {
                now,
                expires_at: token.claims.expires_at_unix,
            })?;
        if now_with_skew < token.claims.issued_at_unix {
            return Err(CapError::TokenNotYetValid {
                now,
                issued_at: token.claims.issued_at_unix,
            });
        }

        let has_action = token
            .claims
            .actions
            .iter()
            .any(|a| *a == ctx.required_action || *a == CapAction::Admin);
        if !has_action {
            return Err(CapError::ActionDenied(
                ctx.required_action.as_str().to_string(),
            ));
        }

        if let Some(vendor) = ctx.target_vendor {
            let v_norm = vendor.to_ascii_lowercase();
            // Fail-closed: empty allowed_vendors denies all vendors (explicit "*" required for wildcard).
            let allowed = token
                .claims
                .allowed_vendors
                .iter()
                .any(|av| av == "*" || av.eq_ignore_ascii_case(&v_norm));
            if !allowed {
                return Err(CapError::VendorDenied { requested: v_norm });
            }
        }

        if let Some(device) = ctx.target_device {
            // Fail-closed: empty allowed_devices denies all devices (explicit "*" required for wildcard).
            let allowed = token
                .claims
                .allowed_devices
                .iter()
                .any(|ad| ad == "*" || ad == device);
            if !allowed {
                return Err(CapError::DeviceDenied {
                    requested: device.to_string(),
                });
            }
        }

        if ctx.requested_vram_mb > token.claims.max_vram_mb {
            return Err(CapError::VramLimitExceeded {
                requested_mb: ctx.requested_vram_mb,
                max_mb: token.claims.max_vram_mb,
            });
        }

        if let Some(expected_sha) = &token.claims.code_sha256 {
            if ctx.required_action == CapAction::Dispatch || ctx.workload_sha256.is_some() {
                match ctx.workload_sha256 {
                    Some(actual) if actual.eq_ignore_ascii_case(expected_sha) => {}
                    Some(actual) => {
                        return Err(CapError::WorkloadDigestMismatch {
                            expected: expected_sha.clone(),
                            actual: actual.to_string(),
                        });
                    }
                    None => return Err(CapError::WorkloadDigestRequired),
                }
            }
        }

        Ok(())
    }
}

pub fn generate_keypair() -> (SigningKey, KeypairHex) {
    let mut rng = OsRng;
    let signing = SigningKey::generate(&mut rng);
    let verifying = signing.verifying_key();
    let hex_pair = KeypairHex {
        signing_key_hex: hex::encode(signing.to_bytes()),
        verifying_key_hex: hex::encode(verifying.to_bytes()),
        author: crate::AUTHOR.to_string(),
    };
    (signing, hex_pair)
}

pub fn signing_key_from_hex(hex_str: &str) -> Result<SigningKey, CapError> {
    let bytes = hex::decode(hex_str.trim())
        .map_err(|e| CapError::InvalidPublicKey(format!("signing key hex: {e}")))?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| CapError::InvalidPublicKey("expected 32-byte Ed25519 signing key".into()))?;
    Ok(SigningKey::from_bytes(&arr))
}

pub fn issue_capability(
    signing_key: &SigningKey,
    subject: impl Into<String>,
    actions: Vec<CapAction>,
    allowed_vendors: Vec<String>,
    allowed_devices: Vec<String>,
    max_vram_mb: u64,
    code_sha256: Option<String>,
    ttl_secs: u64,
) -> Result<SignedCapability, CapError> {
    let now = unix_now_secs();
    let mut nonce = [0u8; 16];
    use rand_core::RngCore;
    OsRng.fill_bytes(&mut nonce);
    let nonce_hex = hex::encode(nonce);

    let issuer_pubkey_hex = hex::encode(signing_key.verifying_key().to_bytes());
    let mut id_hasher = Sha256::new();
    id_hasher.update(issuer_pubkey_hex.as_bytes());
    id_hasher.update(nonce);
    id_hasher.update(now.to_be_bytes());
    let token_id = format!("cap_{}", &hex::encode(id_hasher.finalize())[..20]);

    let claims = CapabilityClaims {
        token_id,
        issuer_pubkey_hex,
        subject: subject.into(),
        actions,
        allowed_vendors,
        allowed_devices,
        max_vram_mb,
        code_sha256,
        issued_at_unix: now,
        expires_at_unix: now.saturating_add(ttl_secs),
        nonce_hex,
        author: crate::AUTHOR.to_string(),
    };

    sign_claims(signing_key, claims)
}

pub fn sign_claims(
    signing_key: &SigningKey,
    claims: CapabilityClaims,
) -> Result<SignedCapability, CapError> {
    let payload = canonical_signing_bytes(&claims)?;
    let sig = signing_key.sign(&payload);
    Ok(SignedCapability {
        claims,
        signature_hex: hex::encode(sig.to_bytes()),
    })
}

pub fn canonical_signing_bytes(claims: &CapabilityClaims) -> Result<Vec<u8>, CapError> {
    let json = serde_json::to_vec(claims)
        .map_err(|e| CapError::SerializationError(e.to_string()))?;
    let mut out = Vec::with_capacity(CAP_DOMAIN_SEPARATOR.len() + json.len());
    out.extend_from_slice(CAP_DOMAIN_SEPARATOR);
    out.extend_from_slice(&json);
    Ok(out)
}

/// Computes canonical SHA-256 hex digest of a workload command + arguments + optional payload.
pub fn compute_workload_sha256(command: &str, args: &[String], stdin_bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b"ce-gpu-workload-v1\n");
    h.update(command.as_bytes());
    h.update(b"\0");
    for a in args {
        h.update(a.as_bytes());
        h.update(b"\0");
    }
    h.update(b"--stdin--\0");
    h.update(stdin_bytes);
    hex::encode(h.finalize())
}

/// Derives a 64-bit eBPF map session key from a verified ce-cap token_id.
pub fn cap_session_bpf_key(token_id: &str) -> u64 {
    let digest = Sha256::digest(token_id.as_bytes());
    u64::from_be_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ed25519_cap_issue_and_verify() {
        let (sk, kp) = generate_keypair();
        let digest = compute_workload_sha256("echo", &["hello".into()], b"");
        let cap = issue_capability(
            &sk,
            "cell:inference-worker",
            vec![CapAction::Lease, CapAction::Dispatch],
            vec!["nvidia".into(), "amd".into()],
            vec!["*".into()],
            4096,
            Some(digest.clone()),
            300,
        )
        .expect("issue cap");

        let verifier = CapabilityVerifier::new([kp.verifying_key_hex]);
        let ctx = VerificationContext {
            required_action: CapAction::Dispatch,
            target_vendor: Some("nvidia"),
            target_device: Some("vgpu0"),
            requested_vram_mb: 2048,
            workload_sha256: Some(&digest),
            now_unix: None,
        };
        assert!(verifier.verify(&cap, &ctx).is_ok());
    }

    #[test]
    fn test_cap_rejects_tampered_signature_and_untrusted_issuer() {
        let (sk, kp) = generate_keypair();
        let (other_sk, _) = generate_keypair();
        let mut cap = issue_capability(
            &sk,
            "cell:test",
            vec![CapAction::Lease],
            vec!["nvidia".into()],
            vec!["*".into()],
            4096,
            None,
            300,
        )
        .unwrap();

        let verifier = CapabilityVerifier::new([kp.verifying_key_hex]);
        let ctx = VerificationContext {
            required_action: CapAction::Lease,
            target_vendor: Some("nvidia"),
            target_device: Some("vgpu0"),
            requested_vram_mb: 1024,
            workload_sha256: None,
            now_unix: None,
        };

        // Tamper VRAM claim after signing
        cap.claims.max_vram_mb = 999_999;
        assert_eq!(verifier.verify(&cap, &ctx), Err(CapError::SignatureMismatch));

        // Untrusted issuer
        let foreign_cap = issue_capability(
            &other_sk,
            "cell:attacker",
            vec![CapAction::Admin],
            vec!["*".into()],
            vec!["*".into()],
            65536,
            None,
            300,
        )
        .unwrap();
        assert!(matches!(
            verifier.verify(&foreign_cap, &ctx),
            Err(CapError::UntrustedIssuer(_))
        ));
    }

    #[test]
    fn test_cap_rejects_expired_revoked_vram_vendor_and_digest_mismatch() {
        let (sk, kp) = generate_keypair();
        let expected_sha = compute_workload_sha256("uname", &["-a".into()], b"");
        let cap = issue_capability(
            &sk,
            "cell:worker",
            vec![CapAction::Lease, CapAction::Dispatch],
            vec!["nvidia".into()],
            vec!["vgpu0".into()],
            2048,
            Some(expected_sha),
            60,
        )
        .unwrap();

        let mut verifier = CapabilityVerifier::new([kp.verifying_key_hex.clone()]);

        // Expired
        let expired_ctx = VerificationContext {
            required_action: CapAction::Lease,
            target_vendor: Some("nvidia"),
            target_device: Some("vgpu0"),
            requested_vram_mb: 1024,
            workload_sha256: None,
            now_unix: Some(cap.claims.expires_at_unix + 5),
        };
        assert!(matches!(
            verifier.verify(&cap, &expired_ctx),
            Err(CapError::TokenExpired { .. })
        ));

        // Wrong vendor
        let amd_ctx = VerificationContext {
            required_action: CapAction::Lease,
            target_vendor: Some("amd"),
            target_device: Some("vgpu0"),
            requested_vram_mb: 1024,
            workload_sha256: None,
            now_unix: None,
        };
        assert!(matches!(
            verifier.verify(&cap, &amd_ctx),
            Err(CapError::VendorDenied { .. })
        ));

        // Over VRAM
        let vram_ctx = VerificationContext {
            required_action: CapAction::Lease,
            target_vendor: Some("nvidia"),
            target_device: Some("vgpu0"),
            requested_vram_mb: 4096,
            workload_sha256: None,
            now_unix: None,
        };
        assert!(matches!(
            verifier.verify(&cap, &vram_ctx),
            Err(CapError::VramLimitExceeded { .. })
        ));

        // Wrong workload digest
        let bad_sha = compute_workload_sha256("rm", &["-rf".into()], b"");
        let digest_ctx = VerificationContext {
            required_action: CapAction::Dispatch,
            target_vendor: Some("nvidia"),
            target_device: Some("vgpu0"),
            requested_vram_mb: 512,
            workload_sha256: Some(&bad_sha),
            now_unix: None,
        };
        assert!(matches!(
            verifier.verify(&cap, &digest_ctx),
            Err(CapError::WorkloadDigestMismatch { .. })
        ));

        // Revoked (including case/whitespace normalization)
        verifier.revoke_token(format!("  {}  ", cap.claims.token_id.to_ascii_uppercase()));
        let ok_ctx = VerificationContext {
            required_action: CapAction::Lease,
            target_vendor: Some("nvidia"),
            target_device: Some("vgpu0"),
            requested_vram_mb: 512,
            workload_sha256: None,
            now_unix: None,
        };
        assert!(matches!(
            verifier.verify(&cap, &ok_ctx),
            Err(CapError::TokenRevoked(_))
        ));

        // Fail-closed: empty allowed_vendors / allowed_devices MUST deny
        let empty_allow_cap = issue_capability(
            &sk,
            "cell:empty",
            vec![CapAction::Lease],
            vec![],
            vec![],
            1024,
            None,
            60,
        )
        .unwrap();
        let fresh_verifier = CapabilityVerifier::new([kp.verifying_key_hex.clone()]);
        assert!(matches!(
            fresh_verifier.verify(&empty_allow_cap, &ok_ctx),
            Err(CapError::VendorDenied { .. })
        ));

        // Integer overflow guard: now = u64::MAX must fail closed without panic/wrap
        let overflow_ctx = VerificationContext {
            required_action: CapAction::Lease,
            target_vendor: Some("nvidia"),
            target_device: Some("vgpu0"),
            requested_vram_mb: 512,
            workload_sha256: None,
            now_unix: Some(u64::MAX),
        };
        let valid_cap = issue_capability(
            &sk,
            "cell:overflow",
            vec![CapAction::Lease],
            vec!["nvidia".into()],
            vec!["vgpu0".into()],
            1024,
            None,
            u64::MAX,
        )
        .unwrap();
        assert!(matches!(
            fresh_verifier.verify(&valid_cap, &overflow_ctx),
            Err(CapError::TokenExpired { .. })
        ));
    }
}
