//! `ce-launchpad` — Unified Windows-11 Light-Theme Launchpad + Open-Source & ce-net App Store (`ui.launchpad.store@1`).
//!
//! Replaces desktop icons completely with ONE dock button opening:
//! - ALL installed local applications
//! - 65+ curated Open-Source apps with familiar Windows-11 labels (Word, Excel, PowerPoint, Photo Editor, Torrents, Media Player, Code Studio, AI)
//! - ALL `ce-net` network `.cell/` capabilities

use ce_launchpad::catalog::{
    filter_apps, install_app, launch_app, load_oss_registry, load_unified_apps, UnifiedApp,
    CATEGORIES,
};
use ce_launchpad::theme::{load_os_theme, save_os_theme, ThemeMode};
use iced::widget::{button, column, container, horizontal_space, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length, Task, Theme};
use std::env;

#[derive(Debug, Clone)]
enum Message {
    SearchChanged(String),
    SelectCategory(String),
    ToggleTheme,
    RefreshApps,
    LaunchOrInstall(String),
    ActionFinished(Result<String, String>),
}

struct CeLaunchpadApp {
    theme_mode: ThemeMode,
    apps: Vec<UnifiedApp>,
    category: String,
    query: String,
    status_line: String,
    busy_app: Option<String>,
}

impl Default for CeLaunchpadApp {
    fn default() -> Self {
        let apps = load_unified_apps();
        let installed = apps.iter().filter(|a| a.installed).count();
        let total = apps.len();
        Self {
            theme_mode: load_os_theme(),
            apps,
            category: "All".into(),
            query: String::new(),
            status_line: format!(
                "{installed} installed local apps + {total} total unified OSS & ce-net apps · Windows-11 Light Start Menu & Store"
            ),
            busy_app: None,
        }
    }
}

impl CeLaunchpadApp {
    fn title(&self) -> String {
        "Start · Unified Launchpad & Open-Source App Store (ce-os)".into()
    }

    fn theme(&self) -> Theme {
        self.theme_mode.to_iced_theme()
    }

    fn update(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::SearchChanged(q) => {
                self.query = q;
            }
            Message::SelectCategory(c) => {
                self.category = c;
            }
            Message::ToggleTheme => {
                self.theme_mode = self.theme_mode.toggled();
                save_os_theme(self.theme_mode, true);
                self.status_line = format!("OS Theme switched to {}", self.theme_mode.as_str());
            }
            Message::RefreshApps => {
                self.apps = load_unified_apps();
                let installed = self.apps.iter().filter(|a| a.installed).count();
                self.status_line = format!(
                    "Refreshed: {installed} installed / {} total apps",
                    self.apps.len()
                );
            }
            Message::LaunchOrInstall(app_id) => {
                if let Some(app) = self.apps.iter().find(|a| a.id == app_id).cloned() {
                    self.busy_app = Some(app.id.clone());
                    let is_installed = app.installed;
                    self.status_line = if is_installed {
                        format!("Launching {}...", app.name)
                    } else {
                        format!("Installing {} (open-source, 0 cost)...", app.name)
                    };
                    return Task::perform(
                        async move {
                            std::thread::spawn(move || {
                                if is_installed {
                                    launch_app(&app)
                                } else {
                                    install_app(&app)
                                }
                            })
                            .join()
                            .unwrap_or_else(|_| Err("worker error".into()))
                        },
                        Message::ActionFinished,
                    );
                }
            }
            Message::ActionFinished(res) => {
                self.busy_app = None;
                match res {
                    Ok(msg) => {
                        self.apps = load_unified_apps();
                        self.status_line = msg;
                    }
                    Err(e) => {
                        self.status_line = e;
                    }
                }
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let header = row![
            column![
                text("Launchpad & Open-Source App Store").size(24),
                text("All installed apps, 65+ Microsoft Office / creative open-source clones & ce-net .cell/ apps — zero desktop icons")
                    .size(12),
            ]
            .spacing(2),
            horizontal_space(),
            button(text("Refresh").size(12)).on_press(Message::RefreshApps),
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

        let search_bar = text_input(
            "Type to search apps (Word, Excel, Photo Editor, GIMP, Torrents, VLC, Blender, AI, Wikipedia)...",
            &self.query,
        )
        .on_input(Message::SearchChanged)
        .padding(11);

        let mut cat_row = row![].spacing(6);
        for &cat in CATEGORIES {
            let label = if self.category == cat {
                format!("[{cat}]")
            } else {
                cat.to_string()
            };
            cat_row = cat_row.push(
                button(text(label).size(12)).on_press(Message::SelectCategory(cat.to_string())),
            );
        }

        let filtered = filter_apps(&self.apps, &self.category, &self.query);

        // Render clean 3-column Windows-11 Start / Store card grid
        let mut grid = column![].spacing(10);
        for chunk in filtered.chunks(3) {
            let mut r = row![].spacing(10).width(Length::Fill);
            for app in chunk {
                let badge = if app.installed {
                    format!("Installed · {}", app.license)
                } else if !app.replaces.is_empty() {
                    format!("Replaces {} · {}", app.replaces, app.license)
                } else {
                    format!("Free OSS · {}", app.license)
                };
                let is_busy = self.busy_app.as_deref() == Some(app.id.as_str());
                let btn_label = if is_busy {
                    "Working..."
                } else if app.installed {
                    "Open"
                } else {
                    "Install Free"
                };

                let card = container(
                    column![
                        text(&app.name).size(15),
                        text(badge).size(11),
                        text(&app.subtitle).size(12),
                        row![
                            text(&app.category).size(10),
                            horizontal_space(),
                            button(text(btn_label).size(12))
                                .on_press(Message::LaunchOrInstall(app.id.clone())),
                        ]
                        .align_y(Alignment::Center),
                    ]
                    .spacing(5),
                )
                .padding(12)
                .width(Length::FillPortion(1));
                r = r.push(card);
            }
            // Pad incomplete final row so grid columns stay symmetric
            for _ in chunk.len()..3 {
                r = r.push(horizontal_space().width(Length::FillPortion(1)));
            }
            grid = grid.push(r);
        }

        let root = column![
            header,
            search_bar,
            scrollable(cat_row).direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(4).scroller_width(4)
            )),
            text(format!("Showing {} app(s)", filtered.len())).size(12),
            scrollable(grid).height(Length::Fill),
            text(format!("Status: {}", self.status_line)).size(11),
        ]
        .spacing(10)
        .padding(16);

        container(root)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn run_cli(args: &[String]) -> Option<i32> {
    let cmd = args.get(1)?.as_str();
    match cmd {
        "--check-catalog" => {
            let oss = load_oss_registry();
            let unified = load_unified_apps();
            let preinstall_count = oss.iter().filter(|a| a.preinstall).count();
            let out = serde_json::json!({
                "cell": "ui.launchpad.store@1",
                "default_theme": "light",
                "style": "windows11-light-ce-net",
                "oss_catalog_count": oss.len(),
                "unified_total_count": unified.len(),
                "preinstall_count": preinstall_count,
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            Some(if oss.len() >= 60 { 0 } else { 1 })
        }
        "--list" => {
            let unified = load_unified_apps();
            for a in &unified {
                println!(
                    "{:<22} {:<34} [{}] ({})",
                    a.id,
                    a.name,
                    if a.installed { "INSTALLED" } else { "STORE" },
                    a.category
                );
            }
            Some(0)
        }
        "--search" => {
            let q = args.get(2).map(String::as_str).unwrap_or("");
            let unified = load_unified_apps();
            for a in filter_apps(&unified, "All", q) {
                println!("{} — {} ({})", a.name, a.subtitle, a.license);
            }
            Some(0)
        }
        _ => None,
    }
}

fn main() -> iced::Result {
    let args: Vec<String> = env::args().collect();
    if let Some(code) = run_cli(&args) {
        std::process::exit(code);
    }
    iced::application(CeLaunchpadApp::title, CeLaunchpadApp::update, CeLaunchpadApp::view)
        .theme(CeLaunchpadApp::theme)
        .run()
}
