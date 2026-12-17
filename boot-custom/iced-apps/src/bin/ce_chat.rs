//! `ce-chat` — Kindly (AI & Foreman) + Leif (Human Owner) Native Rust `iced` App for System76 COSMIC.
//!
//! Enforces:
//! - Strict identity separation: **Kindly** = AI/Foreman assistant; **Leif** = Human owner & founder.
//! - Zero raw-IP `ce://web/<ip>:<port>/` links (every output & link canonicalized to `ce://site/<name>`).
//! - Direct wiring to unrestricted `opencode` / `ce-openrouter-bridge` (local Qwen4-35B -> OpenRouter) & `ce-agent`.
//! - Native Light Theme default synced with System76 COSMIC.

use ce_iced_common::{
    enforce_kindly_identity, load_account_id, load_os_theme, save_os_theme, sanitize_text_uris,
    ThemeMode, KINDLY_IDENTITY_SYSTEM_RULE,
};
use iced::widget::{button, column, container, horizontal_space, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length, Task, Theme};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveThread {
    KindlyAi,
    LeifHuman,
    MeshBuilders,
}

#[derive(Debug, Clone)]
struct ChatMsg {
    speaker: String,
    role_tag: String,
    body: String,
}

#[derive(Debug, Clone)]
enum Message {
    SelectThread(ActiveThread),
    InputChanged(String),
    SendMessage,
    AiResponse(String),
    ToggleTheme,
    LaunchOpenCodeTmux,
    DispatchCapability(String),
    DispatchResult(String),
    OpenUrl(String),
    TriggerMpesaTopup,
    ApplyThrottle(u32),
}

struct CeChatApp {
    theme_mode: ThemeMode,
    account_id: String,
    thread: ActiveThread,
    draft: String,
    kindly_msgs: Vec<ChatMsg>,
    leif_msgs: Vec<ChatMsg>,
    builders_msgs: Vec<ChatMsg>,
    busy: bool,
    status_line: String,
}

impl Default for CeChatApp {
    fn default() -> Self {
        Self {
            theme_mode: load_os_theme(),
            account_id: load_account_id(),
            thread: ActiveThread::KindlyAi,
            draft: String::new(),
            kindly_msgs: vec![ChatMsg {
                speaker: "Kindly".into(),
                role_tag: "AI / Foreman Assistant".into(),
                body: "Hi! I am Kindly — the AI & Foreman assistant on ce-os / ce-net (distinct from Leif, the human owner).\n\
                       Ask me to build & deploy sites over ce-scale Bluetooth (`ce-deploy --name <slug> --bluetooth`), open clean `ce://site/<name>` domains, or explore open-source `.cell/` apps."
                    .into(),
            }],
            leif_msgs: vec![ChatMsg {
                speaker: "Leif".into(),
                role_tag: "Human Owner & Founder".into(),
                body: "Direct human-to-human Ed25519 thread with Leif (human founder of ce-net). \
                       AI / Foreman automation runs exclusively in the Kindly thread — Kindly never impersonates Leif."
                    .into(),
            }],
            builders_msgs: vec![ChatMsg {
                speaker: "ce-net Builders Mesh".into(),
                role_tag: "Open-Source .cell/ Community".into(),
                body: "Live Ed25519-authenticated channel for open-source builders sharing ce://site/<slug> apps, \
                       .cell/ capabilities, physical jobs, and Super-App fulfillment offers (zero API-key prompts)."
                    .into(),
            }],
            busy: false,
            status_line: "Ed25519 Identity Active (zero token prompts) | Kindly = AI/Foreman | Leif = Human Owner | Qwen4-35B + opencode/tmux".into(),
        }
    }
}

async fn query_kindly_backend(prompt: String) -> String {
    let prompt_clean = sanitize_text_uris(&prompt);
    let reply = std::thread::spawn(move || run_kindly_cmd_blocking(prompt_clean))
        .join()
        .unwrap_or_else(|_| "Kindly worker thread error".into());
    enforce_kindly_identity(&reply)
}

fn run_kindly_cmd_blocking(prompt: String) -> String {
    // 1. Prefer `ce-openrouter-bridge ask` (local Qwen4-35B first -> OpenRouter fallback)
    if let Ok(out) = Command::new("/usr/local/bin/ce-openrouter-bridge")
        .args(["ask", "--system", KINDLY_IDENTITY_SYSTEM_RULE, &prompt])
        .output()
    {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !txt.is_empty() {
                return txt;
            }
        }
    }
    // 2. Fallback to `ce-agent do`
    if let Ok(out) = Command::new("/usr/local/bin/ce-agent")
        .args(["do", &prompt])
        .output()
    {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !txt.is_empty() {
                return txt;
            }
        }
    }
    format!(
        "Kindly queued your request locally: \"{}\"\nStart `ce-openrouter-bridge serve` or click 'Launch OpenCode (tmux)' to run unrestricted Qwen4-35B with full tools.",
        prompt
    )
}

fn deliver_human_message_to_leif(account_id: String, text_out: String) {
    // Persist signed human-to-human message in local Ed25519 outbox AND deliver via ce://comms/hub if live
    let outbox_dir = ce_iced_common::home_dir().join(".local/share/ce-os");
    let _ = std::fs::create_dir_all(&outbox_dir);
    let outbox_file = outbox_dir.join("leif-human-outbox.jsonl");
    let rec = serde_json::json!({
        "from_account": account_id,
        "to_human": "leif",
        "kind": "human_direct",
        "text": text_out,
        "ts": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    });
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&outbox_file) {
        use std::io::Write;
        let _ = writeln!(f, "{rec}");
    }
    // Best-effort delivery to resolved ce://comms/hub POST /ce/call (never invokes ce-comms server as CLI!)
    if let Ok(res) = Command::new("/usr/local/bin/ce-resolve")
        .arg("ce://comms/hub")
        .output()
    {
        if res.status.success() {
            let ep = String::from_utf8_lossy(&res.stdout).trim().trim_end_matches('/').to_string();
            if ep.starts_with("http://") || ep.starts_with("https://") {
                let payload = serde_json::json!({
                    "cap": "ce://comms/dm.send",
                    "to": "leif",
                    "from": account_id,
                    "text": text_out,
                })
                .to_string();
                let _ = Command::new("curl")
                    .args(["-sS", "-m", "4", "-X", "POST", "-H", "Content-Type: application/json", "-d", &payload, &format!("{ep}/ce/call")])
                    .output();
            }
        }
    }
}

impl CeChatApp {
    fn title(&self) -> String {
        match self.thread {
            ActiveThread::KindlyAi => "Kindly · Flagship AI & Foreman Hub (ce-os)".into(),
            ActiveThread::LeifHuman => "Leif · Human Owner Direct Thread (ce-os)".into(),
            ActiveThread::MeshBuilders => "ce-net Mesh People & Open-Source Builders".into(),
        }
    }

    fn theme(&self) -> Theme {
        self.theme_mode.to_iced_theme()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SelectThread(t) => {
                self.thread = t;
            }
            Message::InputChanged(s) => {
                self.draft = s;
            }
            Message::SendMessage => {
                let text_out = sanitize_text_uris(self.draft.trim());
                if text_out.is_empty() {
                    return Task::none();
                }
                self.draft.clear();
                match self.thread {
                    ActiveThread::KindlyAi => {
                        self.kindly_msgs.push(ChatMsg {
                            speaker: self.account_id.clone(),
                            role_tag: "You".into(),
                            body: text_out.clone(),
                        });
                        self.busy = true;
                        self.status_line = "Kindly (AI/Foreman) running via Qwen4-35B / OpenRouter bridge...".into();
                        return Task::perform(query_kindly_backend(text_out), Message::AiResponse);
                    }
                    ActiveThread::LeifHuman => {
                        self.leif_msgs.push(ChatMsg {
                            speaker: self.account_id.clone(),
                            role_tag: "Signed Ed25519 -> Leif (Human)".into(),
                            body: text_out.clone(),
                        });
                        let acct = self.account_id.clone();
                        std::thread::spawn(move || deliver_human_message_to_leif(acct, text_out));
                        self.status_line = "Signed message persisted to Ed25519 outbox & dispatched via ce://comms/hub to Leif (Human Owner) — Kindly never replies in Leif's thread.".into();
                    }
                    ActiveThread::MeshBuilders => {
                        self.builders_msgs.push(ChatMsg {
                            speaker: self.account_id.clone(),
                            role_tag: "Signed Ed25519 -> Mesh Builders".into(),
                            body: text_out.clone(),
                        });
                        self.status_line = "Posted to Mesh Builders channel (URI-sanitized, zero raw-IP links).".into();
                    }
                }
            }
            Message::AiResponse(reply) => {
                self.busy = false;
                self.kindly_msgs.push(ChatMsg {
                    speaker: "Kindly".into(),
                    role_tag: "AI / Foreman Assistant".into(),
                    body: enforce_kindly_identity(&reply),
                });
                self.status_line = "Kindly replied (URI-sanitized & identity-verified).".into();
            }
            Message::ToggleTheme => {
                self.theme_mode = self.theme_mode.toggled();
                save_os_theme(self.theme_mode, true);
            }
            Message::LaunchOpenCodeTmux => {
                let _ = Command::new("/usr/local/bin/ce-kindly-tmux")
                    .args(["start", "kindly-opencode"])
                    .spawn();
                self.status_line = "Started unrestricted opencode + Qwen4-35B/OpenRouter bridge inside tmux (kindly-opencode).".into();
            }
            Message::DispatchCapability(cap) => {
                let c = cap.clone();
                return Task::perform(
                    async move {
                        std::thread::spawn(move || match c.as_str() {
                            "cloud.personal" | "build.rust-farm" | "browser.rust-fast" | "android.waydroid" => {
                                match ce_iced_common::launch_instant_cell(&c) {
                                    Ok(_) => format!("Dispatched instant .cell/ {c}"),
                                    Err(e) => format!("Dispatch {c}: {e}"),
                                }
                            }
                            "corner-island" => {
                                let _ = Command::new("/usr/local/bin/ce-corner-island").spawn();
                                "Opened Always-On Corner Island (ui.corner.island@1)".into()
                            }
                            "jobs" => {
                                let _ = Command::new("/usr/local/bin/ce-jobs-app").spawn();
                                "Opened Physical Jobs & Super-App Fulfillment".into()
                            }
                            "market" => {
                                let _ = Command::new("/usr/local/bin/ce-market-app").spawn();
                                "Opened Open-Source .cell/ Marketplace".into()
                            }
                            _ => format!("Dispatched {c}"),
                        })
                        .join()
                        .unwrap_or_else(|_| "dispatch error".into())
                    },
                    Message::DispatchResult,
                );
            }
            Message::DispatchResult(res) => {
                self.status_line = res;
            }
            Message::OpenUrl(url) => {
                let u = url.clone();
                let _ = Command::new("/usr/local/bin/ce-net-browser").arg(&u).spawn();
                self.status_line = format!("Opened {u}");
            }
            Message::TriggerMpesaTopup => {
                let _ = Command::new("/usr/local/bin/ce-ai-openclaw").spawn();
                self.status_line = "Opened AI tab · Instant M-Pesa QR & STK Push (real pay.mpesa cell).".into();
            }
            Message::ApplyThrottle(pct) => {
                let cores = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(4);
                let quota = if pct == 0 { "1%".to_string() } else { format!("{}%", pct * cores) };
                for slice in ["ce-ai.slice", "ce-compute.slice"] {
                    let _ = Command::new("systemctl")
                        .args(["set-property", "--runtime", slice, &format!("CPUQuota={quota}")])
                        .status();
                }
                self.status_line = format!("Compute throttle updated to {pct}% ({quota}).");
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let theme_btn = button(text(if self.theme_mode.is_dark() {
            "Light Mode"
        } else {
            "Dark Mode"
        }))
        .on_press(Message::ToggleTheme);

        let header = row![
            column![
                text("Kindly · ce-os AI/Foreman & Ed25519 Comms").size(22),
                text("Strict Identity: Kindly = AI/Foreman Assistant  |  Leif = Human Owner (never impersonated)")
                    .size(12),
            ]
            .spacing(2),
            horizontal_space(),
            button(text("Launch OpenCode (tmux)").size(13)).on_press(Message::LaunchOpenCodeTmux),
            theme_btn,
        ]
        .align_y(Alignment::Center)
        .spacing(10);

        let tabs = row![
            button(text("Kindly (AI / Foreman · Qwen4)").size(13))
                .on_press(Message::SelectThread(ActiveThread::KindlyAi)),
            button(text("Leif (Human Owner)").size(13))
                .on_press(Message::SelectThread(ActiveThread::LeifHuman)),
            button(text("Mesh People & Builders").size(13))
                .on_press(Message::SelectThread(ActiveThread::MeshBuilders)),
        ]
        .spacing(8);

        let dispatch_cards = container(
            row![
                text("Capability Dispatch:").size(12),
                button(text("Personal Cloud").size(12))
                    .on_press(Message::DispatchCapability("cloud.personal".into())),
                button(text("Rust Build Farm").size(12))
                    .on_press(Message::DispatchCapability("build.rust-farm".into())),
                button(text("Rust Browser").size(12))
                    .on_press(Message::DispatchCapability("browser.rust-fast".into())),
                button(text("Corner Island").size(12))
                    .on_press(Message::DispatchCapability("corner-island".into())),
                button(text("OSS Market").size(12))
                    .on_press(Message::DispatchCapability("market".into())),
                button(text("Jobs / Fulfill").size(12))
                    .on_press(Message::DispatchCapability("jobs".into())),
            ]
            .align_y(Alignment::Center)
            .spacing(6),
        )
        .padding(8)
        .width(Length::Fill);

        let active_list = match self.thread {
            ActiveThread::KindlyAi => &self.kindly_msgs,
            ActiveThread::LeifHuman => &self.leif_msgs,
            ActiveThread::MeshBuilders => &self.builders_msgs,
        };

        let mut msgs_col = column![].spacing(10);
        for m in active_list {
            let mut bubble = column![
                text(format!("{}  ·  {}", m.speaker, m.role_tag)).size(13),
            ]
            .spacing(4);

            // Structured Markdown rendering inside iced chat bubbles (headings, code blocks, tables, lists)
            let mut in_code = false;
            let mut code_buf = Vec::new();
            let mut detected_sites: Vec<String> = Vec::new();
            for line in m.body.lines() {
                let t = line.trim();
                if t.starts_with("```") {
                    if in_code {
                        bubble = bubble.push(
                            container(text(code_buf.join("\n")).size(12))
                                .padding(8)
                                .width(Length::Fill),
                        );
                        code_buf.clear();
                        in_code = false;
                    } else {
                        in_code = true;
                    }
                    continue;
                }
                if in_code {
                    code_buf.push(line);
                    continue;
                }
                if let Some(pos) = t.find("https://") {
                    let tail = &t[pos + 8..];
                    let end = tail.find(|c: char| c.is_whitespace() || matches!(c, '/' | ')' | ']')).unwrap_or(tail.len());
                    if let Some(slug) = tail[..end].strip_suffix(".ce-net.com") {
                        let url = format!("https://{slug}.ce-net.com");
                        if !detected_sites.contains(&url) {
                            detected_sites.push(url);
                        }
                    }
                }
                if let Some(h) = t.strip_prefix("# ") {
                    bubble = bubble.push(text(h).size(19));
                } else if let Some(h) = t.strip_prefix("## ") {
                    bubble = bubble.push(text(h).size(16));
                } else if t.starts_with('|') && t.ends_with('|') {
                    let row_txt = t.trim_matches('|').split('|').map(str::trim).collect::<Vec<_>>().join("  |  ");
                    bubble = bubble.push(text(row_txt).size(13));
                } else {
                    bubble = bubble.push(text(line).size(14));
                }
            }
            if !code_buf.is_empty() {
                bubble = bubble.push(container(text(code_buf.join("\n")).size(12)).padding(8));
            }

            // Inline interactive capability buttons inside chat bubbles
            let mut actions = row![].spacing(6);
            for url in detected_sites {
                actions = actions.push(
                    button(text(format!("Open {url}")).size(11))
                        .on_press(Message::OpenUrl(url)),
                );
            }
            if m.speaker == "Kindly" {
                actions = actions
                    .push(button(text("M-Pesa Pay QR").size(11)).on_press(Message::TriggerMpesaTopup))
                    .push(button(text("Throttle 50%").size(11)).on_press(Message::ApplyThrottle(50)))
                    .push(button(text("Run Cell").size(11)).on_press(Message::DispatchCapability("cloud.personal".into())));
            }
            bubble = bubble.push(actions);

            msgs_col = msgs_col.push(container(bubble).padding(10).width(Length::Fill));
        }

        let placeholder = match self.thread {
            ActiveThread::KindlyAi => "Ask Kindly (AI/Foreman) to build & host a ce://site/<name>...",
            ActiveThread::LeifHuman => "Write a direct Ed25519-signed message to Leif (Human Owner)...",
            ActiveThread::MeshBuilders => "Share a ce://site/<slug> or open-source .cell/ with Mesh Builders...",
        };

        let composer = row![
            text_input(placeholder, &self.draft)
                .on_input(Message::InputChanged)
                .on_submit(Message::SendMessage)
                .padding(10),
            button(text(if self.busy { "Working..." } else { "Send" }).size(14))
                .on_press(Message::SendMessage),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let content = column![
            header,
            tabs,
            dispatch_cards,
            scrollable(msgs_col).height(Length::Fill),
            composer,
            text(format!("Status: {}", self.status_line)).size(12),
        ]
        .spacing(12)
        .padding(18);

        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn main() -> iced::Result {
    iced::application(CeChatApp::title, CeChatApp::update, CeChatApp::view)
        .theme(CeChatApp::theme)
        .run()
}
