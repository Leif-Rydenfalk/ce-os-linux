//! `ce-os-windows.exe` — Native Rust Windows 10/11 Desktop App for `ce-net`.
//!
//! Features:
//! - Win11 Fluent Light-Theme default + `ce-net` Digital Twin (+ instant Light/Dark toggle & DWM sync).
//! - Always-on Bottom-Right System Tray (`Shell_NotifyIconW`) + Corner Island (live KES/USD earnings,
//!   smooth 100/75/50/25/Pause compute throttle slider, 1-click Stop, instant quick search).
//! - 5 Native Tabs: Ops, AI (OpenClaw + Local/Mesh/Cloud fallback + pay.mpesa QR), Comms (Kindly Markdown
//!   + Action Buttons), Mesh (ce://devices + LAN UDP / Bluetooth peers), App Store (winget open-source apps).
//! - Safe isolated Windows compute sharing (Win32 Job Objects / Docker Desktop / WSL2 hard CPU+RAM caps
//!   + default-deny egress).

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use ce_os_windows::ai_router::{
    default_catalog, load_openclaw_state, onboard_openclaw, send_prompt_with_fallback,
    ModelEndpoint, OpenClawState, RoutingPolicy,
};
use ce_os_windows::app_store::{
    curated_catalog, install_app_via_winget, refresh_installed_states, InstallState,
    WindowsAppEntry,
};
use ce_os_windows::comms::{
    append_message, load_thread, parse_markdown_blocks, send_comms_message, CommsAction,
    CommsMessage, MdBlock, Speaker,
};
use ce_os_windows::devices::{
    discover_mesh_peers, probe_local_device, register_device, DeviceRow, MeshPeer,
};
use ce_os_windows::identity::{now_unix, NodeIdentity};
use ce_os_windows::mpesa::{
    check_credit_status, create_qr_invoice, trigger_stk_push, MpesaCreditStatus, MpesaInvoice,
    FRONTIER_TOKENS_PER_KES,
};
use ce_os_windows::qr::{QrCanvas, QrMatrix};
use ce_os_windows::sandbox::{
    apply_sandbox_policy, probe_capabilities, render_default_deny_egress_ps,
    render_wslconfig_section, stop_all_compute_workers, IsolationBackend, SandboxCapabilities,
    SandboxPolicy, ThrottleLevel,
};
use ce_os_windows::telemetry::LiveTelemetry;
use ce_os_windows::theme::{
    badge_style, card_style, ce_net_home, home_dir, island_style, load_theme, save_theme,
    subtle_card_style, FluentColors, ThemeMode,
};
use ce_os_windows::win32_tray::{apply_win11_dwm_theme, ensure_tray_icon, remove_tray_icon};

use iced::widget::{
    button, canvas, column, container, horizontal_space, row, scrollable, slider, text, text_input,
    Column,
};
use iced::{Alignment, Element, Length, Size, Subscription, Task, Theme};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Ops,
    Ai,
    Comms,
    Mesh,
    AppStore,
}

impl Tab {
    fn from_str(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "ai" | "openclaw" => Tab::Ai,
            "comms" | "kindly" | "chat" => Tab::Comms,
            "mesh" | "devices" => Tab::Mesh,
            "apps" | "store" | "appstore" | "market" => Tab::AppStore,
            _ => Tab::Ops,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Tab::Ops => "Ops",
            Tab::Ai => "AI",
            Tab::Comms => "Comms",
            Tab::Mesh => "Mesh",
            Tab::AppStore => "App Store",
        }
    }
}

#[derive(Clone, Debug)]
enum Message {
    Tick,
    SelectTab(Tab),
    ToggleTheme,
    ToggleIslandExpanded,
    QuickSearchChanged(String),
    QuickSearchSubmit,

    // Sandbox & Throttle
    SliderChanged(f32),
    SetThrottle(ThrottleLevel),
    SelectBackend(IsolationBackend),
    StopComputeNow,

    // AI + OpenClaw + M-Pesa
    OnboardOpenClaw,
    SelectRoutingPolicy(RoutingPolicy),
    AiPromptChanged(String),
    SendAiPrompt,
    AiPromptCompleted(Result<ce_os_windows::ai_router::AiCompletion, String>),
    MpesaPhoneChanged(String),
    MpesaAmountChanged(String),
    SelectMpesaPreset(u64),
    GenerateMpesaQr,
    MpesaQrReady(Result<MpesaInvoice, String>),
    TriggerMpesaStk,
    MpesaStkReady(Result<String, String>),
    RefreshMpesaStatus,
    MpesaStatusReady(MpesaCreditStatus),

    // Comms (Kindly)
    CommsDraftChanged(String),
    SendComms,
    CommsSent(Result<(CommsMessage, String), String>),
    RunCommsAction(CommsAction),

    // Mesh
    RefreshMesh,
    MeshScanned(Vec<MeshPeer>),
    RegisterDeviceNow,
    DeviceRegistered(Result<String, String>),

    // App Store
    RefreshWinget,
    WingetRefreshed((bool, Vec<WindowsAppEntry>)),
    InstallApp(String),
    AppInstallFinished((String, Result<String, String>)),
}

struct CeOsWindowsApp {
    theme_mode: ThemeMode,
    dwm_synced: bool,
    active_tab: Tab,
    corner_island_only: bool,
    island_expanded: bool,
    quick_search: String,

    identity: NodeIdentity,
    local_device: DeviceRow,
    telemetry: LiveTelemetry,
    sandbox_caps: SandboxCapabilities,
    sandbox_policy: SandboxPolicy,

    // AI & OpenClaw & M-Pesa
    openclaw: Option<OpenClawState>,
    routing_policy: RoutingPolicy,
    model_catalog: Vec<ModelEndpoint>,
    ai_prompt: String,
    ai_reply: String,
    ai_route_note: String,
    mpesa_phone: String,
    mpesa_amount: String,
    mpesa_status: MpesaCreditStatus,
    mpesa_invoice: Option<MpesaInvoice>,
    mpesa_qr: Option<QrCanvas>,
    mpesa_banner: String,

    // Comms
    comms_messages: Vec<CommsMessage>,
    comms_draft: String,

    // Mesh
    mesh_peers: Vec<MeshPeer>,
    mesh_banner: String,

    // App Store
    app_catalog: Vec<WindowsAppEntry>,
    winget_available: bool,
    app_banner: String,

    // Global status banner
    status_banner: String,
}

impl Drop for CeOsWindowsApp {
    fn drop(&mut self) {
        remove_tray_icon();
    }
}

impl CeOsWindowsApp {
    fn boot(initial_tab: Tab, corner_island_only: bool) -> (Self, Task<Message>) {
        let ce_home = ce_net_home();
        let (identity, mut boot_banner) = match NodeIdentity::ensure_in(&ce_home) {
            Ok(id) => (
                id,
                "ce-os for Windows ready · Win11 Fluent Light-Theme · Zero OS wipe".to_string(),
            ),
            Err(first_err) => match NodeIdentity::recover_corrupt_key(&ce_home) {
                Ok((id, backup)) => {
                    let note = match backup {
                        Some(p) => format!(
                            "Quarantined corrupt key to {} and created fresh Ed25519 identity ({})",
                            p.display(),
                            id.node_id
                        ),
                        None => format!("Recovered Ed25519 identity ({})", id.node_id),
                    };
                    (id, note)
                }
                Err(rec_err) => {
                    let tmp = std::env::temp_dir().join("ce-os-win-fallback");
                    let id = NodeIdentity::ensure_in(&tmp).expect("fallback Ed25519 identity");
                    (
                        id,
                        format!("Identity warning ({first_err}; recovery: {rec_err}) — using temporary session key"),
                    )
                }
            },
        };
        if boot_banner.is_empty() {
            boot_banner = "ce-os for Windows ready".into();
        }

        let theme_mode = load_theme();

        let sandbox_caps = probe_capabilities();
        let telemetry = LiveTelemetry::sample(&ce_home, 50);
        let sandbox_policy = SandboxPolicy::load_in(&ce_home).unwrap_or_else(|| {
            SandboxPolicy::compute(
                sandbox_caps.recommended,
                ThrottleLevel::Balanced50,
                telemetry.ram_total_mb,
            )
        });

        let local_device = probe_local_device(&identity, telemetry.ram_total_mb, telemetry.battery.clone());
        let openclaw = load_openclaw_state(&ce_home);
        let comms_messages = load_thread(&ce_home, &identity.node_id);
        let app_catalog = curated_catalog();

        let tip = format!(
            "ce-os · {:.2} KES/hr · {}",
            telemetry.kes_per_hr,
            sandbox_policy.throttle.short_label()
        );
        let _ = ensure_tray_icon(&tip);

        let app = Self {
            theme_mode,
            dwm_synced: false,
            active_tab: initial_tab,
            corner_island_only,
            island_expanded: corner_island_only,
            quick_search: String::new(),
            identity,
            local_device,
            telemetry,
            sandbox_caps,
            sandbox_policy,
            openclaw,
            routing_policy: RoutingPolicy::AutoZeroFail,
            model_catalog: default_catalog(),
            ai_prompt: String::new(),
            ai_reply: "Ready. Local models (Ollama / Qwen4) and mesh peers are FREE ($0); Cloud API uses verified M-Pesa credit.".into(),
            ai_route_note: "Auto Zero-Fail: Local -> Mesh -> Cloud API".into(),
            mpesa_phone: String::new(),
            mpesa_amount: "100".into(),
            mpesa_status: MpesaCreditStatus {
                online: false,
                settled_kes: 0,
                frontier_tokens: 0,
                detail: "Click 'Check pay.mpesa' to query live WAL balance".into(),
            },
            mpesa_invoice: None,
            mpesa_qr: None,
            mpesa_banner: String::new(),
            comms_messages,
            comms_draft: String::new(),
            mesh_peers: Vec::new(),
            mesh_banner: "Click 'Scan LAN + Bluetooth' or 'Register in ce://devices'.".into(),
            app_catalog,
            winget_available: false,
            app_banner: "Curated open-source Windows apps installed cleanly via winget.".into(),
            status_banner: boot_banner,
        };

        (app, Task::none())
    }

    fn title(&self) -> String {
        if self.corner_island_only {
            format!(
                "ce-os Corner Island · {:.2} KES/hr",
                self.telemetry.kes_per_hr
            )
        } else {
            format!(
                "ce-os for Windows · {} · {}",
                self.active_tab.label(),
                self.identity.node_id
            )
        }
    }

    fn theme(&self) -> Theme {
        self.theme_mode.to_iced_theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        iced::time::every(Duration::from_secs(3)).map(|_| Message::Tick)
    }

    fn apply_throttle(&mut self, level: ThrottleLevel) {
        let ce_home = ce_net_home();
        let pol = SandboxPolicy::compute(
            self.sandbox_policy.backend,
            level,
            self.telemetry.ram_total_mb,
        );
        self.sandbox_policy = pol.clone();
        let cpus = self.local_device.cpu_cores.max(1);
        match apply_sandbox_policy(&ce_home, &pol, cpus) {
            Ok(msg) => self.status_banner = msg,
            Err(e) => self.status_banner = format!("Throttle warning: {e}"),
        }
        let tip = format!(
            "ce-os · {:.2} KES/hr · {}",
            self.telemetry.kes_per_hr,
            self.sandbox_policy.throttle.short_label()
        );
        let _ = ensure_tray_icon(&tip);
    }

    fn update(&mut self, msg: Message) -> Task<Message> {
        let ce_home = ce_net_home();
        match msg {
            Message::Tick => {
                if !self.dwm_synced {
                    apply_win11_dwm_theme(self.theme_mode.is_dark());
                    self.dwm_synced = true;
                }
                self.telemetry = LiveTelemetry::sample(&ce_home, self.sandbox_policy.throttle.pct());
                let tip = format!(
                    "ce-os · {:.2} KES/hr · {}",
                    self.telemetry.kes_per_hr,
                    self.sandbox_policy.throttle.short_label()
                );
                let _ = ensure_tray_icon(&tip);
            }
            Message::SelectTab(tab) => {
                self.active_tab = tab;
                self.corner_island_only = false;
            }
            Message::ToggleTheme => {
                self.theme_mode = self.theme_mode.toggled();
                let _ = save_theme(self.theme_mode);
                apply_win11_dwm_theme(self.theme_mode.is_dark());
                self.status_banner = format!(
                    "Theme switched to {}",
                    if self.theme_mode.is_dark() {
                        "Observatory Dark"
                    } else {
                        "Win11 Fluent Light"
                    }
                );
            }
            Message::ToggleIslandExpanded => {
                self.island_expanded = !self.island_expanded;
            }
            Message::QuickSearchChanged(q) => {
                self.quick_search = q;
            }
            Message::QuickSearchSubmit => {
                let q = self.quick_search.trim().to_ascii_lowercase();
                if q.is_empty() {
                    return Task::none();
                }
                if q.contains("mpesa") || q.contains("openclaw") || q.contains("ai") || q.contains("qwen") {
                    self.active_tab = Tab::Ai;
                } else if q.contains("mesh") || q.contains("device") || q.contains("bluetooth") || q.contains("peer") {
                    self.active_tab = Tab::Mesh;
                } else if q.contains("libre") || q.contains("gimp") || q.contains("vlc") || q.contains("krita") || q.contains("inkscape") || q.contains("vscodium") || q.contains("qbit") || q.contains("app") || q.contains("winget") {
                    self.active_tab = Tab::AppStore;
                } else if q.contains("ops") || q.contains("earn") || q.contains("sandbox") || q.contains("docker") {
                    self.active_tab = Tab::Ops;
                } else {
                    // Hand off to Kindly Comms
                    self.active_tab = Tab::Comms;
                    self.comms_draft = self.quick_search.clone();
                }
                self.status_banner = format!("Quick Search routed '{}' -> {} tab", self.quick_search, self.active_tab.label());
            }
            Message::SliderChanged(val) => {
                let lvl = ThrottleLevel::from_pct(val.round() as u32);
                if lvl != self.sandbox_policy.throttle {
                    self.apply_throttle(lvl);
                }
            }
            Message::SetThrottle(lvl) => {
                self.apply_throttle(lvl);
            }
            Message::SelectBackend(backend) => {
                self.sandbox_policy.backend = backend;
                self.apply_throttle(self.sandbox_policy.throttle);
            }
            Message::StopComputeNow => {
                self.sandbox_policy.throttle = ThrottleLevel::Paused0;
                self.sandbox_policy.cpu_cap_pct = 0;
                self.sandbox_policy.ram_cap_mb = 0;
                match stop_all_compute_workers(&ce_home) {
                    Ok(m) => self.status_banner = format!("STOPPED: {m}"),
                    Err(e) => self.status_banner = format!("Stop warning: {e}"),
                }
            }
            Message::OnboardOpenClaw => match onboard_openclaw(&home_dir(), &ce_home, &self.identity) {
                Ok(st) => {
                    self.status_banner = format!("OpenClaw onboarded -> {}", st.config_path);
                    self.openclaw = Some(st);
                }
                Err(e) => self.status_banner = format!("OpenClaw onboarding error: {e}"),
            },
            Message::SelectRoutingPolicy(pol) => {
                self.routing_policy = pol;
                self.ai_route_note = pol.label().to_string();
            }
            Message::AiPromptChanged(s) => self.ai_prompt = s,
            Message::SendAiPrompt => {
                let prompt = self.ai_prompt.clone();
                if prompt.trim().is_empty() {
                    self.ai_reply = "Enter a prompt first.".into();
                    return Task::none();
                }
                let policy = self.routing_policy;
                let peers = self.mesh_peers.clone();
                let ident = self.identity.clone();
                self.ai_route_note = "Routing prompt across Local -> Mesh -> Cloud...".into();
                self.ai_prompt.clear();
                return Task::perform(
                    async move { send_prompt_with_fallback(&prompt, policy, &peers, &ident) },
                    Message::AiPromptCompleted,
                );
            }
            Message::AiPromptCompleted(result) => match result {
                Ok(res) => {
                    self.ai_reply = res.reply;
                    self.ai_route_note = res.route_note;
                }
                Err(e) => {
                    self.ai_reply = e;
                    self.ai_route_note =
                        "Fallback exhausted — check Local Ollama, Mesh peers, or M-Pesa Cloud credit".into();
                }
            },
            Message::MpesaPhoneChanged(s) => self.mpesa_phone = s,
            Message::MpesaAmountChanged(s) => self.mpesa_amount = s,
            Message::SelectMpesaPreset(amt) => {
                self.mpesa_amount = amt.to_string();
            }
            Message::GenerateMpesaQr => {
                let amt: u64 = self.mpesa_amount.trim().parse().unwrap_or(0);
                let phone_opt = if self.mpesa_phone.trim().is_empty() {
                    None
                } else {
                    Some(self.mpesa_phone.clone())
                };
                let acct = self.identity.node_id.clone();
                self.mpesa_banner = "Requesting live invoice from pay.mpesa...".into();
                return Task::perform(
                    async move { create_qr_invoice(&acct, phone_opt.as_deref(), amt) },
                    Message::MpesaQrReady,
                );
            }
            Message::MpesaQrReady(res) => match res {
                Ok(inv) => {
                    self.mpesa_qr = QrMatrix::encode(&inv.qr_payload).ok().map(QrCanvas::new);
                    self.mpesa_banner = format!(
                        "Live pay.mpesa invoice {} created (KES {} = {} frontier tokens)",
                        inv.reference,
                        inv.amount_kes,
                        inv.amount_kes.saturating_mul(FRONTIER_TOKENS_PER_KES)
                    );
                    self.mpesa_invoice = Some(inv);
                }
                Err(e) => {
                    self.mpesa_banner = format!("pay.mpesa: {e}");
                }
            },
            Message::TriggerMpesaStk => {
                let amt: u64 = self.mpesa_amount.trim().parse().unwrap_or(0);
                let acct = self.identity.node_id.clone();
                let phone = self.mpesa_phone.clone();
                self.mpesa_banner = "Sending M-Pesa STK Push via pay.mpesa...".into();
                return Task::perform(
                    async move { trigger_stk_push(&acct, &phone, amt) },
                    Message::MpesaStkReady,
                );
            }
            Message::MpesaStkReady(res) => match res {
                Ok(m) => self.mpesa_banner = m,
                Err(e) => self.mpesa_banner = format!("STK Push: {e}"),
            },
            Message::RefreshMpesaStatus => {
                let acct = self.identity.node_id.clone();
                self.mpesa_banner = "Checking pay.mpesa WAL balance...".into();
                return Task::perform(
                    async move { check_credit_status(&acct) },
                    Message::MpesaStatusReady,
                );
            }
            Message::MpesaStatusReady(st) => {
                self.mpesa_banner = st.detail.clone();
                self.mpesa_status = st;
            }
            Message::CommsDraftChanged(s) => self.comms_draft = s,
            Message::SendComms => {
                let text_body = self.comms_draft.clone();
                if text_body.trim().is_empty() {
                    return Task::none();
                }
                let ident = self.identity.clone();
                self.comms_draft.clear();
                self.status_banner = "Sending Ed25519-signed ce://comms message...".into();
                return Task::perform(
                    async move {
                        send_comms_message(&ce_home, &ident, "#kindly", &text_body, true)
                            .map(|m| (m, text_body))
                    },
                    Message::CommsSent,
                );
            }
            Message::CommsSent(res) => match res {
                Ok((sent, text_body)) => {
                    self.comms_messages.push(sent);
                    let lower = text_body.to_ascii_lowercase();
                    if lower.contains("help") || lower.contains("earn") || lower.contains("status") {
                        let reply = CommsMessage {
                            id: format!("kindly-{}", now_unix()),
                            channel: "#kindly".into(),
                            speaker: Speaker::Kindly,
                            markdown: format!(
                                "### Live Node Snapshot (`{}`)\n\
                                 - **Throttle:** `{}` ({}% CPU cap, {} MB RAM cap)\n\
                                 - **Sandbox:** `{}` (default-deny egress active)\n\
                                 - **Earnings:** `{:.2} KES/hr` (`{:.2} KES` today)",
                                self.identity.node_id,
                                self.sandbox_policy.throttle.label(),
                                self.sandbox_policy.cpu_cap_pct,
                                self.sandbox_policy.ram_cap_mb,
                                self.sandbox_policy.backend.label(),
                                self.telemetry.kes_per_hr,
                                self.telemetry.today_kes
                            ),
                            actions: vec![
                                ce_os_windows::comms::ActionButton {
                                    label: "Pause Compute".into(),
                                    action: CommsAction::StopCompute,
                                },
                                ce_os_windows::comms::ActionButton {
                                    label: "Open Ops".into(),
                                    action: CommsAction::OpenTab("ops".into()),
                                },
                            ],
                            ts_unix: now_unix(),
                            synced_mesh: false,
                        };
                        let _ = append_message(&ce_home, &reply);
                        self.comms_messages.push(reply);
                    }
                    self.status_banner = "Message recorded in Kindly comms".into();
                }
                Err(e) => self.status_banner = format!("Comms: {e}"),
            },
            Message::RunCommsAction(act) => match act {
                CommsAction::OpenTab(t) => self.active_tab = Tab::from_str(&t),
                CommsAction::SetThrottle(lvl) => self.apply_throttle(lvl),
                CommsAction::StopCompute => return self.update(Message::StopComputeNow),
                CommsAction::InstallWingetApp(id) => {
                    self.active_tab = Tab::AppStore;
                    return self.update(Message::InstallApp(id));
                }
                CommsAction::TriggerMpesaTopup(amt) => {
                    self.active_tab = Tab::Ai;
                    self.mpesa_amount = amt.to_string();
                    return self.update(Message::GenerateMpesaQr);
                }
                CommsAction::RefreshMesh => {
                    self.active_tab = Tab::Mesh;
                    return self.update(Message::RefreshMesh);
                }
                CommsAction::OnboardOpenClaw => {
                    self.active_tab = Tab::Ai;
                    return self.update(Message::OnboardOpenClaw);
                }
            },
            Message::RefreshMesh => {
                self.mesh_banner = "Scanning LAN UDP 239.255.77.77:5359 & Bluetooth peers...".into();
                return Task::perform(
                    async move { discover_mesh_peers(&ce_home, 350) },
                    Message::MeshScanned,
                );
            }
            Message::MeshScanned(peers) => {
                self.mesh_banner = format!(
                    "Discovered {} real peer(s) across LAN UDP & Bluetooth",
                    peers.len()
                );
                self.mesh_peers = peers;
            }
            Message::RegisterDeviceNow => {
                self.local_device = probe_local_device(
                    &self.identity,
                    self.telemetry.ram_total_mb,
                    self.telemetry.battery.clone(),
                );
                let ident = self.identity.clone();
                let dev = self.local_device.clone();
                self.mesh_banner = "Registering Ed25519-signed device in ce://devices...".into();
                return Task::perform(
                    async move { register_device(&ce_home, &ident, dev, true).map(|r| r.status_note) },
                    Message::DeviceRegistered,
                );
            }
            Message::DeviceRegistered(res) => match res {
                Ok(note) => self.mesh_banner = note,
                Err(e) => self.mesh_banner = format!("Registration error: {e}"),
            },
            Message::RefreshWinget => {
                let mut cat = self.app_catalog.clone();
                self.app_banner = "Querying winget installed packages...".into();
                return Task::perform(
                    async move {
                        let ok = refresh_installed_states(&mut cat);
                        (ok, cat)
                    },
                    Message::WingetRefreshed,
                );
            }
            Message::WingetRefreshed((ok, cat)) => {
                self.winget_available = ok;
                self.app_catalog = cat;
                self.app_banner = if ok {
                    "winget detected — live installed status refreshed.".into()
                } else {
                    "winget not found on PATH (available natively on Windows 10/11 via App Installer).".into()
                };
            }
            Message::InstallApp(winget_id) => {
                if let Some(a) = self.app_catalog.iter_mut().find(|x| x.winget_id == winget_id) {
                    a.state = InstallState::Installing;
                }
                self.app_banner = format!("Installing {winget_id} silently via winget...");
                let id_for_task = winget_id.clone();
                return Task::perform(
                    async move {
                        let res = install_app_via_winget(&id_for_task);
                        (id_for_task, res)
                    },
                    Message::AppInstallFinished,
                );
            }
            Message::AppInstallFinished((winget_id, res)) => match res {
                Ok(ok_msg) => {
                    if let Some(a) = self.app_catalog.iter_mut().find(|x| x.winget_id == winget_id) {
                        a.state = InstallState::Installed;
                    }
                    self.app_banner = ok_msg;
                }
                Err(err_msg) => {
                    if let Some(a) = self.app_catalog.iter_mut().find(|x| x.winget_id == winget_id) {
                        a.state = InstallState::Failed(err_msg.clone());
                    }
                    self.app_banner = err_msg;
                }
            },
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let c = FluentColors::for_mode(self.theme_mode);
        let mode = self.theme_mode;

        if self.corner_island_only {
            return container(self.view_corner_island())
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(12)
                .into();
        }

        // Top Win11 Fluent Header Bar
        let nav_tabs = row![
            self.tab_button(Tab::Ops),
            self.tab_button(Tab::Ai),
            self.tab_button(Tab::Comms),
            self.tab_button(Tab::Mesh),
            self.tab_button(Tab::AppStore),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let header = container(
            row![
                column![
                    text("ce-os for Windows").size(20),
                    text(format!(
                        "ce-net Digital Twin · {} · {}",
                        self.identity.node_id, self.local_device.name
                    ))
                    .size(12)
                    .color(c.muted),
                ]
                .spacing(2),
                horizontal_space(),
                nav_tabs,
                horizontal_space(),
                button(text(if mode.is_dark() { "Light Mode" } else { "Dark Mode" }).size(12))
                    .on_press(Message::ToggleTheme)
                    .padding([6, 12]),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([12, 18])
        .width(Length::Fill)
        .style(move |_| card_style(mode));

        let main_tab: Element<'_, Message> = match self.active_tab {
            Tab::Ops => self.view_ops(),
            Tab::Ai => self.view_ai(),
            Tab::Comms => self.view_comms(),
            Tab::Mesh => self.view_mesh(),
            Tab::AppStore => self.view_app_store(),
        };

        // Bottom strip: status on the left + Always-On Bottom-Right Corner Island docked cleanly on right!
        let footer = row![
            container(
                column![
                    text(&self.status_banner).size(12).color(c.muted),
                    text(format!(
                        "CPU {:.0}% · RAM {}/{} MB · Sandbox: {} (default-deny egress)",
                        self.telemetry.cpu_pct,
                        self.telemetry.ram_used_mb,
                        self.telemetry.ram_total_mb,
                        self.sandbox_policy.backend.label()
                    ))
                    .size(11)
                    .color(c.muted),
                ]
                .spacing(3)
            )
            .width(Length::Fill)
            .padding([8, 12])
            .style(move |_| subtle_card_style(mode)),
            self.view_corner_island(),
        ]
        .spacing(12)
        .align_y(Alignment::End)
        .width(Length::Fill);

        container(
            column![
                header,
                scrollable(container(main_tab).padding([4, 2]).width(Length::Fill))
                    .height(Length::Fill),
                footer,
            ]
            .spacing(12)
            .padding(14),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn tab_button(&self, tab: Tab) -> Element<'_, Message> {
        let active = self.active_tab == tab;
        let label = if active {
            format!("[ {} ]", tab.label())
        } else {
            tab.label().to_string()
        };
        button(text(label).size(13))
            .on_press(Message::SelectTab(tab))
            .padding([6, 12])
            .into()
    }

    fn view_corner_island(&self) -> Element<'_, Message> {
        let c = FluentColors::for_mode(self.theme_mode);
        let mode = self.theme_mode;
        let heavy = self.telemetry.heavy_compute;

        let pill_header = row![
            container(
                text(if heavy { "HEAVY COMPUTE" } else { "CORNER ISLAND" })
                    .size(10)
            )
            .padding([3, 8])
            .style(move |_| {
                if heavy {
                    badge_style(c.accent_soft, c.accent)
                } else {
                    badge_style(c.success_soft, c.success)
                }
            }),
            text(format!(
                "KES {:.2}/hr · ${:.2}/hr",
                self.telemetry.kes_per_hr, self.telemetry.usd_per_hr
            ))
            .size(13)
            .color(c.success),
            horizontal_space(),
            button(text(if self.island_expanded { "Compact" } else { "Controls" }).size(11))
                .on_press(Message::ToggleIslandExpanded)
                .padding([4, 8]),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let quick_controls = row![
            button(text("100%").size(11)).on_press(Message::SetThrottle(ThrottleLevel::Max100)).padding([4, 7]),
            button(text("75%").size(11)).on_press(Message::SetThrottle(ThrottleLevel::High75)).padding([4, 7]),
            button(text("50%").size(11)).on_press(Message::SetThrottle(ThrottleLevel::Balanced50)).padding([4, 7]),
            button(text("25%").size(11)).on_press(Message::SetThrottle(ThrottleLevel::Quiet25)).padding([4, 7]),
            button(text("Pause").size(11)).on_press(Message::SetThrottle(ThrottleLevel::Paused0)).padding([4, 7]),
            button(text("Stop").size(11)).on_press(Message::StopComputeNow).padding([4, 9]),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        let mut col = column![pill_header].spacing(8);

        if self.island_expanded {
            let pct_val = self.sandbox_policy.throttle.pct() as f32;
            col = col
                .push(
                    row![
                        text(format!(
                            "Today: KES {:.2} · Projected: KES {:.0}/mo",
                            self.telemetry.today_kes, self.telemetry.monthly_proj_kes
                        ))
                        .size(11)
                        .color(c.muted),
                    ]
                )
                .push(
                    row![
                        text(format!("Throttle: {}", self.sandbox_policy.throttle.label())).size(12),
                        horizontal_space(),
                        text(format!(
                            "Cap: {}% CPU / {} MB RAM",
                            self.sandbox_policy.cpu_cap_pct, self.sandbox_policy.ram_cap_mb
                        ))
                        .size(11)
                        .color(c.muted),
                    ]
                )
                .push(slider(0.0..=100.0, pct_val, Message::SliderChanged).step(25.0_f32))
                .push(quick_controls)
                .push(
                    row![
                        text_input("Quick search (apps, mesh, M-Pesa, Ask Kindly)...", &self.quick_search)
                            .on_input(Message::QuickSearchChanged)
                            .on_submit(Message::QuickSearchSubmit)
                            .size(12)
                            .padding(6),
                        button(text("Go").size(12))
                            .on_press(Message::QuickSearchSubmit)
                            .padding([6, 10]),
                    ]
                    .spacing(6),
                );
        } else {
            col = col.push(quick_controls);
        }

        container(col)
            .width(Length::Fixed(if self.island_expanded { 460.0 } else { 370.0 }))
            .padding(12)
            .style(move |_| island_style(mode, heavy))
            .into()
    }

    fn view_ops(&self) -> Element<'_, Message> {
        let c = FluentColors::for_mode(self.theme_mode);
        let mode = self.theme_mode;

        let earn_card = container(
            column![
                text("Fleet & M-Pesa Earnings").size(17),
                row![
                    column![
                        text("Live Rate").size(11).color(c.muted),
                        text(format!("KES {:.2} / hr", self.telemetry.kes_per_hr))
                            .size(22)
                            .color(c.success),
                        text(format!("USD ${:.3} / hr", self.telemetry.usd_per_hr))
                            .size(12)
                            .color(c.muted),
                    ]
                    .width(Length::Fill),
                    column![
                        text("Today Verified").size(11).color(c.muted),
                        text(format!("KES {:.2}", self.telemetry.today_kes)).size(22),
                        text(if self.telemetry.ledger_present {
                            "Source: ~/.ce-net/economy/earnings.json"
                        } else {
                            "Idle · Zero earnings until sandbox job settles"
                        })
                        .size(11)
                        .color(c.muted),
                    ]
                    .width(Length::Fill),
                    column![
                        text("Active Workload").size(11).color(c.muted),
                        text(&self.telemetry.active_job).size(14),
                        text(format!(
                            "Host: {} cores · {} MB RAM · Battery: {}",
                            self.local_device.cpu_cores,
                            self.telemetry.ram_total_mb,
                            self.telemetry
                                .battery
                                .as_ref()
                                .map(|b| format!("{}%{}", b.pct, if b.charging { " (AC)" } else { "" }))
                                .unwrap_or_else(|| "Desktop/AC".into())
                        ))
                        .size(11)
                        .color(c.muted),
                    ]
                    .width(Length::Fill),
                ]
                .spacing(14),
            ]
            .spacing(10),
        )
        .padding(16)
        .width(Length::Fill)
        .style(move |_| card_style(mode));

        let fw_cmd = render_default_deny_egress_ps(r"%LOCALAPPDATA%\ce-os\bin\ce-worker.exe");
        let wsl_cfg = render_wslconfig_section(&self.sandbox_policy, self.local_device.cpu_cores);

        let sandbox_card = container(
            column![
                text("Safe Isolated Compute Sharing (Windows 10/11)").size(17),
                text("Protects your Windows laptop with hard CPU+RAM kernel caps, UI/clipboard isolation, and default-deny outbound networking so laptops in Kenya can earn M-Pesa payouts safely.")
                    .size(12)
                    .color(c.muted),
                row![
                    button(text(format!(
                        "{}Native Windows Job Object",
                        if self.sandbox_policy.backend == IsolationBackend::WindowsJobObject { "[*] " } else { "" }
                    )).size(12))
                    .on_press(Message::SelectBackend(IsolationBackend::WindowsJobObject))
                    .padding([7, 12]),
                    button(text(format!(
                        "{}Docker Desktop (--network=none){}",
                        if self.sandbox_policy.backend == IsolationBackend::DockerDesktop { "[*] " } else { "" },
                        if self.sandbox_caps.docker_desktop_ready { " [Ready]" } else { "" }
                    )).size(12))
                    .on_press(Message::SelectBackend(IsolationBackend::DockerDesktop))
                    .padding([7, 12]),
                    button(text(format!(
                        "{}WSL2 Sandbox{}",
                        if self.sandbox_policy.backend == IsolationBackend::Wsl2 { "[*] " } else { "" },
                        if self.sandbox_caps.wsl2_ready { " [Ready]" } else { "" }
                    )).size(12))
                    .on_press(Message::SelectBackend(IsolationBackend::Wsl2))
                    .padding([7, 12]),
                ]
                .spacing(8),
                container(
                    column![
                        text(format!(
                            "Active Cap: {} · Hard CPU: {}% · Hard RAM: {} MB · Default-Deny Egress: ON · Clipboard/Desktop Isolation: ON",
                            self.sandbox_policy.throttle.label(),
                            self.sandbox_policy.cpu_cap_pct,
                            self.sandbox_policy.ram_cap_mb
                        ))
                        .size(12),
                        text(format!("Defender Egress Block Rule: {fw_cmd}")).size(11).color(c.muted),
                        text(format!("WSL2 .wslconfig cap:\n{wsl_cfg}")).size(11).color(c.muted),
                    ]
                    .spacing(6)
                )
                .padding(10)
                .width(Length::Fill)
                .style(move |_| subtle_card_style(mode)),
                row![
                    button(text("100% Max Earn").size(12)).on_press(Message::SetThrottle(ThrottleLevel::Max100)).padding([6, 10]),
                    button(text("75% High").size(12)).on_press(Message::SetThrottle(ThrottleLevel::High75)).padding([6, 10]),
                    button(text("50% Balanced").size(12)).on_press(Message::SetThrottle(ThrottleLevel::Balanced50)).padding([6, 10]),
                    button(text("25% Quiet").size(12)).on_press(Message::SetThrottle(ThrottleLevel::Quiet25)).padding([6, 10]),
                    button(text("Pause").size(12)).on_press(Message::SetThrottle(ThrottleLevel::Paused0)).padding([6, 10]),
                    horizontal_space(),
                    button(text("1-Click Stop Heavy Task").size(12)).on_press(Message::StopComputeNow).padding([6, 14]),
                ]
                .spacing(8),
            ]
            .spacing(10),
        )
        .padding(16)
        .width(Length::Fill)
        .style(move |_| card_style(mode));

        column![earn_card, sandbox_card].spacing(12).into()
    }

    fn view_ai(&self) -> Element<'_, Message> {
        let c = FluentColors::for_mode(self.theme_mode);
        let mode = self.theme_mode;

        let openclaw_card = container(
            row![
                column![
                    text("OpenClaw + Zero-Fail 3-Tier AI Router").size(16),
                    text(match &self.openclaw {
                        Some(st) => format!("Onboarded ({}) -> {}", st.node_id, st.config_path),
                        None => "1-click onboarding wires Local (Ollama/Qwen4) -> Mesh (ce://llm/auto) -> Cloud API with zero manual tokens.".into(),
                    })
                    .size(12)
                    .color(c.muted),
                ]
                .spacing(4)
                .width(Length::Fill),
                button(text(if self.openclaw.is_some() { "Re-Sync OpenClaw" } else { "1-Click Onboard OpenClaw" }).size(12))
                    .on_press(Message::OnboardOpenClaw)
                    .padding([8, 14]),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding(14)
        .width(Length::Fill)
        .style(move |_| card_style(mode));

        let mut policy_row = row![].spacing(6);
        for &p in RoutingPolicy::ALL {
            let lbl = if p == self.routing_policy {
                format!("[*] {}", p.label())
            } else {
                p.label().to_string()
            };
            policy_row = policy_row.push(
                button(text(lbl).size(11))
                    .on_press(Message::SelectRoutingPolicy(p))
                    .padding([5, 9]),
            );
        }

        let mut catalog_col = Column::new().spacing(4);
        for m in &self.model_catalog {
            catalog_col = catalog_col.push(
                text(format!("• {} — {} ({})", m.display_name, m.tier.label(), m.cost_note))
                    .size(11)
                    .color(c.muted),
            );
        }

        let chat_card = container(
            column![
                text("Ask AI (Local -> Mesh -> Cloud Zero-Fail Fallback)").size(16),
                policy_row,
                catalog_col,
                row![
                    text_input("Ask OpenClaw / Kindly anything...", &self.ai_prompt)
                        .on_input(Message::AiPromptChanged)
                        .on_submit(Message::SendAiPrompt)
                        .padding(8),
                    button(text("Send").size(13))
                        .on_press(Message::SendAiPrompt)
                        .padding([8, 16]),
                ]
                .spacing(8),
                container(
                    column![
                        text(&self.ai_route_note).size(11).color(c.accent),
                        text(&self.ai_reply).size(13),
                    ]
                    .spacing(6)
                )
                .padding(12)
                .width(Length::Fill)
                .style(move |_| subtle_card_style(mode)),
            ]
            .spacing(10),
        )
        .padding(14)
        .width(Length::FillPortion(3))
        .style(move |_| card_style(mode));

        let mut mpesa_col = column![
            text("Instant M-Pesa QR Top-Up (pay.mpesa)").size(16),
            text(format!(
                "Verified Balance: KES {} ({} frontier tokens) · 1 KES = {} tokens",
                self.mpesa_status.settled_kes,
                self.mpesa_status.frontier_tokens,
                FRONTIER_TOKENS_PER_KES
            ))
            .size(12)
            .color(c.success),
            row![
                button(text("KES 50").size(11)).on_press(Message::SelectMpesaPreset(50)).padding([5, 9]),
                button(text("KES 100").size(11)).on_press(Message::SelectMpesaPreset(100)).padding([5, 9]),
                button(text("KES 250").size(11)).on_press(Message::SelectMpesaPreset(250)).padding([5, 9]),
                button(text("KES 500").size(11)).on_press(Message::SelectMpesaPreset(500)).padding([5, 9]),
            ]
            .spacing(6),
            text_input("M-Pesa Phone (0712345678 or +254...)", &self.mpesa_phone)
                .on_input(Message::MpesaPhoneChanged)
                .padding(7),
            text_input("Amount in KES", &self.mpesa_amount)
                .on_input(Message::MpesaAmountChanged)
                .padding(7),
            row![
                button(text("Generate M-Pesa QR").size(12))
                    .on_press(Message::GenerateMpesaQr)
                    .padding([7, 11]),
                button(text("Send STK Push").size(12))
                    .on_press(Message::TriggerMpesaStk)
                    .padding([7, 11]),
                button(text("Check pay.mpesa").size(12))
                    .on_press(Message::RefreshMpesaStatus)
                    .padding([7, 11]),
            ]
            .spacing(6),
        ]
        .spacing(8);

        if !self.mpesa_banner.is_empty() {
            mpesa_col = mpesa_col.push(text(&self.mpesa_banner).size(11).color(c.muted));
        }

        if let Some(ref qr) = self.mpesa_qr {
            mpesa_col = mpesa_col.push(
                container(canvas(qr).width(Length::Fixed(180.0)).height(Length::Fixed(180.0)))
                    .padding(6)
                    .style(move |_| subtle_card_style(mode)),
            );
        }
        if let Some(ref inv) = self.mpesa_invoice {
            mpesa_col = mpesa_col.push(
                text(format!(
                    "Ref: {} · {} {} · {}",
                    inv.reference, inv.pay_channel, inv.pay_target, inv.instructions
                ))
                .size(11)
                .color(c.muted),
            );
        }

        let mpesa_card = container(mpesa_col)
            .padding(14)
            .width(Length::FillPortion(2))
            .style(move |_| card_style(mode));

        column![openclaw_card, row![chat_card, mpesa_card].spacing(12)]
            .spacing(12)
            .into()
    }

    fn view_comms(&self) -> Element<'_, Message> {
        let c = FluentColors::for_mode(self.theme_mode);
        let mode = self.theme_mode;

        let mut thread = Column::new().spacing(10);
        for msg in &self.comms_messages {
            let mut body = Column::new().spacing(5);
            let speaker_color = match msg.speaker {
                Speaker::Kindly => c.accent,
                Speaker::Owner => c.success,
                Speaker::MeshPeer(_) => c.muted,
            };
            body = body.push(
                row![
                    text(msg.speaker.label()).size(12).color(speaker_color),
                    horizontal_space(),
                    text(format!(
                        "{} · {}",
                        msg.channel,
                        if msg.synced_mesh { "ce://comms synced" } else { "local WAL" }
                    ))
                    .size(11)
                    .color(c.muted),
                ]
            );

            for blk in parse_markdown_blocks(&msg.markdown) {
                match blk {
                    MdBlock::Heading(h) => body = body.push(text(h).size(16)),
                    MdBlock::Bullet(b) => body = body.push(text(format!("• {b}")).size(13)),
                    MdBlock::Quote(q) => body = body.push(text(format!("│ {q}")).size(12).color(c.muted)),
                    MdBlock::CodeBlock(code) => {
                        body = body.push(
                            container(text(code).size(12))
                                .padding(8)
                                .width(Length::Fill)
                                .style(move |_| subtle_card_style(mode)),
                        );
                    }
                    MdBlock::Paragraph(p) => body = body.push(text(p).size(13)),
                }
            }

            if !msg.actions.is_empty() {
                let mut act_row = row![].spacing(6);
                for btn in &msg.actions {
                    act_row = act_row.push(
                        button(text(&btn.label).size(12))
                            .on_press(Message::RunCommsAction(btn.action.clone()))
                            .padding([6, 10]),
                    );
                }
                body = body.push(act_row);
            }

            thread = thread.push(
                container(body)
                    .padding(14)
                    .width(Length::Fill)
                    .style(move |_| card_style(mode)),
            );
        }

        let composer = container(
            row![
                text_input("Message Kindly or #general (auto Ed25519 auth, zero tokens)...", &self.comms_draft)
                    .on_input(Message::CommsDraftChanged)
                    .on_submit(Message::SendComms)
                    .padding(8),
                button(text("Send").size(13))
                    .on_press(Message::SendComms)
                    .padding([8, 16]),
            ]
            .spacing(8),
        )
        .padding(12)
        .width(Length::Fill)
        .style(move |_| card_style(mode));

        column![thread, composer].spacing(12).into()
    }

    fn view_mesh(&self) -> Element<'_, Message> {
        let c = FluentColors::for_mode(self.theme_mode);
        let mode = self.theme_mode;

        let self_card = container(
            column![
                row![
                    text("This Windows Node (ce://devices)").size(17),
                    horizontal_space(),
                    button(text("Register / Sync ce://devices").size(12))
                        .on_press(Message::RegisterDeviceNow)
                        .padding([7, 12]),
                    button(text("Scan LAN + Bluetooth").size(12))
                        .on_press(Message::RefreshMesh)
                        .padding([7, 12]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                text(format!(
                    "Node ID: {} · Name: {} · Class: {} · OS/Arch: {}/{}",
                    self.local_device.device_id,
                    self.local_device.name,
                    self.local_device.class,
                    self.local_device.os,
                    self.local_device.arch
                ))
                .size(13),
                text(format!(
                    "Ed25519 PubKey: {}… · Detected CLIs: {}",
                    &self.identity.public_key_hex[..24.min(self.identity.public_key_hex.len())],
                    if self.local_device.clis.is_empty() {
                        "none on PATH".into()
                    } else {
                        self.local_device.clis.join(", ")
                    }
                ))
                .size(11)
                .color(c.muted),
                text(&self.mesh_banner).size(12).color(c.accent),
            ]
            .spacing(8),
        )
        .padding(16)
        .width(Length::Fill)
        .style(move |_| card_style(mode));

        let mut peers_col = Column::new().spacing(8);
        peers_col = peers_col.push(text("Discovered LAN UDP & Bluetooth Peers").size(16));
        if self.mesh_peers.is_empty() {
            peers_col = peers_col.push(
                text("No peers discovered yet. Click 'Scan LAN + Bluetooth' to probe UDP multicast 239.255.77.77:5359 and Windows Bluetooth devices.")
                    .size(12)
                    .color(c.muted),
            );
        } else {
            for p in &self.mesh_peers {
                peers_col = peers_col.push(
                    container(
                        row![
                            column![
                                text(&p.name).size(14),
                                text(format!("{} · {} · {}", p.transport, p.address, p.os))
                                    .size(11)
                                    .color(c.muted),
                            ],
                            horizontal_space(),
                            text(if p.online { "ONLINE" } else { "CACHED" })
                                .size(11)
                                .color(if p.online { c.success } else { c.muted }),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .padding(10)
                    .width(Length::Fill)
                    .style(move |_| subtle_card_style(mode)),
                );
            }
        }

        let peers_card = container(peers_col)
            .padding(16)
            .width(Length::Fill)
            .style(move |_| card_style(mode));

        column![self_card, peers_card].spacing(12).into()
    }

    fn view_app_store(&self) -> Element<'_, Message> {
        let c = FluentColors::for_mode(self.theme_mode);
        let mode = self.theme_mode;

        let header = container(
            row![
                column![
                    text("Open-Source Windows App Store (winget + ce-net Catalog)").size(17),
                    text(&self.app_banner).size(12).color(c.muted),
                ]
                .spacing(4),
                horizontal_space(),
                button(text("Refresh winget Status").size(12))
                    .on_press(Message::RefreshWinget)
                    .padding([7, 12]),
            ]
            .align_y(Alignment::Center),
        )
        .padding(14)
        .width(Length::Fill)
        .style(move |_| card_style(mode));

        let mut list = Column::new().spacing(10);
        for app in &self.app_catalog {
            let (status_txt, btn_txt) = match &app.state {
                InstallState::Installed => ("Installed", "Reinstall"),
                InstallState::Installing => ("Installing...", "Installing"),
                InstallState::Failed(_) => ("Install error", "Retry winget"),
                InstallState::NotInstalled | InstallState::Unknown => ("Ready", "Install via winget"),
            };
            list = list.push(
                container(
                    row![
                        column![
                            row![
                                text(&app.name).size(15),
                                text(format!("  ·  {}  ·  {}", app.category, app.license))
                                    .size(11)
                                    .color(c.muted),
                            ],
                            text(&app.summary).size(12).color(c.muted),
                            text(format!("winget ID: {} · URI: {}", app.winget_id, app.ce_uri))
                                .size(11)
                                .color(c.accent),
                        ]
                        .spacing(3)
                        .width(Length::Fill),
                        column![
                            text(status_txt).size(11).color(c.success),
                            button(text(btn_txt).size(12))
                                .on_press(Message::InstallApp(app.winget_id.clone()))
                                .padding([7, 12]),
                        ]
                        .spacing(4)
                        .align_x(Alignment::End),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding(14)
                .width(Length::Fill)
                .style(move |_| card_style(mode)),
            );
        }

        column![header, list].spacing(12).into()
    }
}

fn main() -> iced::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut initial_tab = Tab::Ops;
    let mut corner_island_only = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" | "-V" => {
                println!("ce-os-windows {}", ce_os_windows::VERSION);
                return Ok(());
            }
            "--self-check" => {
                let ce_home = ce_net_home();
                let ident = NodeIdentity::ensure_in(&ce_home).expect("Ed25519 identity");
                let tel = LiveTelemetry::sample(&ce_home, 50);
                let caps = probe_capabilities();
                let apps = curated_catalog();
                println!(
                    "{}",
                    serde_json::json!({
                        "app": "ce-os-windows",
                        "version": ce_os_windows::VERSION,
                        "node_id": ident.node_id,
                        "ram_total_mb": tel.ram_total_mb,
                        "sandbox_recommended": caps.recommended.label(),
                        "app_store_count": apps.len(),
                        "theme_default": "light"
                    })
                );
                return Ok(());
            }
            "--corner-island" => corner_island_only = true,
            "--tab" => {
                i += 1;
                if let Some(t) = args.get(i) {
                    initial_tab = Tab::from_str(t);
                }
            }
            "--uri" => {
                i += 1;
                if let Some(u) = args.get(i) {
                    if u.contains("devices") || u.contains("mesh") {
                        initial_tab = Tab::Mesh;
                    } else if u.contains("ai") || u.contains("llm") || u.contains("mpesa") {
                        initial_tab = Tab::Ai;
                    } else if u.contains("comms") || u.contains("kindly") {
                        initial_tab = Tab::Comms;
                    } else if u.contains("market") || u.contains("apps") {
                        initial_tab = Tab::AppStore;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }

    let win_size = if corner_island_only {
        Size::new(485.0, 290.0)
    } else {
        Size::new(1180.0, 780.0)
    };

    iced::application(
        CeOsWindowsApp::title,
        CeOsWindowsApp::update,
        CeOsWindowsApp::view,
    )
    .subscription(CeOsWindowsApp::subscription)
    .theme(CeOsWindowsApp::theme)
    .window(iced::window::Settings {
        size: win_size,
        min_size: Some(Size::new(420.0, 260.0)),
        resizable: true,
        decorations: true,
        ..Default::default()
    })
    .run_with(move || CeOsWindowsApp::boot(initial_tab, corner_island_only))
}
