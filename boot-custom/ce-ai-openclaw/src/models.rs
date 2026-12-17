//! Transparent 3-tier Model Router for `ce-ai-openclaw`:
//!   Tier 1: Local models (FREE / $0) — Qwen4-35B-A3B + fast small models
//!           (SmolLM2-1.7B, Qwen3-1.7B, Qwen2.5-Coder-3B, Qwen3.5-4B)
//!   Tier 2: ce-net Mesh peer models (FREE / $0) — discovered via cell-registry / cluster-peers.json / ce-resolve
//!   Tier 3: Frontier Cloud models (M-Pesa verified credit top-up or host OpenRouter bridge)
//!
//! Automatic transparent fallback order: Local -> Mesh -> Cloud.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

static INFERENCE_QUEUE: OnceLock<Mutex<()>> = OnceLock::new();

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
            ModelTier::Cloud => "Frontier Cloud · M-Pesa",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoutingPolicy {
    AutoLocalMeshCloud,
    LocalFastOnly,
    LocalDeepQwen4,
    MeshFirst,
    FrontierCloud,
}

impl RoutingPolicy {
    pub fn label(self) -> &'static str {
        match self {
            RoutingPolicy::AutoLocalMeshCloud => "Auto (Local -> Mesh -> Cloud)",
            RoutingPolicy::LocalFastOnly => "Fast Local (SmolLM2 / Qwen3-1.7B)",
            RoutingPolicy::LocalDeepQwen4 => "Deep Local (Qwen4-35B-A3B)",
            RoutingPolicy::MeshFirst => "Mesh Peers (Free Cluster)",
            RoutingPolicy::FrontierCloud => "Frontier Cloud (M-Pesa Top-Up)",
        }
    }

    pub const ALL: &'static [RoutingPolicy] = &[
        RoutingPolicy::AutoLocalMeshCloud,
        RoutingPolicy::LocalFastOnly,
        RoutingPolicy::LocalDeepQwen4,
        RoutingPolicy::MeshFirst,
        RoutingPolicy::FrontierCloud,
    ];
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelEndpoint {
    pub id: String,
    pub display_name: String,
    pub tier: ModelTier,
    pub endpoint_url: String,
    pub is_fast_small: bool,
    pub healthy: bool,
    pub peer_host: String,
    pub cost_note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatCompletionOutcome {
    pub reply: String,
    pub used_model: String,
    pub used_tier: ModelTier,
    pub route_note: String,
}

/// Canonical pre-wired model catalog (endpoints resolved emergently via `ce-resolve` & cell-registry,
/// zero hardcoded ports or hostnames).
pub fn default_model_catalog() -> Vec<ModelEndpoint> {
    vec![
        ModelEndpoint {
            id: "qwen4-35b-a3b".into(),
            display_name: "Qwen4-35B-A3B (Deep Local)".into(),
            tier: ModelTier::Local,
            endpoint_url: String::new(),
            is_fast_small: false,
            healthy: false,
            peer_host: "local-node".into(),
            cost_note: "FREE · Local GPU/CPU".into(),
        },
        ModelEndpoint {
            id: "smollm2-1.7b".into(),
            display_name: "SmolLM2-1.7B (Ultra-Fast Local)".into(),
            tier: ModelTier::Local,
            endpoint_url: String::new(),
            is_fast_small: true,
            healthy: false,
            peer_host: "local-node".into(),
            cost_note: "FREE · Instant 4GB-RAM".into(),
        },
        ModelEndpoint {
            id: "qwen3-1.7b".into(),
            display_name: "Qwen3-1.7B (Fast Local)".into(),
            tier: ModelTier::Local,
            endpoint_url: String::new(),
            is_fast_small: true,
            healthy: false,
            peer_host: "local-node".into(),
            cost_note: "FREE · Fast Local".into(),
        },
        ModelEndpoint {
            id: "qwen2.5-coder-1.5b".into(),
            display_name: "Qwen2.5-Coder-1.5B (Ultra-Fast Code)".into(),
            tier: ModelTier::Local,
            endpoint_url: String::new(),
            is_fast_small: true,
            healthy: false,
            peer_host: "local-node".into(),
            cost_note: "FREE · Instant 4GB-RAM Code".into(),
        },
        ModelEndpoint {
            id: "qwen2.5-coder-3b".into(),
            display_name: "Qwen2.5-Coder-3B (Fast Code)".into(),
            tier: ModelTier::Local,
            endpoint_url: String::new(),
            is_fast_small: true,
            healthy: false,
            peer_host: "local-node".into(),
            cost_note: "FREE · Fast Coding".into(),
        },
        ModelEndpoint {
            id: "qwen3.5-4b".into(),
            display_name: "Qwen3.5-4B (Balanced Local)".into(),
            tier: ModelTier::Local,
            endpoint_url: String::new(),
            is_fast_small: true,
            healthy: false,
            peer_host: "local-node".into(),
            cost_note: "FREE · Balanced".into(),
        },
        ModelEndpoint {
            id: "google/gemini-2.5-pro".into(),
            display_name: "Frontier Cloud (Gemini / Claude / Qwen4)".into(),
            tier: ModelTier::Cloud,
            endpoint_url: String::new(),
            is_fast_small: false,
            healthy: false,
            peer_host: "ce://llm/openrouter-bridge".into(),
            cost_note: "M-Pesa Top-Up Credits".into(),
        },
    ]
}

fn registry_dir() -> PathBuf {
    std::env::var("CE_CELL_REGISTRY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/run/ce-os/cell-registry"))
}

fn probe_openai_models(base_url: &str) -> Vec<String> {
    let url = format!("{}/v1/models", base_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(500))
        .timeout_read(Duration::from_millis(1200))
        .build();
    let Ok(resp) = agent.get(&url).call() else {
        return Vec::new();
    };
    if resp.status() != 200 {
        return Vec::new();
    }
    let Ok(v) = resp.into_json::<Value>() else {
        return Vec::new();
    };
    v["data"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m["id"].as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Discovers live Local, Mesh, and Cloud model endpoints cleanly (zero hardcoded external IPs).
pub fn discover_models() -> Vec<ModelEndpoint> {
    let mut models = default_model_catalog();
    let rdir = registry_dir();

    // 1. Discover local endpoints from env / cell-registry / standard local runtimes (llama-server, bridge, ollama)
    let mut local_candidates: Vec<String> = Vec::new();
    for env_key in ["CE_LOCAL_QWEN4_URL", "CE_LOCAL_SMALL_LLM_URL", "CE_LOCAL_BRIDGE_URL"] {
        if let Ok(u) = std::env::var(env_key) {
            let t = u.trim().trim_end_matches('/');
            if !t.is_empty() && !local_candidates.iter().any(|x| x == t) {
                local_candidates.push(t.to_string());
            }
        }
    }
    for fname in [
        "llm.qwen4.local.cell.json",
        "llm.qwen4.cell.json",
        "llm.small.local.cell.json",
        "llm.openrouter.bridge.cell.json",
    ] {
        if let Ok(raw) = fs::read_to_string(rdir.join(fname)) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(ep) = v["local_endpoint"].as_str().or_else(|| v["endpoint"].as_str()) {
                    let ep = ep.trim().trim_end_matches('/').to_string();
                    if !ep.is_empty() && !local_candidates.contains(&ep) {
                        local_candidates.push(ep);
                    }
                }
            }
        }
    }
    // Resolve emergent local capability URIs via `ce-resolve` (zero hardcoded ports)
    for ce_uri in [
        "ce://llm/qwen4-local",
        "ce://llm/small-local",
        "ce://llm/openrouter-bridge",
    ] {
        if let Ok(out) = Command::new("/usr/local/bin/ce-resolve").arg(ce_uri).output() {
            if out.status.success() {
                let ep = String::from_utf8_lossy(&out.stdout).trim().trim_end_matches('/').to_string();
                if (ep.starts_with("http://") || ep.starts_with("https://"))
                    && !local_candidates.contains(&ep)
                {
                    local_candidates.push(ep);
                }
            }
        }
    }

    for ep in &local_candidates {
        let live_ids = probe_openai_models(ep);
        if live_ids.is_empty() {
            continue;
        }
        for lid in &live_ids {
            let low = lid.to_ascii_lowercase();
            let mut matched = false;
            for m in &mut models {
                if m.tier == ModelTier::Local
                    && (low.contains(&m.id)
                        || (m.id == "qwen4-35b-a3b" && (low.contains("qwen4") || low.contains("qwen-4")))
                        || (m.id == "smollm2-1.7b" && low.contains("smollm"))
                        || (m.id == "qwen3-1.7b" && low.contains("qwen3") && low.contains("1.7"))
                        || (m.id == "qwen2.5-coder-3b" && low.contains("coder"))
                        || (m.id == "qwen3.5-4b" && low.contains("3.5") && low.contains("4b")))
                {
                    m.healthy = true;
                    m.endpoint_url = ep.clone();
                    matched = true;
                }
            }
            if !matched && ep.contains("127.0.0.1") {
                if low.contains("openrouter") || low.contains("gemini") || low.contains("claude") || low.contains("gpt") {
                    if let Some(cloud) = models.iter_mut().find(|m| m.tier == ModelTier::Cloud) {
                        cloud.healthy = true;
                        cloud.endpoint_url = ep.clone();
                    }
                } else {
                    models.push(ModelEndpoint {
                        id: lid.clone(),
                        display_name: format!("{lid} (Local Live)"),
                        tier: ModelTier::Local,
                        endpoint_url: ep.clone(),
                        is_fast_small: low.contains("1b")
                            || low.contains("1.7b")
                            || low.contains("2b")
                            || low.contains("3b")
                            || low.contains("4b")
                            || low.contains("smol"),
                        healthy: true,
                        peer_host: "this-laptop".into(),
                        cost_note: "FREE · Local".into(),
                    });
                }
            }
        }
        // If an emergent openrouter-bridge endpoint answered, mark Cloud bridge reachable
        if let Ok(raw) = fs::read_to_string(rdir.join("llm.openrouter.bridge.cell.json")) {
            if raw.contains(ep.as_str()) {
                if let Some(cloud) = models.iter_mut().find(|m| m.tier == ModelTier::Cloud) {
                    cloud.healthy = true;
                    cloud.endpoint_url = ep.clone();
                }
            }
        }
    }

    // 2. Discover ce-net Mesh peer models from /run/ce-os/cell-registry/cluster-peers.json & ce-resolve
    if let Ok(raw) = fs::read_to_string(rdir.join("cluster-peers.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(peers) = v["peers"].as_array().or_else(|| v.as_array()) {
                for peer in peers.iter().take(6) {
                    let host = peer["hostname"]
                        .as_str()
                        .or_else(|| peer["name"].as_str())
                        .unwrap_or("mesh-peer");
                    let ep = peer["llm_endpoint"]
                        .as_str()
                        .or_else(|| peer["endpoint"].as_str())
                        .unwrap_or("")
                        .trim_end_matches('/');
                    if ep.starts_with("http://") || ep.starts_with("https://") {
                        let live = probe_openai_models(ep);
                        let model_id = live
                            .first()
                            .cloned()
                            .unwrap_or_else(|| "qwen4-35b-a3b".into());
                        models.push(ModelEndpoint {
                            id: model_id.clone(),
                            display_name: format!("{model_id} @ {host} (Mesh)"),
                            tier: ModelTier::Mesh,
                            endpoint_url: ep.to_string(),
                            is_fast_small: false,
                            healthy: !live.is_empty(),
                            peer_host: host.to_string(),
                            cost_note: "FREE · Paired Mesh Laptop".into(),
                        });
                    }
                }
            }
        }
    }

    // Also resolve emergent mesh peer & mesh server LLMs via `ce-resolve` (zero hardcoded node names)
    for (uri, label, host_label) in [
        ("ce://llm/mesh", "ce-net Mesh Peer Laptop LLM", "ce://llm/mesh"),
        ("ce://llm/mesh-server", "ce-net Mesh Server LLM", "ce://llm/mesh-server"),
    ] {
        if let Ok(out) = Command::new("/usr/local/bin/ce-resolve").arg(uri).output() {
            if out.status.success() {
                let ep = String::from_utf8_lossy(&out.stdout).trim().trim_end_matches('/').to_string();
                if ep.starts_with("http://") || ep.starts_with("https://") {
                    let live = probe_openai_models(&ep);
                    models.push(ModelEndpoint {
                        id: live.first().cloned().unwrap_or_else(|| "qwen4-35b-a3b".into()),
                        display_name: label.into(),
                        tier: ModelTier::Mesh,
                        endpoint_url: ep,
                        is_fast_small: false,
                        healthy: !live.is_empty(),
                        peer_host: host_label.into(),
                        cost_note: "FREE · Mesh".into(),
                    });
                }
            }
        }
    }

    models
}

/// Computes the deterministic fallback candidate chain for a policy.
pub fn select_route_order(policy: RoutingPolicy, catalog: &[ModelEndpoint]) -> Vec<ModelEndpoint> {
    let locals_fast: Vec<_> = catalog
        .iter()
        .filter(|m| m.tier == ModelTier::Local && m.is_fast_small)
        .cloned()
        .collect();
    let locals_deep: Vec<_> = catalog
        .iter()
        .filter(|m| m.tier == ModelTier::Local && !m.is_fast_small)
        .cloned()
        .collect();
    let mesh: Vec<_> = catalog
        .iter()
        .filter(|m| m.tier == ModelTier::Mesh)
        .cloned()
        .collect();
    let cloud: Vec<_> = catalog
        .iter()
        .filter(|m| m.tier == ModelTier::Cloud)
        .cloned()
        .collect();

    let mut ordered = Vec::new();
    match policy {
        RoutingPolicy::AutoLocalMeshCloud => {
            // Healthy locals first (deep then fast), then mesh, then cloud
            ordered.extend(locals_deep.iter().filter(|m| m.healthy).cloned());
            ordered.extend(locals_fast.iter().filter(|m| m.healthy).cloned());
            ordered.extend(mesh.iter().filter(|m| m.healthy).cloned());
            ordered.extend(cloud.iter().filter(|m| m.healthy).cloned());
            // Fallback attempts even if initial probe was slow
            ordered.extend(locals_deep.into_iter().filter(|m| !m.healthy));
            ordered.extend(locals_fast.into_iter().filter(|m| !m.healthy));
            ordered.extend(mesh.into_iter().filter(|m| !m.healthy));
            ordered.extend(cloud.into_iter().filter(|m| !m.healthy));
        }
        RoutingPolicy::LocalFastOnly => {
            ordered.extend(locals_fast);
            ordered.extend(locals_deep);
            ordered.extend(mesh);
        }
        RoutingPolicy::LocalDeepQwen4 => {
            ordered.extend(locals_deep);
            ordered.extend(mesh);
            ordered.extend(locals_fast);
            ordered.extend(cloud);
        }
        RoutingPolicy::MeshFirst => {
            ordered.extend(mesh);
            ordered.extend(locals_deep);
            ordered.extend(locals_fast);
            ordered.extend(cloud);
        }
        RoutingPolicy::FrontierCloud => {
            ordered.extend(cloud);
            ordered.extend(locals_deep);
            ordered.extend(mesh);
        }
    }
    ordered
}

/// Sends a chat completion through a serialized queue with transparent automatic cascade:
/// Local (Qwen4 / fast small models) -> Peer Laptops (LAN/BT/ce-scale) -> Mesh Servers -> Cloud API.
/// Never returns a busy dead-end error.
pub fn send_chat_with_fallback(
    policy: RoutingPolicy,
    catalog: &[ModelEndpoint],
    system_prompt: &str,
    history: &[(String, String)], // (role, content)
    verified_mpesa_tokens: u64,
) -> ChatCompletionOutcome {
    let _queue_guard = INFERENCE_QUEUE
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let candidates = select_route_order(policy, catalog);
    let mut messages = vec![json!({"role": "system", "content": system_prompt})];
    for (role, content) in history.iter().rev().take(12).rev() {
        messages.push(json!({"role": role, "content": content}));
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(90))
        .build();

    let mut tried_notes: Vec<String> = Vec::new();
    for cand in candidates {
        if cand.endpoint_url.trim().is_empty() {
            continue;
        }
        // Respect M-Pesa credit gating when user explicitly chose Frontier Cloud with 0 credits and no local fallback?
        // Note: if bridge has host key or user topped up M-Pesa credits, bridge serves it; otherwise we report clearly.
        if cand.tier == ModelTier::Cloud
            && policy == RoutingPolicy::FrontierCloud
            && verified_mpesa_tokens == 0
            && std::env::var("OPENROUTER_API_KEY").unwrap_or_default().trim().is_empty()
        {
            tried_notes.push("Frontier Cloud requires M-Pesa top-up (scan QR or STK Push) — falling back to FREE Local/Mesh".into());
            continue;
        }

        let url = format!("{}/v1/chat/completions", cand.endpoint_url.trim_end_matches('/'));
        let body = json!({
            "model": cand.id,
            "messages": messages,
            "stream": false,
        });
        match agent
            .post(&url)
            .set("Content-Type", "application/json")
            .send_json(body)
        {
            Ok(resp) if resp.status() == 200 => {
                if let Ok(v) = resp.into_json::<Value>() {
                    if let Some(txt) = v["choices"][0]["message"]["content"].as_str() {
                        let cleaned = crate::tools::sanitize_reply(txt);
                        return ChatCompletionOutcome {
                            reply: cleaned,
                            used_model: cand.display_name.clone(),
                            used_tier: cand.tier,
                            route_note: format!("Routed via {} ({})", cand.display_name, cand.tier.label()),
                        };
                    }
                }
            }
            Ok(resp) => {
                tried_notes.push(format!("{} HTTP {}", cand.id, resp.status()));
            }
            Err(_) => {
                tried_notes.push(format!("{} offline", cand.id));
            }
        }
    }

    // Final CLI fallback via `ce-openrouter-bridge ask`
    if let Some((_, last_user)) = history.last() {
        if let Ok(out) = Command::new("/usr/local/bin/ce-openrouter-bridge")
            .args(["ask", "--system", system_prompt, last_user])
            .output()
        {
            if out.status.success() {
                let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !txt.is_empty() {
                    return ChatCompletionOutcome {
                        reply: crate::tools::sanitize_reply(&txt),
                        used_model: "ce-openrouter-bridge".into(),
                        used_tier: ModelTier::Cloud,
                        route_note: "Routed via ce-openrouter-bridge (Local -> Cloud)".into(),
                    };
                }
            }
        }
    }

    ChatCompletionOutcome {
        reply: format!(
            "No live local/mesh LLM server answered right now ({}).\n\n\
             - Free local models (`Qwen4-35B-A3B`, `SmolLM2-1.7B`, `Qwen3-1.7B`, `Qwen2.5-Coder-3B`, `Qwen3.5-4B`) run at **$0** once `llama-server` / `ollama` / `ce-openrouter-bridge` is running.\n\
             - Or open the **M-Pesa Top-Up** panel to scan the live M-Pesa QR / send an STK Push for instant frontier cloud credits!",
            tried_notes.into_iter().take(4).collect::<Vec<_>>().join(", ")
        ),
        used_model: "offline-guidance".into(),
        used_tier: ModelTier::Local,
        route_note: "Local -> Mesh -> Cloud fallback exhausted (zero models running)".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_policy_strictly_orders_local_then_mesh_then_cloud() {
        let mut cat = default_model_catalog();
        // Mark one local, one mesh, one cloud healthy
        cat[0].healthy = true;
        cat.push(ModelEndpoint {
            id: "qwen4-peer".into(),
            display_name: "Peer Qwen4".into(),
            tier: ModelTier::Mesh,
            endpoint_url: "http://10.77.0.5:18435".into(),
            is_fast_small: false,
            healthy: true,
            peer_host: "peer-1".into(),
            cost_note: "FREE".into(),
        });
        cat.iter_mut().find(|m| m.tier == ModelTier::Cloud).unwrap().healthy = true;

        let order = select_route_order(RoutingPolicy::AutoLocalMeshCloud, &cat);
        let healthy_tiers: Vec<ModelTier> = order
            .iter()
            .filter(|m| m.healthy)
            .map(|m| m.tier)
            .collect();
        assert_eq!(healthy_tiers, vec![ModelTier::Local, ModelTier::Mesh, ModelTier::Cloud]);
    }

    #[test]
    fn catalog_includes_qwen4_and_fast_small_models() {
        let cat = default_model_catalog();
        let ids: Vec<&str> = cat.iter().map(|m| m.id.as_str()).collect();
        assert!(ids.contains(&"qwen4-35b-a3b"));
        assert!(ids.contains(&"smollm2-1.7b"));
        assert!(ids.contains(&"qwen3-1.7b"));
        assert!(ids.contains(&"qwen2.5-coder-3b"));
        assert!(ids.contains(&"qwen3.5-4b"));
    }
}
