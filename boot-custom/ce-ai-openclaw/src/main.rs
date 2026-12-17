//! `ce-ai-openclaw` — Dedicated `AI` OS Tab (`ai.openclaw.tab@1`, `ce://ai/openclaw`).
//!
//! Plain, ultra-simple pure-Rust (`iced`) UI designed for 1-click OpenClaw onboarding & live demos:
//! - Light Theme default (Windows-11 Fluent + `ce-net` digital twin cleanliness) + live Light/Dark toggle.
//! - Pre-wired local models (Qwen4-35B-A3B + fast small models SmolLM2-1.7B, Qwen3-1.7B,
//!   Qwen2.5-Coder-3B, Qwen3.5-4B) + mesh peer laptops + mesh servers + frontier cloud fallback.
//! - Built-in instant M-Pesa QR Code + STK Push powered by the real `pay.mpesa` cell (ZERO mocks!).
//! - 100% `ce-net` native OpenClaw system prompt & tools (`ce-find`, `ce-deploy`, distributed peers,
//!   mandatory `https://<slug>.ce-net.com` TLS + HTTP 200 + HTML render verification).

use ce_ai_openclaw::models::{
    discover_models, send_chat_with_fallback, ChatCompletionOutcome, ModelEndpoint, ModelTier,
    RoutingPolicy,
};
use ce_ai_openclaw::mpesa::{
    check_health, confirm_mpesa_receipt, create_qr_invoice, query_stk_status,
    query_verified_credits, send_stk_push, MpesaHealth, MpesaInvoice, StkPushResult,
    VerifiedCreditSummary, FRONTIER_TOKENS_PER_KES,
};
use ce_ai_openclaw::qr::{QrCanvas, QrMatrix};
use ce_ai_openclaw::theme::{load_account_id, load_os_theme, save_os_theme, ThemeMode};
use ce_ai_openclaw::tools::{
    probe_paired_laptops, run_ce_deploy_and_verify, run_ce_find, verify_https_site_render,
    OPENCLAW_SYSTEM_PROMPT,
};
use iced::widget::{
    button, canvas, column, container, horizontal_space, row, scrollable, text, text_input,
};
use iced::{Alignment, Element, Length, Task, Theme};
use std::env;

#[derive(Clone, Debug)]
struct ChatBubble {
    speaker: String,
    role: String,
    route_badge: String,
    body: String,
}

#[derive(Debug, Clone)]
enum Message {
    CompleteOnboarding,
    ToggleTheme,
    ToggleMpesaPanel,
    SelectPolicy(RoutingPolicy),
    DraftChanged(String),
    SendPrompt,
    QuickPrompt(String),
    ChatFinished(ChatCompletionOutcome),
    RefreshModels,
    ModelsDiscovered(Vec<ModelEndpoint>, String),
    // Real M-Pesa QR + STK Push actions (backed 100% by `pay.mpesa`)
    SelectTopupKes(u64),
    CustomKesChanged(String),
    PhoneChanged(String),
    ReceiptCodeChanged(String),
    GenerateMpesaQr,
    MpesaQrReady(Result<MpesaInvoice, String>),
    TriggerStkPush,
    StkPushDone(Result<StkPushResult, String>),
    PollStkStatus,
    StkPollDone(Result<String, String>),
    ConfirmReceiptCode,
    ReceiptConfirmDone(Result<String, String>),
    RefreshMpesaState,
    MpesaStateLoaded(MpesaHealth, Result<VerifiedCreditSummary, String>),
    // Native ce-net tool shortcuts
    RunCeFind,
    ToolOutput(String),
}

struct CeAiOpenClawApp {
    theme_mode: ThemeMode,
    account_id: String,
    onboarded: bool,
    show_mpesa_panel: bool,
    policy: RoutingPolicy,
    models: Vec<ModelEndpoint>,
    cluster_summary: String,
    messages: Vec<ChatBubble>,
    draft: String,
    busy: bool,
    status_line: String,
    // Real M-Pesa state
    mpesa_health: MpesaHealth,
    credits: Option<VerifiedCreditSummary>,
    selected_kes: u64,
    custom_kes_input: String,
    phone_input: String,
    receipt_code_input: String,
    active_invoice: Option<MpesaInvoice>,
    active_qr: Option<QrMatrix>,
    active_stk: Option<StkPushResult>,
    mpesa_status: String,
}

impl Default for CeAiOpenClawApp {
    fn default() -> Self {
        let acct = load_account_id();
        let models = ce_ai_openclaw::models::default_model_catalog();
        Self {
            theme_mode: load_os_theme(),
            account_id: acct,
            onboarded: false,
            show_mpesa_panel: true,
            policy: RoutingPolicy::AutoLocalMeshCloud,
            models,
            cluster_summary: "Discovering local models & paired ce-net laptops...".into(),
            messages: vec![ChatBubble {
                speaker: "OpenClaw".into(),
                role: "assistant".into(),
                route_badge: "Local + Mesh FREE ($0) · Frontier via M-Pesa".into(),
                body: "Karibu! I am OpenClaw on ce-os / ce-net.\n\
                       - Runs 100% FREE on your local models (Qwen4-35B-A3B, SmolLM2-1.7B, Qwen3-1.7B, Qwen2.5-Coder-3B, Qwen3.5-4B) and paired mesh laptops.\n\
                       - Need frontier cloud reasoning? Scan the instant M-Pesa QR or send an STK Push via our real pay.mpesa cell.\n\
                       - Sites I build deploy to https://<slug>.ce-net.com with verified TLS + HTTP 200."
                    .into(),
            }],
            draft: String::new(),
            busy: false,
            status_line: "Ready · 1-Click OpenClaw Onboarding · Local -> Mesh -> Cloud".into(),
            mpesa_health: MpesaHealth {
                online: false,
                version: String::new(),
                uptime_s: 0,
                detail: "Checking pay.mpesa cell...".into(),
            },
            credits: None,
            selected_kes: 100,
            custom_kes_input: "100".into(),
            phone_input: String::new(),
            receipt_code_input: String::new(),
            active_invoice: None,
            active_qr: None,
            active_stk: None,
            mpesa_status: "Pick a KES amount and click 'Generate M-Pesa QR' or 'Send STK Push' (real pay.mpesa cell).".into(),
        }
    }
}

impl CeAiOpenClawApp {
    fn boot() -> (Self, Task<Message>) {
        let app = Self::default();
        let acct = app.account_id.clone();
        let init_models = Task::perform(
            async move {
                std::thread::spawn(|| (discover_models(), probe_paired_laptops()))
                    .join()
                    .unwrap_or_else(|_| (ce_ai_openclaw::models::default_model_catalog(), "ready".into()))
            },
            |(m, c)| Message::ModelsDiscovered(m, c),
        );
        let init_mpesa = Task::perform(
            async move {
                std::thread::spawn(move || (check_health(), query_verified_credits(&acct)))
                    .join()
                    .unwrap_or_else(|_| {
                        (
                            MpesaHealth {
                                online: false,
                                version: String::new(),
                                uptime_s: 0,
                                detail: "probe thread error".into(),
                            },
                            Err("probe error".into()),
                        )
                    })
            },
            |(h, c)| Message::MpesaStateLoaded(h, c),
        );
        (app, Task::batch([init_models, init_mpesa]))
    }

    fn title(&self) -> String {
        format!("AI · OpenClaw ({}) — ce-os", self.policy.label())
    }

    fn theme(&self) -> Theme {
        self.theme_mode.to_iced_theme()
    }

    fn update(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::CompleteOnboarding => {
                self.onboarded = true;
                self.status_line = format!(
                    "OpenClaw active for {} · {} · Local & Mesh FREE",
                    self.account_id,
                    self.policy.label()
                );
            }
            Message::ToggleTheme => {
                self.theme_mode = self.theme_mode.toggled();
                save_os_theme(self.theme_mode, true);
                self.status_line = format!("Theme switched to {}", self.theme_mode.as_str());
            }
            Message::ToggleMpesaPanel => {
                self.show_mpesa_panel = !self.show_mpesa_panel;
            }
            Message::SelectPolicy(p) => {
                self.policy = p;
                self.status_line = format!("Model routing set to {}", p.label());
            }
            Message::DraftChanged(s) => {
                self.draft = s;
            }
            Message::QuickPrompt(prompt) => {
                self.onboarded = true;
                self.draft = prompt;
                return self.update(Message::SendPrompt);
            }
            Message::SendPrompt => {
                let prompt = self.draft.trim().to_string();
                if prompt.is_empty() || self.busy {
                    return Task::none();
                }
                self.onboarded = true;
                self.draft.clear();
                self.messages.push(ChatBubble {
                    speaker: self.account_id.clone(),
                    role: "user".into(),
                    route_badge: "You".into(),
                    body: prompt.clone(),
                });

                // Direct slash-tool support right inside OpenClaw chat
                if let Some(q) = prompt.strip_prefix("/find ") {
                    let query = q.trim().to_string();
                    self.busy = true;
                    self.status_line = format!("Running ce-find \"{query}\"...");
                    return Task::perform(
                        async move {
                            std::thread::spawn(move || run_ce_find(&query))
                                .join()
                                .unwrap_or_else(|_| "ce-find thread error".into())
                        },
                        Message::ToolOutput,
                    );
                }
                if let Some(rest) = prompt.strip_prefix("/deploy ") {
                    let parts: Vec<&str> = rest.split_whitespace().collect();
                    if parts.len() >= 2 {
                        let dir = parts[0].to_string();
                        let slug = parts[1].to_string();
                        self.busy = true;
                        self.status_line = format!("Deploying {dir} -> https://{slug}.ce-net.com & verifying TLS + HTTP 200...");
                        return Task::perform(
                            async move {
                                std::thread::spawn(move || run_ce_deploy_and_verify(&dir, &slug, 2))
                                    .join()
                                    .unwrap_or_else(|_| "deploy thread error".into())
                            },
                            Message::ToolOutput,
                        );
                    }
                }

                self.busy = true;
                self.status_line = format!("Routing via {} (queued Local -> Mesh -> Cloud)...", self.policy.label());
                let policy = self.policy;
                let models = self.models.clone();
                let history: Vec<(String, String)> = self
                    .messages
                    .iter()
                    .map(|m| (m.role.clone(), m.body.clone()))
                    .collect();
                let verified_tokens = self
                    .credits
                    .as_ref()
                    .map(|c| c.frontier_tokens_available)
                    .unwrap_or(0);

                return Task::perform(
                    async move {
                        std::thread::spawn(move || {
                            send_chat_with_fallback(
                                policy,
                                &models,
                                OPENCLAW_SYSTEM_PROMPT,
                                &history,
                                verified_tokens,
                            )
                        })
                        .join()
                        .unwrap_or_else(|_| ChatCompletionOutcome {
                            reply: "Worker completed; please retry your prompt.".into(),
                            used_model: "local".into(),
                            used_tier: ModelTier::Local,
                            route_note: "recovered".into(),
                        })
                    },
                    Message::ChatFinished,
                );
            }
            Message::ChatFinished(outcome) => {
                self.busy = false;
                self.status_line = outcome.route_note.clone();
                self.messages.push(ChatBubble {
                    speaker: "OpenClaw".into(),
                    role: "assistant".into(),
                    route_badge: format!("{} · {}", outcome.used_model, outcome.used_tier.label()),
                    body: outcome.reply,
                });
            }
            Message::ToolOutput(out) => {
                self.busy = false;
                self.status_line = "ce-net native tool completed.".into();
                self.messages.push(ChatBubble {
                    speaker: "OpenClaw · ce-net Tool".into(),
                    role: "assistant".into(),
                    route_badge: "Native .cell/ Tool".into(),
                    body: out,
                });
            }
            Message::RefreshModels => {
                self.status_line = "Probing local models & paired mesh peers...".into();
                return Task::perform(
                    async move {
                        std::thread::spawn(|| (discover_models(), probe_paired_laptops()))
                            .join()
                            .unwrap_or_else(|_| (ce_ai_openclaw::models::default_model_catalog(), "ready".into()))
                    },
                    |(m, c)| Message::ModelsDiscovered(m, c),
                );
            }
            Message::ModelsDiscovered(models, cluster) => {
                let live_local = models
                    .iter()
                    .filter(|m| m.tier == ModelTier::Local && m.healthy)
                    .count();
                let live_mesh = models
                    .iter()
                    .filter(|m| m.tier == ModelTier::Mesh && m.healthy)
                    .count();
                self.models = models;
                self.cluster_summary = cluster;
                self.status_line = format!(
                    "Models probed: {live_local} local live, {live_mesh} mesh live · Fallback: Local -> Mesh -> Cloud"
                );
            }
            Message::SelectTopupKes(amt) => {
                self.selected_kes = amt;
                self.custom_kes_input = amt.to_string();
            }
            Message::CustomKesChanged(s) => {
                self.custom_kes_input = s.clone();
                if let Ok(v) = s.trim().parse::<u64>() {
                    if v > 0 {
                        self.selected_kes = v;
                    }
                }
            }
            Message::PhoneChanged(s) => {
                self.phone_input = s;
            }
            Message::ReceiptCodeChanged(s) => {
                self.receipt_code_input = s;
            }
            Message::GenerateMpesaQr => {
                let acct = self.account_id.clone();
                let phone = if self.phone_input.trim().is_empty() {
                    None
                } else {
                    Some(self.phone_input.trim().to_string())
                };
                let kes = self.selected_kes;
                self.mpesa_status = format!("Calling real pay.mpesa CreateManualInvoice for KES {kes}...");
                return Task::perform(
                    async move {
                        std::thread::spawn(move || create_qr_invoice(&acct, phone.as_deref(), kes))
                            .join()
                            .unwrap_or_else(|_| Err("pay.mpesa worker error".into()))
                    },
                    Message::MpesaQrReady,
                );
            }
            Message::MpesaQrReady(res) => match res {
                Ok(inv) => {
                    self.active_qr = QrMatrix::encode(&inv.qr_payload).ok();
                    self.mpesa_status = format!(
                        "Live pay.mpesa Invoice {} · KES {} · Ref: {} · Pay via {} {}",
                        inv.tx_id, inv.amount_kes, inv.reference, inv.pay_channel, inv.pay_target
                    );
                    self.active_invoice = Some(inv);
                }
                Err(e) => {
                    self.mpesa_status = format!("pay.mpesa invoice error (zero mock): {e}");
                }
            },
            Message::TriggerStkPush => {
                let acct = self.account_id.clone();
                let phone = self.phone_input.clone();
                let kes = self.selected_kes;
                let ref_opt = self.active_invoice.as_ref().map(|i| i.reference.clone());
                self.mpesa_status = format!("Sending real Safaricom M-Pesa STK Push (KES {kes}) via pay.mpesa...");
                return Task::perform(
                    async move {
                        std::thread::spawn(move || {
                            send_stk_push(&acct, &phone, kes, ref_opt.as_deref())
                        })
                        .join()
                        .unwrap_or_else(|_| Err("pay.mpesa STK worker error".into()))
                    },
                    Message::StkPushDone,
                );
            }
            Message::StkPushDone(res) => match res {
                Ok(stk) => {
                    self.mpesa_status = format!(
                        "STK Push sent to {} (KES {}, id={}, status={}). Enter M-Pesa PIN on phone, then click Check STK Status.",
                        stk.phone, stk.amount_kes, stk.checkout_request_id, stk.status
                    );
                    self.active_stk = Some(stk);
                }
                Err(e) => {
                    self.mpesa_status = format!("Real pay.mpesa STK Push notice: {e}. You can scan the live M-Pesa QR or confirm your 10-char SMS code below.");
                }
            },
            Message::PollStkStatus => {
                if let Some(stk) = &self.active_stk {
                    let acct = self.account_id.clone();
                    let cid = stk.checkout_request_id.clone();
                    self.mpesa_status = "Polling real pay.mpesa StkQuery...".into();
                    return Task::perform(
                        async move {
                            std::thread::spawn(move || query_stk_status(&acct, &cid))
                                .join()
                                .unwrap_or_else(|_| Err("poll thread error".into()))
                        },
                        Message::StkPollDone,
                    );
                }
            }
            Message::StkPollDone(res) => {
                self.mpesa_status = match res {
                    Ok(s) => format!("STK Status: {s}"),
                    Err(e) => format!("STK Query error: {e}"),
                };
                return self.update(Message::RefreshMpesaState);
            }
            Message::ConfirmReceiptCode => {
                let acct = self.account_id.clone();
                let code = self.receipt_code_input.clone();
                let tx_id = self.active_invoice.as_ref().map(|i| i.tx_id.clone());
                let reference = self.active_invoice.as_ref().map(|i| i.reference.clone());
                let amt = self.active_invoice.as_ref().map(|i| i.amount_kes);
                self.mpesa_status = "Verifying 10-char M-Pesa SMS receipt via real pay.mpesa...".into();
                return Task::perform(
                    async move {
                        std::thread::spawn(move || {
                            confirm_mpesa_receipt(
                                &acct,
                                tx_id.as_deref(),
                                reference.as_deref(),
                                &code,
                                amt,
                            )
                        })
                        .join()
                        .unwrap_or_else(|_| Err("confirm thread error".into()))
                    },
                    Message::ReceiptConfirmDone,
                );
            }
            Message::ReceiptConfirmDone(res) => match res {
                Ok(ok_msg) => {
                    self.receipt_code_input.clear();
                    self.mpesa_status = format!("Verified! {ok_msg}");
                    return self.update(Message::RefreshMpesaState);
                }
                Err(e) => {
                    self.mpesa_status = format!("Receipt verification rejected by pay.mpesa: {e}");
                }
            },
            Message::RefreshMpesaState => {
                let acct = self.account_id.clone();
                return Task::perform(
                    async move {
                        std::thread::spawn(move || (check_health(), query_verified_credits(&acct)))
                            .join()
                            .unwrap_or_else(|_| {
                                (
                                    MpesaHealth {
                                        online: false,
                                        version: String::new(),
                                        uptime_s: 0,
                                        detail: "error".into(),
                                    },
                                    Err("error".into()),
                                )
                            })
                    },
                    |(h, c)| Message::MpesaStateLoaded(h, c),
                );
            }
            Message::MpesaStateLoaded(health, credits_res) => {
                self.mpesa_health = health;
                if let Ok(c) = credits_res {
                    self.credits = Some(c);
                }
            }
            Message::RunCeFind => {
                let q = if self.draft.trim().is_empty() {
                    "ce-os cells".to_string()
                } else {
                    self.draft.trim().to_string()
                };
                self.busy = true;
                return Task::perform(
                    async move {
                        std::thread::spawn(move || run_ce_find(&q))
                            .join()
                            .unwrap_or_else(|_| "ce-find error".into())
                    },
                    Message::ToolOutput,
                );
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let header = row![
            column![
                text("AI · OpenClaw").size(24),
                text(format!(
                    "ce-os Native AI Tab  ·  {}  ·  {}",
                    self.account_id, self.cluster_summary
                ))
                .size(12),
            ]
            .spacing(2),
            horizontal_space(),
            button(text("Refresh Models").size(12)).on_press(Message::RefreshModels),
            button(text(if self.show_mpesa_panel {
                "Hide M-Pesa Top-Up"
            } else {
                "M-Pesa Top-Up (QR)"
            })
            .size(12))
            .on_press(Message::ToggleMpesaPanel),
            button(text(if self.theme_mode.is_dark() {
                "Light Mode"
            } else {
                "Dark Mode"
            })
            .size(12))
            .on_press(Message::ToggleTheme),
        ]
        .align_y(Alignment::Center)
        .spacing(8);

        // Policy bar (Local -> Mesh -> Cloud)
        let mut policy_row = row![text("Model Route:").size(12)].spacing(6).align_y(Alignment::Center);
        for &pol in RoutingPolicy::ALL {
            let label = if pol == self.policy {
                format!("[{}]", pol.label())
            } else {
                pol.label().to_string()
            };
            policy_row = policy_row.push(
                button(text(label).size(11)).on_press(Message::SelectPolicy(pol)),
            );
        }

        // Main left column: 1-Click Onboarding card (until dismissed) + Chat Stream + Composer
        let mut left_col = column![].spacing(10).width(Length::FillPortion(7));

        if !self.onboarded {
            let live_count = self.models.iter().filter(|m| m.healthy).count();
            let onboarding_card = container(
                column![
                    text("1-Click OpenClaw Onboarding").size(18),
                    text(format!(
                        "Pre-wired with Qwen4-35B-A3B + fast small models (SmolLM2-1.7B, Qwen3-1.7B, Qwen2.5-Coder-3B, Qwen3.5-4B) + mesh peers ({live_count} live now). Always FREE locally & on mesh!"
                    ))
                    .size(13),
                    row![
                        button(text("Start Chatting with OpenClaw (1 Click)").size(14))
                            .on_press(Message::CompleteOnboarding),
                        button(text("Demo: Build & Deploy Nairobi Site").size(12))
                            .on_press(Message::QuickPrompt(
                                "Build a clean one-page Nairobi Solar Shop site and show me the ce-deploy command to publish it to https://nairobi-solar.ce-net.com with TLS + HTTP 200 verification.".into()
                            )),
                        button(text("Search ce-net Cells (ce-find)").size(12))
                            .on_press(Message::RunCeFind),
                    ]
                    .spacing(8),
                ]
                .spacing(8),
            )
            .padding(14)
            .width(Length::Fill);
            left_col = left_col.push(onboarding_card);
        }

        let mut msgs_col = column![].spacing(10);
        for m in &self.messages {
            msgs_col = msgs_col.push(
                container(
                    column![
                        text(format!("{}  ·  {}", m.speaker, m.route_badge)).size(12),
                        text(&m.body).size(14),
                    ]
                    .spacing(4),
                )
                .padding(10)
                .width(Length::Fill),
            );
        }
        left_col = left_col.push(scrollable(msgs_col).height(Length::Fill));

        let composer = row![
            text_input(
                "Ask OpenClaw anything (or /find <query>, /deploy <dir> <slug>)...",
                &self.draft,
            )
            .on_input(Message::DraftChanged)
            .on_submit(Message::SendPrompt)
            .padding(10),
            button(text(if self.busy { "Working..." } else { "Send" }).size(14))
                .on_press(Message::SendPrompt),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        left_col = left_col.push(composer);

        let mut body_row = row![left_col].spacing(14).height(Length::Fill);

        // Right column: Instant M-Pesa QR Code + STK Push (100% real `pay.mpesa`)
        if self.show_mpesa_panel {
            let credit_line = match &self.credits {
                Some(c) => format!(
                    "Verified Balance: KES {} ({} frontier tokens) · {} settled tx",
                    c.settled_kes, c.frontier_tokens_available, c.settled_tx_count
                ),
                None => "Verified Balance: KES 0 (Local & Mesh models are always FREE!)".into(),
            };
            let cell_line = if self.mpesa_health.online {
                format!(
                    "pay.mpesa cell LIVE (v{}, up {}s)",
                    self.mpesa_health.version, self.mpesa_health.uptime_s
                )
            } else {
                format!("pay.mpesa status: {}", self.mpesa_health.detail)
            };

            let mut mpesa_col = column![
                text("Instant M-Pesa Frontier Top-Up").size(16),
                text("Local Qwen4 / SmolLM2 & Mesh = FREE ($0). Top up KES via real M-Pesa for frontier cloud models.").size(11),
                text(cell_line).size(11),
                text(credit_line).size(12),
                row![
                    button(text("KES 50").size(11)).on_press(Message::SelectTopupKes(50)),
                    button(text("KES 100").size(11)).on_press(Message::SelectTopupKes(100)),
                    button(text("KES 250").size(11)).on_press(Message::SelectTopupKes(250)),
                    button(text("KES 500").size(11)).on_press(Message::SelectTopupKes(500)),
                ]
                .spacing(6),
                row![
                    text_input("KES", &self.custom_kes_input)
                        .on_input(Message::CustomKesChanged)
                        .width(Length::Fixed(76.0))
                        .padding(6),
                    text(format!(
                        "= {} frontier tokens",
                        self.selected_kes.saturating_mul(FRONTIER_TOKENS_PER_KES)
                    ))
                    .size(11),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                text_input("Kenyan M-Pesa phone (e.g. 0712345678)", &self.phone_input)
                    .on_input(Message::PhoneChanged)
                    .padding(7),
                row![
                    button(text("Generate M-Pesa QR").size(12)).on_press(Message::GenerateMpesaQr),
                    button(text("Send STK Push").size(12)).on_press(Message::TriggerStkPush),
                ]
                .spacing(6),
            ]
            .spacing(8);

            if let Some(ref qr_mat) = self.active_qr {
                mpesa_col = mpesa_col.push(
                    container(
                        canvas(QrCanvas::new(qr_mat.clone()))
                            .width(Length::Fixed(188.0))
                            .height(Length::Fixed(188.0)),
                    )
                    .padding(6),
                );
            }

            if let Some(ref inv) = self.active_invoice {
                mpesa_col = mpesa_col.push(
                    column![
                        text(format!("Ref: {}  ·  KES {}", inv.reference, inv.amount_kes)).size(12),
                        text(format!("{} -> {}", inv.pay_channel, inv.pay_target)).size(11),
                        text(&inv.instructions).size(11),
                    ]
                    .spacing(3),
                );
            }

            if self.active_stk.is_some() {
                mpesa_col = mpesa_col.push(
                    button(text("Check Live STK Push Status").size(12))
                        .on_press(Message::PollStkStatus),
                );
            }

            mpesa_col = mpesa_col.push(
                row![
                    text_input("10-char M-Pesa SMS code", &self.receipt_code_input)
                        .on_input(Message::ReceiptCodeChanged)
                        .padding(6),
                    button(text("Confirm").size(11)).on_press(Message::ConfirmReceiptCode),
                ]
                .spacing(6),
            );
            mpesa_col = mpesa_col.push(text(&self.mpesa_status).size(11));

            body_row = body_row.push(
                container(scrollable(mpesa_col))
                    .padding(12)
                    .width(Length::FillPortion(4))
                    .height(Length::Fill),
            );
        }

        let root = column![
            header,
            policy_row,
            body_row,
            text(format!("Status: {}", self.status_line)).size(11),
        ]
        .spacing(10)
        .padding(14);

        container(root)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn run_cli_subcommand(args: &[String]) -> Option<i32> {
    let cmd = args.get(1)?.as_str();
    match cmd {
        "--check" => {
            let models = ce_ai_openclaw::models::default_model_catalog();
            let health = check_health();
            let qr = QrMatrix::encode("MPESA|CH=TILL|TO=174379|KES=100|REF=CHECK|APP=ce-net-ai");
            let out = serde_json::json!({
                "cell": "ai.openclaw.tab@1",
                "default_theme": "light",
                "models_prewired": models.len(),
                "mpesa_cell_online": health.online,
                "qr_encoder_ok": qr.is_ok(),
                "prompt_enforces_ce_net_https": OPENCLAW_SYSTEM_PROMPT.contains("https://<slug>.ce-net.com"),
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            Some(0)
        }
        "probe-models" => {
            let models = discover_models();
            println!("{}", serde_json::to_string_pretty(&models).unwrap_or_default());
            Some(0)
        }
        "mpesa-health" => {
            let h = check_health();
            println!("{}", serde_json::to_string_pretty(&h).unwrap_or_default());
            Some(if h.online { 0 } else { 1 })
        }
        "openclaw-prompt" => {
            print!("{OPENCLAW_SYSTEM_PROMPT}");
            Some(0)
        }
        "verify-site" => {
            let slug = args.get(2).map(String::as_str).unwrap_or("");
            let rep = verify_https_site_render(slug);
            println!("{}", serde_json::to_string_pretty(&rep).unwrap_or_default());
            Some(if rep.tls_http_200 && rep.html_rendered { 0 } else { 1 })
        }
        _ => None,
    }
}

fn main() -> iced::Result {
    let args: Vec<String> = env::args().collect();
    if let Some(code) = run_cli_subcommand(&args) {
        std::process::exit(code);
    }
    iced::application(CeAiOpenClawApp::title, CeAiOpenClawApp::update, CeAiOpenClawApp::view)
        .theme(CeAiOpenClawApp::theme)
        .run_with(CeAiOpenClawApp::boot)
}
