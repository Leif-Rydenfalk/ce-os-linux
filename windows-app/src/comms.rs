//! Kindly Comms engine: Markdown block parser + clickable Action Buttons + zero-token Ed25519
//! `ce://comms/send` transport + durable JSONL thread history (`~/.ce-net/comms/kindly.jsonl`).
//!
//! Strict speaker/identity clarity:
//! - `Speaker::Kindly` = ce-net AI & communications assistant
//! - `Speaker::Owner`  = the human Windows laptop owner

use crate::identity::{now_unix, NodeIdentity};
use crate::sandbox::ThrottleLevel;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Speaker {
    Kindly,
    Owner,
    MeshPeer(String),
}

impl Speaker {
    pub fn label(&self) -> String {
        match self {
            Speaker::Kindly => "Kindly · ce-net Assistant".into(),
            Speaker::Owner => "You (Owner)".into(),
            Speaker::MeshPeer(name) => format!("Mesh · {name}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommsAction {
    OpenTab(String),
    SetThrottle(ThrottleLevel),
    StopCompute,
    InstallWingetApp(String),
    TriggerMpesaTopup(u64),
    RefreshMesh,
    OnboardOpenClaw,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionButton {
    pub label: String,
    pub action: CommsAction,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommsMessage {
    pub id: String,
    pub channel: String,
    pub speaker: Speaker,
    pub markdown: String,
    pub actions: Vec<ActionButton>,
    pub ts_unix: u64,
    pub synced_mesh: bool,
}

/// Parsed Markdown blocks for crisp native `iced` rendering (no HTML/WebView lag).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdBlock {
    Heading(String),
    Bullet(String),
    CodeBlock(String),
    Quote(String),
    Paragraph(String),
}

pub fn parse_markdown_blocks(input: &str) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut in_code = false;
    let mut code_lines: Vec<String> = Vec::new();

    for raw_line in input.lines() {
        let line = raw_line.trim_end();
        if line.trim_start().starts_with("```") {
            if in_code {
                blocks.push(MdBlock::CodeBlock(code_lines.join("\n")));
                code_lines.clear();
                in_code = false;
            } else {
                in_code = true;
            }
            continue;
        }
        if in_code {
            code_lines.push(line.to_string());
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(h) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            blocks.push(MdBlock::Heading(strip_inline_md(h)));
        } else if let Some(b) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            blocks.push(MdBlock::Bullet(strip_inline_md(b)));
        } else if let Some(q) = trimmed.strip_prefix("> ") {
            blocks.push(MdBlock::Quote(strip_inline_md(q)));
        } else {
            blocks.push(MdBlock::Paragraph(strip_inline_md(trimmed)));
        }
    }
    if in_code && !code_lines.is_empty() {
        blocks.push(MdBlock::CodeBlock(code_lines.join("\n")));
    }
    blocks
}

fn strip_inline_md(s: &str) -> String {
    s.replace("**", "").replace("__", "").replace('`', "")
}

/// Starter welcome message from Kindly with real clickable action buttons.
pub fn initial_kindly_thread(node_id: &str) -> Vec<CommsMessage> {
    vec![CommsMessage {
        id: "kindly-welcome-1".into(),
        channel: "#kindly".into(),
        speaker: Speaker::Kindly,
        markdown: format!(
            "## Welcome to ce-os on Windows\n\
             Your Windows PC is joined to **ce-net** as `{node_id}` with automatic Ed25519 identity — zero passwords, zero OS wipe.\n\
             - **Earn safely:** Use the Bottom-Right Corner Island slider (`100% / 75% / 50% / 25% / Pause`) to cap Windows Job Object / Docker compute.\n\
             - **AI ready:** Run 1-click OpenClaw onboarding (Local -> Mesh -> Cloud API) or top up with M-Pesa QR via `pay.mpesa`.\n\
             - **Open-Source App Store:** Install LibreOffice, GIMP, Inkscape, Krita, qBittorrent, VLC, or VSCodium via `winget`.\n\
             > Quick actions below execute directly inside ce-os:"
        ),
        actions: vec![
            ActionButton {
                label: "1-Click OpenClaw AI".into(),
                action: CommsAction::OnboardOpenClaw,
            },
            ActionButton {
                label: "50% Balanced Earn".into(),
                action: CommsAction::SetThrottle(ThrottleLevel::Balanced50),
            },
            ActionButton {
                label: "M-Pesa Top-Up (KES 100)".into(),
                action: CommsAction::TriggerMpesaTopup(100),
            },
            ActionButton {
                label: "Scan Mesh Peers".into(),
                action: CommsAction::RefreshMesh,
            },
            ActionButton {
                label: "Open App Store".into(),
                action: CommsAction::OpenTab("apps".into()),
            },
        ],
        ts_unix: now_unix(),
        synced_mesh: false,
    }]
}

pub fn load_thread(ce_home: &Path, node_id: &str) -> Vec<CommsMessage> {
    let path = ce_home.join("comms").join("kindly.jsonl");
    if let Ok(raw) = fs::read_to_string(path) {
        let parsed: Vec<CommsMessage> = raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<CommsMessage>(l).ok())
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    initial_kindly_thread(node_id)
}

pub fn append_message(ce_home: &Path, msg: &CommsMessage) -> Result<(), String> {
    let dir = ce_home.join("comms");
    let path = dir.join("kindly.jsonl");
    crate::identity::refuse_symlink_path(&path)?;
    fs::create_dir_all(&dir).map_err(|e| format!("create comms dir: {e}"))?;
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("open kindly.jsonl: {e}"))?;
    let line = serde_json::to_string(msg).map_err(|e| format!("encode comms msg: {e}"))?;
    writeln!(f, "{line}").map_err(|e| format!("write kindly.jsonl: {e}"))?;
    Ok(())
}

/// Sends a message with automatic Ed25519 PoP signature to `https://coms.ce-net.com/ce/call`
/// (zero manual token) and persists locally in `kindly.jsonl`.
pub fn send_comms_message(
    ce_home: &Path,
    ident: &NodeIdentity,
    channel: &str,
    text: &str,
    allow_network: bool,
) -> Result<CommsMessage, String> {
    let body = text.trim();
    if body.is_empty() {
        return Err("Message cannot be empty".into());
    }
    let ts = now_unix();
    let msg_id = format!("msg-{}-{ts}", &ident.node_id.chars().take(10).collect::<String>());
    let proof = ident.sign_pop("ce://comms/send", &format!("{channel}|{body}"));

    let mut synced_mesh = false;
    if allow_network {
        let url = std::env::var("CE_NET_COMMS_URL")
            .unwrap_or_else(|_| "https://coms.ce-net.com/ce/call".to_string());
        if url.starts_with("https://") {
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(3))
                .timeout_read(Duration::from_secs(4))
                .build();
            let rpc = json!({
                "cap": "ce://comms/send",
                "id": msg_id,
                "from": ident.node_id,
                "channel": channel,
                "text": body,
                "proof": proof,
            });
            if let Ok(resp) = agent.post(&url).send_json(rpc) {
                synced_mesh = resp.status() < 300;
            }
        }
    }

    let msg = CommsMessage {
        id: msg_id,
        channel: channel.to_string(),
        speaker: Speaker::Owner,
        markdown: body.to_string(),
        actions: vec![],
        ts_unix: ts,
        synced_mesh,
    };
    append_message(ce_home, &msg)?;
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_markdown_headings_bullets_code_and_quotes() {
        let md = "## Status\n- **CPU:** `25%`\n> Note here\n```powershell\nirm https://ce-net.com/win | iex\n```\nAll green.";
        let blocks = parse_markdown_blocks(md);
        assert_eq!(blocks[0], MdBlock::Heading("Status".into()));
        assert_eq!(blocks[1], MdBlock::Bullet("CPU: 25%".into()));
        assert_eq!(blocks[2], MdBlock::Quote("Note here".into()));
        assert_eq!(blocks[3], MdBlock::CodeBlock("irm https://ce-net.com/win | iex".into()));
        assert_eq!(blocks[4], MdBlock::Paragraph("All green.".into()));
    }

    #[test]
    fn sends_and_persists_comms_message_offline() {
        let dir = std::env::temp_dir().join(format!("ce-win-comms-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let ident = NodeIdentity::ensure_in(&dir).unwrap();
        let m = send_comms_message(&dir, &ident, "#kindly", "Hello from Windows!", false).unwrap();
        assert_eq!(m.speaker, Speaker::Owner);
        let loaded = load_thread(&dir, &ident.node_id);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].markdown, "Hello from Windows!");
        let _ = fs::remove_dir_all(&dir);
    }
}
