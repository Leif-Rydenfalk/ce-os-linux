//! `ce-ops` — Pure-Rust `iced` Native COSMIC/Wayland Ops Cockpit (60-120 FPS on NVIDIA GTX 1650 Ti).
//! Replaces low-FPS HTML Observatory wrappers and XFCE/wmctrl polling hacks.

use ce_iced_common::aurora_trading::{
    run_single_aurora_cycle, view_investments_tab, AuroraTradingSnapshot,
};
use ce_iced_common::{
    builtin_instant_cells, launch_instant_cell, load_account_id, load_os_theme, save_os_theme,
    InstantCell, ThemeMode,
};
use iced::widget::{button, column, container, horizontal_space, row, scrollable, text};
use iced::{Alignment, Element, Length, Subscription, Task, Theme};
use std::fs;
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpsTab {
    Cockpit,
    InvestmentsTrading,
}

#[derive(Debug, Clone)]
enum Message {
    SwitchTab(OpsTab),
    ToggleTheme,
    RefreshTelemetry,
    LaunchCell(String),
    CellLaunched(String, Result<String, String>),
    OpenUri(String),
    AuroraLoaded(AuroraTradingSnapshot),
    SelectAuroraRule(String),
    RunAuroraCycle,
    AuroraCycleDone(Result<String, String>),
    Tick,
}

struct OpsTelemetry {
    hostname: String,
    desktop_session: String,
    gpu_summary: String,
    nvidia_active: bool,
    mem_used_mb: u64,
    mem_total_mb: u64,
    bt_mesh_status: String,
    active_uris: Vec<String>,
    fps_target: String,
}

impl OpsTelemetry {
    fn sample() -> Self {
        let hostname = fs::read_to_string("/etc/hostname")
            .unwrap_or_else(|_| "ce-os-node".into())
            .trim()
            .to_string();
        let desktop_session = std::env::var("XDG_CURRENT_DESKTOP")
            .or_else(|_| std::env::var("DESKTOP_SESSION"))
            .unwrap_or_else(|_| "COSMIC (Wayland)".into());

        let nvidia_active = std::path::Path::new("/dev/nvidia0").exists();
        let gpu_summary = if nvidia_active {
            "NVIDIA GeForce GTX 1650 Ti · Vulkan/Wayland KMS (60-120 FPS)".into()
        } else {
            "Hardware Vulkan / wgpu (COSMIC Wayland 60-120 FPS)".into()
        };

        let (mut mem_total_kb, mut mem_avail_kb) = (0u64, 0u64);
        if let Ok(mi) = fs::read_to_string("/proc/meminfo") {
            for line in mi.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    mem_total_kb = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                    mem_avail_kb = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                }
            }
        }
        let mem_total_mb = mem_total_kb / 1024;
        let mem_used_mb = mem_total_kb.saturating_sub(mem_avail_kb) / 1024;

        let bt_mesh_status = if std::path::Path::new("/run/ce-os/cell-registry/net.bluetooth.mesh.cell.json").exists() {
            "ce://bt/mesh ONLINE (ce-scale Bluetooth RFCOMM/BNEP)".into()
        } else {
            "ce://bt/mesh standby (run `ce-bt-mesh serve` or `ce-deploy --bluetooth`)".into()
        };

        let mut active_uris = Vec::new();
        if let Ok(rd) = fs::read_dir("/run/ce-os/cell-registry") {
            for ent in rd.flatten() {
                if let Ok(raw) = fs::read_to_string(ent.path()) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                        if let Some(u) = v["ce_uri"].as_str() {
                            if !u.starts_with("ce://web/") {
                                active_uris.push(u.to_string());
                            }
                        }
                    }
                }
            }
        }
        active_uris.sort();
        if active_uris.is_empty() {
            active_uris = vec![
                "ce://ops".into(),
                "ce://chat".into(),
                "ce://market".into(),
                "ce://cloud/personal".into(),
                "ce://build/rust-farm".into(),
                "ce://browser/rust".into(),
                "ce://android/waydroid".into(),
            ];
        }

        Self {
            hostname,
            desktop_session,
            gpu_summary,
            nvidia_active,
            mem_used_mb,
            mem_total_mb,
            bt_mesh_status,
            active_uris,
            fps_target: "60-120 FPS (iced wgpu)".into(),
        }
    }
}

struct CeOpsApp {
    active_tab: OpsTab,
    theme_mode: ThemeMode,
    account_id: String,
    telemetry: OpsTelemetry,
    cells: Vec<InstantCell>,
    aurora: AuroraTradingSnapshot,
    selected_aurora_rule: Option<String>,
    aurora_cycle_running: bool,
    status_line: String,
    frame_ticks: u64,
}

impl Default for CeOpsApp {
    fn default() -> Self {
        Self {
            active_tab: OpsTab::Cockpit,
            theme_mode: load_os_theme(),
            account_id: load_account_id(),
            telemetry: OpsTelemetry::sample(),
            cells: builtin_instant_cells(),
            aurora: AuroraTradingSnapshot::load_live(),
            selected_aurora_rule: None,
            aurora_cycle_running: false,
            status_line: "System76 COSMIC Wayland + iced native Rust cockpit & Aurora-R1 Investments tab ready.".into(),
            frame_ticks: 0,
        }
    }
}

impl CeOpsApp {
    fn title(&self) -> String {
        match self.active_tab {
            OpsTab::Cockpit => format!("ce-os Ops Cockpit · {}", self.telemetry.hostname),
            OpsTab::InvestmentsTrading => {
                format!("ce-os Investments & AI Trading · {}", self.telemetry.hostname)
            }
        }
    }

    fn theme(&self) -> Theme {
        self.theme_mode.to_iced_theme()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SwitchTab(tab) => {
                self.active_tab = tab;
                if tab == OpsTab::InvestmentsTrading {
                    return Task::perform(
                        async {
                            std::thread::spawn(AuroraTradingSnapshot::load_live)
                                .join()
                                .unwrap_or_default()
                        },
                        Message::AuroraLoaded,
                    );
                }
            }
            Message::ToggleTheme => {
                self.theme_mode = self.theme_mode.toggled();
                save_os_theme(self.theme_mode, true);
                self.status_line = format!(
                    "Switched OS + COSMIC + iced theme to {}",
                    self.theme_mode.as_str()
                );
            }
            Message::RefreshTelemetry => {
                self.theme_mode = load_os_theme();
                self.telemetry = OpsTelemetry::sample();
                self.status_line = "Telemetry & ce:// registry refreshed; syncing Aurora-R1 in background...".into();
                return Task::perform(
                    async {
                        std::thread::spawn(AuroraTradingSnapshot::load_live)
                            .join()
                            .unwrap_or_default()
                    },
                    Message::AuroraLoaded,
                );
            }
            Message::LaunchCell(id) => {
                self.status_line = format!("Launching instant .cell/ '{id}' asynchronously...");
                let cid = id.clone();
                return Task::perform(
                    async move {
                        let c2 = cid.clone();
                        let res = std::thread::spawn(move || launch_instant_cell(&c2))
                            .join()
                            .unwrap_or_else(|_| Err("launch worker panicked".into()));
                        (cid, res)
                    },
                    |(cid, res)| Message::CellLaunched(cid, res),
                );
            }
            Message::CellLaunched(id, res) => match res {
                Ok(out) => {
                    self.status_line = if out.is_empty() {
                        format!("Launched instant .cell/ '{id}' cleanly.")
                    } else {
                        format!("Launched {id}: {out}")
                    };
                }
                Err(err) => {
                    self.status_line = format!("Launch {id}: {err}");
                }
            },
            Message::OpenUri(uri) => {
                let _ = Command::new("/usr/local/bin/ce-net-browser")
                    .arg(&uri)
                    .spawn();
                self.status_line = format!("Opening canonical capability URI: {uri}");
            }
            Message::SelectAuroraRule(id) => {
                if id.is_empty() {
                    self.selected_aurora_rule = None;
                } else {
                    self.selected_aurora_rule = Some(id);
                }
            }
            Message::RunAuroraCycle => {
                if !self.aurora_cycle_running {
                    self.aurora_cycle_running = true;
                    self.status_line =
                        "Running 1 thermal-safe (<68°C) Aurora-R1 walk-forward cycle...".into();
                    return Task::perform(
                        async move {
                            std::thread::spawn(run_single_aurora_cycle)
                                .join()
                                .unwrap_or_else(|_| Err("aurora cycle worker panicked".into()))
                        },
                        Message::AuroraCycleDone,
                    );
                }
            }
            Message::AuroraLoaded(snap) => {
                self.aurora = snap;
            }
            Message::AuroraCycleDone(res) => {
                self.aurora_cycle_running = false;
                match res {
                    Ok(msg) => self.status_line = msg,
                    Err(err) => self.status_line = format!("Aurora cycle: {err}"),
                }
                return Task::perform(
                    async {
                        std::thread::spawn(AuroraTradingSnapshot::load_live)
                            .join()
                            .unwrap_or_default()
                    },
                    Message::AuroraLoaded,
                );
            }
            Message::Tick => {
                self.frame_ticks += 1;
                if self.frame_ticks % 5 == 0 {
                    let disk_mode = load_os_theme();
                    if disk_mode != self.theme_mode {
                        self.theme_mode = disk_mode;
                    }
                    self.telemetry = OpsTelemetry::sample();
                    if self.active_tab == OpsTab::InvestmentsTrading && !self.aurora_cycle_running {
                        return Task::perform(
                            async {
                                std::thread::spawn(AuroraTradingSnapshot::load_live)
                                    .join()
                                    .unwrap_or_default()
                            },
                            Message::AuroraLoaded,
                        );
                    }
                }
            }
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        iced::time::every(Duration::from_secs(2)).map(|_| Message::Tick)
    }

    fn view(&self) -> Element<'_, Message> {
        let theme_label = if self.theme_mode.is_dark() {
            "Switch to Light Mode"
        } else {
            "Switch to Dark Mode"
        };

        let header = row![
            column![
                text("ce-os Ops Cockpit").size(26),
                text(format!(
                    "Host: {}  |  Account: {}  |  Desktop: {}",
                    self.telemetry.hostname, self.account_id, self.telemetry.desktop_session
                ))
                .size(13),
            ]
            .spacing(4),
            horizontal_space(),
            button(text(if self.active_tab == OpsTab::Cockpit {
                "[Ops Cockpit]"
            } else {
                "Ops Cockpit"
            }).size(14))
            .on_press(Message::SwitchTab(OpsTab::Cockpit)),
            button(text(if self.active_tab == OpsTab::InvestmentsTrading {
                "[Investments & AI Trading]"
            } else {
                "Investments & AI Trading"
            }).size(14))
            .on_press(Message::SwitchTab(OpsTab::InvestmentsTrading)),
            button(text(theme_label).size(14)).on_press(Message::ToggleTheme),
            button(text("Refresh").size(14)).on_press(Message::RefreshTelemetry),
        ]
        .align_y(Alignment::Center)
        .spacing(10);

        let main_section: Element<'_, Message> = match self.active_tab {
            OpsTab::InvestmentsTrading => view_investments_tab(
                &self.aurora,
                self.selected_aurora_rule.as_deref(),
                self.aurora_cycle_running,
                Message::RefreshTelemetry,
                Message::RunAuroraCycle,
                Message::OpenUri("ce://market-oracle".into()),
                Message::SelectAuroraRule,
            ),
            OpsTab::Cockpit => {
                let gpu_card = container(
                    column![
                        text("GPU & Compositor Pipeline").size(18),
                        text(format!("Renderer: {}", self.telemetry.gpu_summary)).size(14),
                        text(format!(
                            "Target Frame Rate: {}  |  NVIDIA KMS: {}",
                            self.telemetry.fps_target,
                            if self.telemetry.nvidia_active {
                                "ACTIVE (/dev/nvidia0)"
                            } else {
                                "Auto / Vulkan"
                            }
                        ))
                        .size(13),
                        text(format!(
                            "Memory: {} MiB / {} MiB  |  Bluetooth Mesh: {}",
                            self.telemetry.mem_used_mb,
                            self.telemetry.mem_total_mb,
                            self.telemetry.bt_mesh_status
                        ))
                        .size(13),
                    ]
                    .spacing(6),
                )
                .padding(14)
                .width(Length::Fill);

                let mut cell_col =
                    column![text("Instant-Launch .cell/ Laptop Capabilities").size(18)].spacing(10);
                for c in &self.cells {
                    let cid = c.id.clone();
                    let curi = c.ce_uri.clone();
                    let card = container(
                        row![
                            column![
                                text(format!("{}  [{}]", c.name, c.license)).size(15),
                                text(format!("{}  —  {}", c.ce_uri, c.summary)).size(13),
                            ]
                            .spacing(3)
                            .width(Length::Fill),
                            button(text("Launch .cell/").size(13)).on_press(Message::LaunchCell(cid)),
                            button(text("Open ce://").size(13)).on_press(Message::OpenUri(curi)),
                        ]
                        .align_y(Alignment::Center)
                        .spacing(10),
                    )
                    .padding(10)
                    .width(Length::Fill);
                    cell_col = cell_col.push(card);
                }

                let mut uri_col =
                    column![text("Live Clean ce:// Capability URIs (Zero Raw-IP ce://web)").size(18)]
                        .spacing(6);
                for u in &self.telemetry.active_uris {
                    let uc = u.clone();
                    uri_col = uri_col.push(
                        row![
                            text(u).size(13).width(Length::Fill),
                            button(text("Open").size(12)).on_press(Message::OpenUri(uc)),
                        ]
                        .align_y(Alignment::Center)
                        .spacing(8),
                    );
                }

                column![
                    gpu_card,
                    cell_col,
                    container(uri_col).padding(12).width(Length::Fill),
                ]
                .spacing(16)
                .into()
            }
        };

        let body = scrollable(
            column![
                header,
                main_section,
                text(format!("Status: {}", self.status_line)).size(13),
            ]
            .spacing(16)
            .padding(20),
        );

        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn main() -> iced::Result {
    iced::application(CeOpsApp::title, CeOpsApp::update, CeOpsApp::view)
        .theme(CeOpsApp::theme)
        .subscription(CeOpsApp::subscription)
        .run()
}
