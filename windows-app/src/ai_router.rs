//! OpenClaw 1-Click Onboarding + 3-Tier Zero-Fail AI Router for Windows 10/11:
//!   Tier 1: Local models (FREE $0) — Ollama (`127.0.0.1:11434`) / llama.cpp Qwen4 (`127.0.0.1:18435`)
//!   Tier 2: Mesh peer models (FREE $0) — discovered LAN / `ce://llm/auto` peers
//!   Tier 3: Cloud API (`https://ai.ce-net.com` / OpenRouter bridge with verified M-Pesa credit)
//!
//! Automatic fallback: Local -> Mesh -> Cloud API (zero dead ends; clear diagnostics when offline).

use crate::devices::MeshPeer;
use crate::identity::{now_unix, write_file_atomic, NodeIdentity};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelTier {
    Local,
    Mesh,
    Cloud,
}

impl ModelTier {
    pub fn label(self) -> &'static str {
        match self {
            ModelTier::Local => "Local · FREE ($0)",
            ModelTier::Mesh => "Mesh Peer · FREE ($0)",
            ModelTier::Cloud => "Cloud API · M-Pesa",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoutingPolicy {
    AutoZeroFail,
    LocalOnly,
    MeshFirst,
    CloudFrontier,
}

impl RoutingPolicy {
    pub const ALL: &'static [RoutingPolicy] = &[
        RoutingPolicy::AutoZeroFail,
        RoutingPolicy::LocalOnly,
        RoutingPolicy::MeshFirst,
        RoutingPolicy::CloudFrontier,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RoutingPolicy::AutoZeroFail => "Auto Zero-Fail (Local -> Mesh -> Cloud)",
            RoutingPolicy::LocalOnly => "Local Only (Ollama / Qwen4 · FREE)",
            RoutingPolicy::MeshFirst => "Mesh Peers First (ce://llm/auto · FREE)",
            RoutingPolicy::CloudFrontier => "Cloud API (M-Pesa / OpenRouter)",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelEndpoint {
    pub id: String,
    pub display_name: String,
    pub tier: ModelTier,
    pub endpoint_url: String,
    pub healthy: bool,
    pub cost_note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiCompletion {
    pub reply: String,
    pub used_model: String,
    pub used_tier: ModelTier,
    pub route_note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpenClawState {
    pub onboarded: bool,
    pub config_path: String,
    pub default_route: String,
    pub node_id: String,
    pub updated_unix: u64,
}

pub fn default_catalog() -> Vec<ModelEndpoint> {
    vec![
        ModelEndpoint {
            id: "qwen4-35b-a3b".into(),
            display_name: "Qwen4-35B-A3B (Local llama.cpp)".into(),
            tier: ModelTier::Local,
            endpoint_url: "http://127.0.0.1:18435/v1/chat/completions".into(),
            healthy: false,
            cost_note: "FREE · Local GPU/CPU".into(),
        },
        ModelEndpoint {
            id: "qwen3:1.7b".into(),
            display_name: "Qwen3 / SmolLM2 (Local Ollama)".into(),
            tier: ModelTier::Local,
            endpoint_url: "http://127.0.0.1:11434/v1/chat/completions".into(),
            healthy: false,
            cost_note: "FREE · Runs on 4GB RAM".into(),
        },
        ModelEndpoint {
            id: "ce-mesh-auto".into(),
            display_name: "ce://llm/auto (Mesh Peer Pool)".into(),
            tier: ModelTier::Mesh,
            endpoint_url: "ce://llm/auto".into(),
            healthy: false,
            cost_note: "FREE · Nearby ce-net laptops".into(),
        },
        ModelEndpoint {
            id: "ce-cloud-frontier".into(),
            display_name: "ce-net Cloud API (Frontier)".into(),
            tier: ModelTier::Cloud,
            endpoint_url: std::env::var("CE_NET_AI_URL")
                .unwrap_or_else(|_| "https://ai.ce-net.com/v1/chat/completions".into()),
            healthy: true,
            cost_note: "M-Pesa top-up (1 KES = 4k tok)".into(),
        },
    ]
}

/// Performs 1-click OpenClaw onboarding on Windows: writes `~/.openclaw/config.json` and
/// `~/.ce-net/openclaw-state.json` wired to the local -> mesh -> cloud router with Ed25519 identity.
pub fn onboard_openclaw(home: &Path, ce_home: &Path, ident: &NodeIdentity) -> Result<OpenClawState, String> {
    let oc_dir = home.join(".openclaw");
    let cfg_path = oc_dir.join("config.json");
    let cfg = json!({
        "schema": "openclaw/ce-net-windows@1",
        "node_id": ident.node_id,
        "identity_dir": ident.identity_dir.to_string_lossy(),
        "routing_order": ["local", "mesh", "cloud"],
        "providers": [
            { "name": "local-qwen4", "tier": "local", "base_url": "http://127.0.0.1:18435/v1", "cost": "free" },
            { "name": "local-ollama", "tier": "local", "base_url": "http://127.0.0.1:11434/v1", "cost": "free" },
            { "name": "ce-mesh", "tier": "mesh", "uri": "ce://llm/auto", "cost": "free" },
            { "name": "ce-cloud", "tier": "cloud", "base_url": "https://ai.ce-net.com/v1", "billing": "pay.mpesa" }
        ],
        "zero_token_ed25519": true,
        "updated_unix": now_unix()
    });
    let cfg_body = serde_json::to_string_pretty(&cfg).unwrap_or_default() + "\n";
    write_file_atomic(&cfg_path, cfg_body.as_bytes(), false)?;

    let state = OpenClawState {
        onboarded: true,
        config_path: cfg_path.to_string_lossy().to_string(),
        default_route: "Local -> Mesh -> Cloud API (Zero-Fail)".into(),
        node_id: ident.node_id.clone(),
        updated_unix: now_unix(),
    };
    let st_body = serde_json::to_string_pretty(&state).unwrap_or_default() + "\n";
    write_file_atomic(&ce_home.join("openclaw-state.json"), st_body.as_bytes(), false)?;
    Ok(state)
}

pub fn load_openclaw_state(ce_home: &Path) -> Option<OpenClawState> {
    let raw = fs::read_to_string(ce_home.join("openclaw-state.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Builds the ordered fallback chain of `(tier, model_id, url)` according to `RoutingPolicy`.
/// Guarantees strictly loopback HTTP for local models and strictly HTTPS for cloud endpoints.
pub fn build_fallback_chain(
    policy: RoutingPolicy,
    mesh_peers: &[MeshPeer],
) -> Vec<(ModelTier, String, String)> {
    let mut local = vec![
        (
            ModelTier::Local,
            "qwen4-35b-a3b".to_string(),
            "http://127.0.0.1:18435/v1/chat/completions".to_string(),
        ),
        (
            ModelTier::Local,
            "qwen3:1.7b".to_string(),
            "http://127.0.0.1:11434/v1/chat/completions".to_string(),
        ),
    ];
    if let Ok(custom_local) = std::env::var("CE_NET_LOCAL_AI") {
        if custom_local.starts_with("http://127.0.0.1:") || custom_local.starts_with("http://localhost:") {
            local.insert(0, (ModelTier::Local, "local-custom".to_string(), custom_local));
        }
    }

    let mut mesh = Vec::new();
    for peer in mesh_peers {
        if peer.online && peer.transport == "lan-udp" {
            if let Some((h, p)) = crate::devices::parse_valid_host_port(&peer.address) {
                mesh.push((
                    ModelTier::Mesh,
                    format!("mesh@{}", peer.name),
                    format!("http://{h}:{p}/v1/chat/completions"),
                ));
            }
        }
    }

    let cloud_url = std::env::var("CE_NET_AI_URL")
        .unwrap_or_else(|_| "https://ai.ce-net.com/v1/chat/completions".to_string());
    let mut cloud = Vec::new();
    if cloud_url.starts_with("https://") {
        cloud.push((ModelTier::Cloud, "ce-net-cloud".to_string(), cloud_url));
    }

    let mut chain = Vec::new();
    match policy {
        RoutingPolicy::AutoZeroFail => {
            chain.extend(local);
            chain.extend(mesh);
            chain.extend(cloud);
        }
        RoutingPolicy::LocalOnly => {
            chain.extend(local);
        }
        RoutingPolicy::MeshFirst => {
            chain.extend(mesh);
            chain.extend(local);
            chain.extend(cloud);
        }
        RoutingPolicy::CloudFrontier => {
            chain.extend(cloud);
            chain.extend(mesh);
            chain.extend(local);
        }
    }
    chain
}

/// Validates that a URL is a public HTTPS endpoint (never loopback, localhost, RFC1918, or link-local)
/// before attaching cloud credentials (`CE_NET_AI_AUTH`).
pub fn is_safe_public_https_url(url: &str) -> bool {
    let rest = match url.strip_prefix("https://") {
        Some(r) => r,
        None => return false,
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host_only = authority
        .split('@')
        .next_back()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    if host_only.is_empty() || host_only == "localhost" || host_only.ends_with(".local") {
        return false;
    }
    if let Ok(ip) = host_only.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                !v4.is_loopback() && !v4.is_private() && !v4.is_link_local() && !v4.is_unspecified()
            }
            std::net::IpAddr::V6(v6) => !v6.is_loopback() && !v6.is_unspecified(),
        };
    }
    true
}

/// Runs a prompt through the zero-fail fallback chain (`Local -> Mesh -> Cloud`).
/// Cloud credentials (`CE_NET_AI_AUTH`) are NEVER sent to loopback, private LAN, or non-HTTPS endpoints!
pub fn send_prompt_with_fallback(
    prompt: &str,
    policy: RoutingPolicy,
    mesh_peers: &[MeshPeer],
    ident: &NodeIdentity,
) -> Result<AiCompletion, String> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return Err("Enter a prompt first.".into());
    }

    let chain = build_fallback_chain(policy, mesh_peers);
    let mut tried = Vec::new();

    for (tier, model_id, url) in chain {
        // Security invariant: never send cloud credentials to non-HTTPS, loopback, or private LAN hosts.
        let auth_header = if tier == ModelTier::Cloud && is_safe_public_https_url(&url) {
            std::env::var("CE_NET_AI_AUTH").ok().filter(|s| !s.trim().is_empty())
        } else {
            None
        };

        let timeout_s = match tier {
            ModelTier::Local => 3,
            ModelTier::Mesh => 4,
            ModelTier::Cloud => 12,
        };
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout_read(Duration::from_secs(timeout_s))
            .build();

        let mut req = agent
            .post(&url)
            .set("Content-Type", "application/json")
            .set("X-CE-Node-Id", &ident.node_id);

        if let Some(tok) = auth_header {
            req = req.set("Authorization", &format!("Bearer {tok}"));
        }

        let body = json!({
            "model": model_id,
            "messages": [
                { "role": "system", "content": "You are Kindly, the helpful ce-net assistant running inside ce-os for Windows." },
                { "role": "user", "content": trimmed }
            ],
            "temperature": 0.3,
            "max_tokens": 512
        });

        match req.send_json(body) {
            Ok(resp) if resp.status() < 300 => {
                if let Ok(v) = resp.into_json::<Value>() {
                    if let Some(content) = v["choices"][0]["message"]["content"].as_str() {
                        return Ok(AiCompletion {
                            reply: content.trim().to_string(),
                            used_model: model_id.clone(),
                            used_tier: tier,
                            route_note: format!(
                                "Answered by {} ({}) after {} fallback step(s)",
                                model_id,
                                tier.label(),
                                tried.len()
                            ),
                        });
                    }
                }
                tried.push(format!("{model_id}: empty completion"));
            }
            Ok(resp) => tried.push(format!("{model_id}: HTTP {}", resp.status())),
            Err(_) => tried.push(format!("{model_id}: unreachable")),
        }
    }

    Err(format!(
        "All {} tier(s) unavailable ({}). Start local Ollama (`ollama serve`), connect a mesh peer, or top up Cloud API via M-Pesa QR.",
        tried.len(),
        tried.join(" -> ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_chain_respects_local_mesh_cloud_order_and_https_only_cloud() {
        let peers = vec![MeshPeer {
            peer_id: "lan-1".into(),
            name: "nairobi-gpu-1".into(),
            transport: "lan-udp".into(),
            address: "10.0.0.12:18435".into(),
            os: "linux".into(),
            online: true,
            last_seen_unix: 100,
        }];
        let chain = build_fallback_chain(RoutingPolicy::AutoZeroFail, &peers);
        assert!(chain.len() >= 4);
        assert_eq!(chain[0].0, ModelTier::Local);
        assert_eq!(chain[2].0, ModelTier::Mesh);
        assert_eq!(chain.last().unwrap().0, ModelTier::Cloud);
        assert!(chain.last().unwrap().2.starts_with("https://"));
    }

    #[test]
    fn cloud_auth_guard_rejects_loopback_lan_and_http() {
        assert!(is_safe_public_https_url("https://ai.ce-net.com/v1/chat/completions"));
        assert!(!is_safe_public_https_url("http://ai.ce-net.com/v1/chat/completions"));
        assert!(!is_safe_public_https_url("https://127.0.0.1:8443/v1/chat"));
        assert!(!is_safe_public_https_url("https://localhost:8443/v1/chat"));
        assert!(!is_safe_public_https_url("https://10.0.0.5/v1/chat"));
        assert!(!is_safe_public_https_url("https://192.168.1.50/v1/chat"));
        assert!(!is_safe_public_https_url("https://169.254.169.254/latest"));
    }

    #[test]
    fn openclaw_onboarding_writes_valid_json_atomically() {
        let dir = std::env::temp_dir().join(format!("ce-win-oc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let ce_home = dir.join(".ce-net");
        let ident = NodeIdentity::ensure_in(&ce_home).unwrap();
        let st = onboard_openclaw(&dir, &ce_home, &ident).expect("onboard openclaw");
        assert!(st.onboarded);
        assert!(dir.join(".openclaw/config.json").exists());
        let loaded = load_openclaw_state(&ce_home).expect("load state");
        assert_eq!(loaded.node_id, ident.node_id);
        let _ = fs::remove_dir_all(&dir);
    }
}
