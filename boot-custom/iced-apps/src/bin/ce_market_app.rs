//! `ce-market-app` — Pure-Rust `iced` Open-Source `.cell/` Marketplace for System76 COSMIC.
//!
//! Features:
//! - **Open-Source Priority**: OSI-licensed open-source `.cell/`s (MIT, Apache-2.0, GPL-3.0, MPL-2.0)
//!   always rank first with license badges + source links.
//! - **Ed25519 Account Voting**: Each account can upvote/unvote `.cell/` capabilities and feature ideas.
//! - **Feature Ideas & Requests**: Submit new open-source feature ideas with repo references & vote live.
//! - **1-Click Instant-Launch `.cell/`s**: Free Personal Cloud, Rust Build Farm, Verso/Servo Fast Rust Browser, Waydroid Android.
//! - **Native Light/Dark COSMIC OS Theme Switcher**.

use ce_iced_common::aurora_trading::{
    run_single_aurora_cycle, view_investments_tab, AuroraTradingSnapshot,
};
use ce_iced_common::{
    builtin_instant_cells, is_osi_open_source_license, launch_instant_cell, load_account_id,
    load_os_theme, save_os_theme, sort_open_source_first, InstantCell, MarketplaceCommunityStore,
    ThemeMode,
};
use iced::widget::{button, column, container, horizontal_space, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length, Subscription, Task, Theme};
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarketTab {
    Marketplace,
    InvestmentsTrading,
}

#[derive(Debug, Clone)]
enum Message {
    SwitchTab(MarketTab),
    ToggleTheme,
    ToggleOpenSourceOnly,
    VoteCell(String),
    LaunchCell(String),
    CellLaunched(String, Result<String, String>),
    IdeaTitleChanged(String),
    IdeaDescChanged(String),
    IdeaRepoChanged(String),
    SubmitIdea,
    VoteIdea(String),
    RefreshAurora,
    AuroraLoaded(AuroraTradingSnapshot),
    SelectAuroraRule(String),
    RunAuroraCycle,
    AuroraCycleDone(Result<String, String>),
    OpenAuroraDashboard,
    Tick,
}

struct CeMarketApp {
    active_tab: MarketTab,
    theme_mode: ThemeMode,
    account_id: String,
    open_source_only: bool,
    cells: Vec<InstantCell>,
    community: MarketplaceCommunityStore,
    idea_title: String,
    idea_desc: String,
    idea_repo: String,
    aurora: AuroraTradingSnapshot,
    selected_aurora_rule: Option<String>,
    aurora_cycle_running: bool,
    status_line: String,
}

impl Default for CeMarketApp {
    fn default() -> Self {
        let community = MarketplaceCommunityStore::load();
        let mut cells = builtin_instant_cells();
        sort_open_source_first(&mut cells, &community);
        Self {
            active_tab: MarketTab::Marketplace,
            theme_mode: load_os_theme(),
            account_id: load_account_id(),
            open_source_only: true,
            cells,
            community,
            idea_title: String::new(),
            idea_desc: String::new(),
            idea_repo: String::new(),
            aurora: AuroraTradingSnapshot::load_live(),
            selected_aurora_rule: None,
            aurora_cycle_running: false,
            status_line: "Open-source .cell/ capabilities & live Aurora-R1 Investments tab ready.".into(),
        }
    }
}

impl CeMarketApp {
    fn title(&self) -> String {
        match self.active_tab {
            MarketTab::Marketplace => "ce-net Open-Source .cell/ Marketplace (iced / COSMIC)".into(),
            MarketTab::InvestmentsTrading => {
                "ce-net Investments & AI Trading · Aurora-R1 + Qwen4 (iced / COSMIC)".into()
            }
        }
    }

    fn theme(&self) -> Theme {
        self.theme_mode.to_iced_theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        iced::time::every(Duration::from_secs(15)).map(|_| Message::Tick)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SwitchTab(tab) => {
                self.active_tab = tab;
                if tab == MarketTab::InvestmentsTrading {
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
                self.status_line = format!("OS + COSMIC theme set to {}", self.theme_mode.as_str());
            }
            Message::ToggleOpenSourceOnly => {
                self.open_source_only = !self.open_source_only;
                sort_open_source_first(&mut self.cells, &self.community);
            }
            Message::VoteCell(id) => {
                let added = self.community.toggle_cell_vote(&id, &self.account_id);
                sort_open_source_first(&mut self.cells, &self.community);
                self.status_line = if added {
                    format!("Upvoted {id} as {}", self.account_id)
                } else {
                    format!("Removed vote on {id} for {}", self.account_id)
                };
            }
            Message::LaunchCell(id) => {
                self.status_line = format!("Launching .cell/ '{id}' asynchronously...");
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
                    self.status_line = format!("Instant-launched {id}: {out}");
                }
                Err(err) => {
                    self.status_line = format!("Launch {id}: {err}");
                }
            },
            Message::IdeaTitleChanged(s) => self.idea_title = s,
            Message::IdeaDescChanged(s) => self.idea_desc = s,
            Message::IdeaRepoChanged(s) => self.idea_repo = s,
            Message::SubmitIdea => {
                match self.community.submit_idea(
                    &self.idea_title,
                    &self.idea_desc,
                    &self.idea_repo,
                    &self.account_id,
                ) {
                    Ok(idea) => {
                        self.idea_title.clear();
                        self.idea_desc.clear();
                        self.idea_repo.clear();
                        self.status_line = format!("Submitted feature idea '{}'", idea.title);
                    }
                    Err(e) => {
                        self.status_line = format!("Could not submit idea: {e}");
                    }
                }
            }
            Message::VoteIdea(id) => {
                let added = self.community.toggle_idea_vote(&id, &self.account_id);
                self.status_line = if added {
                    format!("Upvoted feature idea {id}")
                } else {
                    format!("Removed vote on feature idea {id}")
                };
            }
            Message::RefreshAurora => {
                self.status_line = "Refreshing Aurora-R1 scorecard in background...".into();
                return Task::perform(
                    async {
                        std::thread::spawn(AuroraTradingSnapshot::load_live)
                            .join()
                            .unwrap_or_default()
                    },
                    Message::AuroraLoaded,
                );
            }
            Message::AuroraLoaded(snap) => {
                self.aurora = snap;
                self.status_line = format!(
                    "Aurora-R1 scorecard live ({} promoted rules, source: {}).",
                    self.aurora.rules.len(),
                    self.aurora.source_label
                );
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
                        "Running 1 thermal-safe (<68°C) Aurora-R1 walk-forward cycle in background...".into();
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
            Message::AuroraCycleDone(res) => {
                self.aurora_cycle_running = false;
                match res {
                    Ok(msg) => self.status_line = msg,
                    Err(e) => self.status_line = format!("Aurora cycle note: {e}"),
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
            Message::OpenAuroraDashboard => {
                let _ = Command::new("/usr/local/bin/ce-net-browser")
                    .arg("ce://market-oracle")
                    .spawn();
                self.status_line = "Opening ce://market-oracle in ce-net browser.".into();
            }
            Message::Tick => {
                if self.active_tab == MarketTab::InvestmentsTrading && !self.aurora_cycle_running {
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
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let header = row![
            column![
                text("ce-net Marketplace & AI Trading").size(24),
                text(format!(
                    "Account: {}  |  Open-Source First: ON  |  Aurora-R1 + Qwen4 Live",
                    self.account_id
                ))
                .size(13),
            ]
            .spacing(3),
            horizontal_space(),
            button(text(if self.active_tab == MarketTab::Marketplace {
                "[Marketplace]"
            } else {
                "Marketplace"
            }))
            .on_press(Message::SwitchTab(MarketTab::Marketplace)),
            button(text(if self.active_tab == MarketTab::InvestmentsTrading {
                "[Investments & AI Trading]"
            } else {
                "Investments & AI Trading"
            }))
            .on_press(Message::SwitchTab(MarketTab::InvestmentsTrading)),
            button(text(if self.theme_mode.is_dark() {
                "Light Mode"
            } else {
                "Dark Mode"
            }))
            .on_press(Message::ToggleTheme),
        ]
        .align_y(Alignment::Center)
        .spacing(10);

        let main_section: Element<'_, Message> = match self.active_tab {
            MarketTab::InvestmentsTrading => view_investments_tab(
                &self.aurora,
                self.selected_aurora_rule.as_deref(),
                self.aurora_cycle_running,
                Message::RefreshAurora,
                Message::RunAuroraCycle,
                Message::OpenAuroraDashboard,
                Message::SelectAuroraRule,
            ),
            MarketTab::Marketplace => {
                let filter_bar = row![
                    text("Instant-Launch Open-Source .cell/ Capabilities").size(18),
                    horizontal_space(),
                    button(text(if self.open_source_only {
                        "Filter: Open-Source Priority"
                    } else {
                        "Filter: All (OSS Ranked #1)"
                    }))
                    .on_press(Message::ToggleOpenSourceOnly),
                ]
                .align_y(Alignment::Center)
                .spacing(10);

                let mut catalog_col = column![filter_bar].spacing(10);
                for c in &self.cells {
                    if self.open_source_only
                        && !(c.open_source && is_osi_open_source_license(&c.license))
                    {
                        continue;
                    }
                    let votes = self.community.vote_count(&c.id);
                    let voted = self
                        .community
                        .cell_votes
                        .get(&c.id)
                        .map(|s| s.contains(&self.account_id))
                        .unwrap_or(false);
                    let cid_vote = c.id.clone();
                    let cid_launch = c.id.clone();

                    catalog_col = catalog_col.push(
                        container(
                            row![
                                column![
                                    text(format!("{}  [OSI: {}]  ({})", c.name, c.license, c.ce_uri))
                                        .size(15),
                                    text(&c.summary).size(13),
                                    text(format!("Source: {}", c.source_repo)).size(12),
                                ]
                                .spacing(3)
                                .width(Length::Fill),
                                button(text(format!(
                                    "{} {}",
                                    if voted { "▲ Voted" } else { "△ Vote" },
                                    votes
                                )))
                                .on_press(Message::VoteCell(cid_vote)),
                                button(text("Instant Launch")).on_press(Message::LaunchCell(cid_launch)),
                            ]
                            .align_y(Alignment::Center)
                            .spacing(10),
                        )
                        .padding(10)
                        .width(Length::Fill),
                    );
                }

                let mut ideas_col =
                    column![text("Community Feature Ideas & Open-Source Requests").size(18)]
                        .spacing(8);
                let mut sorted_ideas = self.community.feature_ideas.clone();
                sorted_ideas.sort_by(|a, b| b.voters.len().cmp(&a.voters.len()));
                for idea in sorted_ideas {
                    let voted = idea.voters.contains(&self.account_id);
                    let iid = idea.id.clone();
                    ideas_col = ideas_col.push(
                        container(
                            row![
                                column![
                                    text(idea.title).size(15),
                                    text(idea.description).size(13),
                                    text(format!(
                                        "By {}  |  OSS Repo: {}",
                                        idea.author_account,
                                        if idea.open_source_repo.is_empty() {
                                            "community proposal"
                                        } else {
                                            &idea.open_source_repo
                                        }
                                    ))
                                    .size(12),
                                ]
                                .spacing(3)
                                .width(Length::Fill),
                                button(text(format!(
                                    "{} {}",
                                    if voted { "▲ Voted" } else { "△ Vote" },
                                    idea.voters.len()
                                )))
                                .on_press(Message::VoteIdea(iid)),
                            ]
                            .align_y(Alignment::Center)
                            .spacing(10),
                        )
                        .padding(10)
                        .width(Length::Fill),
                    );
                }

                let submit_box = container(
                    column![
                        text("Submit a New Open-Source Feature Idea").size(16),
                        text_input(
                            "Feature title (e.g. Offline Mesh Photo Sync)...",
                            &self.idea_title
                        )
                        .on_input(Message::IdeaTitleChanged)
                        .padding(8),
                        text_input("Short description...", &self.idea_desc)
                            .on_input(Message::IdeaDescChanged)
                            .padding(8),
                        text_input("Open-source repo URL (optional)...", &self.idea_repo)
                            .on_input(Message::IdeaRepoChanged)
                            .padding(8),
                        button(text("Submit Feature Idea")).on_press(Message::SubmitIdea),
                    ]
                    .spacing(8),
                )
                .padding(12)
                .width(Length::Fill);

                column![catalog_col, ideas_col, submit_box].spacing(16).into()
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
    iced::application(CeMarketApp::title, CeMarketApp::update, CeMarketApp::view)
        .theme(CeMarketApp::theme)
        .subscription(CeMarketApp::subscription)
        .run()
}
