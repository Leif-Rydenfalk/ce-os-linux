//! [neon] `ce-jobs-app` — Native Rust Physical Jobs & Real-World Earning Desktop App.
//!
//! ZERO MOCKS: every list, deposit, escrow lock, claim, proof submission, milestone release,
//! M-Pesa CSV export, and operator registration executes directly against live `jobs.local@1`
//! (`ce://jobs/local`) and `mail.server.local@1` (`ce://mail/local`) resolved dynamically from
//! `/run/ce-os/cell-registry/`.

use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

mod theme;
use theme::ThemeMode;

fn home_dir() -> PathBuf {
    PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/home/defab".into()))
}

fn resolve_cell_endpoint(cell_file: &str, env_override: &str) -> Option<String> {
    if let Ok(v) = env::var(env_override) {
        if !v.trim().is_empty() {
            return Some(v.trim().to_string());
        }
    }
    let candidates = [
        env::var("CE_CELL_REGISTRY_DIR")
            .ok()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/run/ce-os/cell-registry")),
        PathBuf::from("/run/ce-os/cell-registry"),
        home_dir().join(".local/share/ce-os/cell-registry"),
    ];
    for dir in candidates {
        let p = dir.join(cell_file);
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(ep) = v["endpoint"].as_str() {
                    if !ep.is_empty() {
                        return Some(ep.to_string());
                    }
                }
            }
        }
    }
    None
}

fn ensure_cell_started(bin_name: &str, cell_file: &str, env_override: &str) -> Option<String> {
    if let Some(ep) = resolve_cell_endpoint(cell_file, env_override) {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_millis(600))
            .timeout_read(Duration::from_millis(800))
            .build();
        if agent.get(&format!("{}/health", ep)).call().is_ok() {
            return Some(ep);
        }
    }
    for path in [
        format!("/usr/local/bin/{}", bin_name),
        home_dir()
            .join(".local/bin")
            .join(bin_name)
            .to_string_lossy()
            .to_string(),
        bin_name.to_string(),
    ] {
        if Command::new(&path).arg("serve").spawn().is_ok() {
            for _ in 0..12 {
                thread::sleep(Duration::from_millis(150));
                if let Some(ep) = resolve_cell_endpoint(cell_file, env_override) {
                    return Some(ep);
                }
            }
            break;
        }
    }
    resolve_cell_endpoint(cell_file, env_override)
}

fn load_user_identity() -> (String, String, String) {
    let mut name = String::new();
    let mut phone = String::new();
    let prof_p = home_dir().join(".ce-net/profile.json");
    if let Ok(raw) = fs::read_to_string(&prof_p) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            name = v["display_name"].as_str().unwrap_or("").to_string();
            phone = v["mpesa_phone"].as_str().unwrap_or("").to_string();
        }
    }
    let id = fs::read_to_string("/etc/ce-os/identity/node-id")
        .or_else(|_| fs::read_to_string("/etc/hostname"))
        .unwrap_or_else(|_| "ce-node".into())
        .trim()
        .to_string();
    if name.trim().is_empty() {
        name = id.clone();
    }
    (id, name, phone)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobsTab {
    Board,
    PostJob,
    PayoutsWallet,
    OperatorsDispatch,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct MilestoneRow {
    id: String,
    title: String,
    amount_kes_cents: i64,
    amount_usd_cents: i64,
    status: String,
    #[serde(default)]
    proof_notes: String,
    #[serde(default)]
    proof_sha256: String,
    #[serde(default)]
    payout_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct JobRow {
    id: String,
    title: String,
    description: String,
    category: String,
    city: String,
    location: String,
    currency: String,
    requester_id: String,
    requester_name: String,
    total_kes_cents: i64,
    total_usd_cents: i64,
    escrow_locked_kes_cents: i64,
    escrow_released_kes_cents: i64,
    status: String,
    #[serde(default)]
    assigned_operator_id: String,
    #[serde(default)]
    assigned_operator_name: String,
    #[serde(default)]
    assigned_operator_phone: String,
    #[serde(default)]
    payout_rail: String,
    #[serde(default)]
    milestones: Vec<MilestoneRow>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PayoutRow {
    payout_id: String,
    job_id: String,
    milestone_id: String,
    operator_name: String,
    destination: String,
    rail: String,
    amount_kes_cents: i64,
    amount_usd_cents: i64,
    status: String,
    #[serde(default)]
    receipt_code: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct WalletRow {
    account_id: String,
    available_kes_cents: i64,
    in_escrow_kes_cents: i64,
    total_earned_kes_cents: i64,
    total_paid_out_kes_cents: i64,
}

#[derive(Clone, Debug, Default)]
struct JobsSnap {
    jobs_endpoint: String,
    mail_endpoint: String,
    jobs: Vec<JobRow>,
    payouts: Vec<PayoutRow>,
    my_wallet: WalletRow,
    operators: Vec<Value>,
    dispatches: Vec<Value>,
    wal_seq: u64,
    active_escrow_kes: String,
}

enum BgEvent {
    Snap(JobsSnap),
    Toast { ok: bool, msg: String },
    ExportedCsv(String),
}

fn fmt_kes(cents: i64) -> String {
    format!("KES {:.2}", cents as f64 / 100.0)
}

fn fmt_usd(cents: i64) -> String {
    format!("USD {:.2}", cents as f64 / 100.0)
}

struct JobsApp {
    tab: JobsTab,
    theme_mode: ThemeMode,
    account_id: String,
    user_name: String,
    user_phone: String,
    user_email: String,
    payout_rail: String,
    city_filter: String,
    snap: JobsSnap,
    // Post job form
    f_title: String,
    f_desc: String,
    f_category: String,
    f_city: String,
    f_location: String,
    f_ms1_title: String,
    f_ms1_kes: String,
    f_ms2_title: String,
    f_ms2_kes: String,
    f_auto_fund: bool,
    // Proof submit inline state
    proof_notes: String,
    proof_file: String,
    // Deposit & confirm payout form
    dep_kes: String,
    dep_ref: String,
    confirm_code: String,
    exported_csv: String,
    // Operator registration form
    op_name: String,
    op_email: String,
    op_phone: String,
    op_region: String,
    op_caps: String,
    // Runtime
    toast: Option<(bool, String, Instant)>,
    tx: Sender<BgEvent>,
    rx: Receiver<BgEvent>,
    last_refresh: Instant,
}

impl JobsApp {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let (account_id, user_name, user_phone) = load_user_identity();
        let mut app = Self {
            tab: JobsTab::Board,
            theme_mode: theme::load_os_theme(),
            account_id,
            user_name,
            user_phone: if user_phone.is_empty() { "+2547".into() } else { user_phone },
            user_email: String::new(),
            payout_rail: "mpesa".into(),
            city_filter: "All".into(),
            snap: JobsSnap::default(),
            f_title: String::new(),
            f_desc: String::new(),
            f_category: "field_ops".into(),
            f_city: "Nairobi".into(),
            f_location: String::new(),
            f_ms1_title: "Arrival & verification".into(),
            f_ms1_kes: "1000".into(),
            f_ms2_title: "Completion & photo proof".into(),
            f_ms2_kes: "1500".into(),
            f_auto_fund: true,
            proof_notes: String::new(),
            proof_file: String::new(),
            dep_kes: "5000".into(),
            dep_ref: String::new(),
            confirm_code: String::new(),
            exported_csv: String::new(),
            op_name: String::new(),
            op_email: String::new(),
            op_phone: "+2547".into(),
            op_region: "nairobi".into(),
            op_caps: "jobs.local@1,fulfill.food@1,fulfill.ride@1,fulfill.shop@1,human.fulfill@1".into(),
            toast: None,
            tx,
            rx,
            last_refresh: Instant::now() - Duration::from_secs(60),
        };
        app.refresh_async();
        app
    }

    fn refresh_async(&mut self) {
        self.last_refresh = Instant::now();
        let tx = self.tx.clone();
        let acct = self.account_id.clone();
        thread::spawn(move || {
            let jobs_ep = ensure_cell_started("ce-jobs", "jobs.local.cell.json", "CE_JOBS_URL")
                .unwrap_or_default();
            let mail_ep = ensure_cell_started("ce-mail-server", "mail.server.local.cell.json", "CE_MAIL_SERVER_URL")
                .unwrap_or_default();
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(2))
                .timeout_read(Duration::from_secs(3))
                .build();
            let mut snap = JobsSnap {
                jobs_endpoint: jobs_ep.clone(),
                mail_endpoint: mail_ep.clone(),
                ..Default::default()
            };
            if !jobs_ep.is_empty() {
                if let Ok(r) = agent.get(&format!("{}/v1/status", jobs_ep)).call() {
                    if let Ok(v) = r.into_json::<Value>() {
                        snap.wal_seq = v["wal_seq"].as_u64().unwrap_or(0);
                        snap.active_escrow_kes = v["active_escrow_kes"].as_str().unwrap_or("0.00").into();
                    }
                }
                if let Ok(r) = agent.get(&format!("{}/v1/jobs", jobs_ep)).call() {
                    if let Ok(v) = r.into_json::<Value>() {
                        snap.jobs = serde_json::from_value(v["jobs"].clone()).unwrap_or_default();
                    }
                }
                if let Ok(r) = agent.get(&format!("{}/v1/payouts", jobs_ep)).call() {
                    if let Ok(v) = r.into_json::<Value>() {
                        snap.payouts = serde_json::from_value(v["payouts"].clone()).unwrap_or_default();
                    }
                }
                if let Ok(r) = agent.get(&format!("{}/v1/wallets", jobs_ep)).call() {
                    if let Ok(v) = r.into_json::<Value>() {
                        if let Some(w) = v["wallets"].get(&acct) {
                            snap.my_wallet = serde_json::from_value(w.clone()).unwrap_or_default();
                        }
                    }
                }
            }
            if !mail_ep.is_empty() {
                if let Ok(r) = agent.get(&format!("{}/v1/operators", mail_ep)).call() {
                    if let Ok(v) = r.into_json::<Value>() {
                        snap.operators = v["operators"].as_array().cloned().unwrap_or_default();
                    }
                }
                if let Ok(r) = agent.get(&format!("{}/v1/dispatches", mail_ep)).call() {
                    if let Ok(v) = r.into_json::<Value>() {
                        snap.dispatches = v["dispatches"].as_array().cloned().unwrap_or_default();
                    }
                }
            }
            let _ = tx.send(BgEvent::Snap(snap));
        });
    }

    fn post_json(&self, base: String, path: &str, payload: Value, ok_msg: &str) {
        let tx = self.tx.clone();
        let url = format!("{}{}", base.trim_end_matches('/'), path);
        let ok_s = ok_msg.to_string();
        thread::spawn(move || {
            if base.is_empty() {
                let _ = tx.send(BgEvent::Toast {
                    ok: false,
                    msg: "Target cell not running; start ce-jobs / ce-mail-server first.".into(),
                });
                return;
            }
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(3))
                .timeout_read(Duration::from_secs(8))
                .build();
            match agent.post(&url).send_json(payload) {
                Ok(resp) => {
                    let body: Value = resp.into_json().unwrap_or_default();
                    if let Some(csv) = body["csv"].as_str() {
                        let _ = tx.send(BgEvent::ExportedCsv(csv.to_string()));
                    }
                    let _ = tx.send(BgEvent::Toast {
                        ok: true,
                        msg: ok_s,
                    });
                }
                Err(ureq::Error::Status(_, resp)) => {
                    let err_v: Value = resp.into_json().unwrap_or_default();
                    let err_s = err_v["error"].as_str().unwrap_or("request rejected");
                    let _ = tx.send(BgEvent::Toast {
                        ok: false,
                        msg: format!("Rejected: {}", err_s),
                    });
                }
                Err(e) => {
                    let _ = tx.send(BgEvent::Toast {
                        ok: false,
                        msg: format!("Network error: {}", e),
                    });
                }
            }
        });
    }
}

impl eframe::App for JobsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                BgEvent::Snap(s) => self.snap = s,
                BgEvent::Toast { ok, msg } => {
                    self.toast = Some((ok, msg, Instant::now()));
                    self.refresh_async();
                }
                BgEvent::ExportedCsv(csv) => self.exported_csv = csv,
            }
        }
        if self.last_refresh.elapsed() > Duration::from_secs(8) {
            self.refresh_async();
        }
        theme::apply_visuals(ctx, self.theme_mode);

        egui::TopBottomPanel::top("jobs_top")
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_rail())
                    .stroke(egui::Stroke::new(1.0, theme::border()))
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("ce-net Physical Jobs & Real-World Earning")
                            .size(16.0)
                            .strong()
                            .color(theme::ink()),
                    );
                    ui.label(
                        egui::RichText::new("jobs.local@1 · Escrow + M-Pesa/USD + Human Dispatch")
                            .size(11.5)
                            .color(theme::ink_soft()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let tlabel = if self.theme_mode.is_dark() { "Light" } else { "Dark" };
                        if ui.button(tlabel).clicked() {
                            self.theme_mode = self.theme_mode.toggled();
                            theme::save_os_theme(self.theme_mode, true);
                        }
                        if ui.button("Refresh").clicked() {
                            self.refresh_async();
                        }
                        let live = !self.snap.jobs_endpoint.is_empty();
                        ui.label(
                            egui::RichText::new(if live {
                                format!("LIVE · WAL #{}", self.snap.wal_seq)
                            } else {
                                "CELL OFFLINE".into()
                            })
                            .size(11.5)
                            .strong()
                            .color(if live { theme::emerald() } else { theme::amber() }),
                        );
                    });
                });
            });

        egui::SidePanel::left("jobs_rail")
            .exact_width(196.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_panel())
                    .stroke(egui::Stroke::new(1.0, theme::border()))
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| {
                let tabs = [
                    (JobsTab::Board, "Physical Jobs", format!("{}", self.snap.jobs.len())),
                    (JobsTab::PostJob, "Post Job + Escrow", "+".into()),
                    (JobsTab::PayoutsWallet, "Wallet & Payouts", format!("{}", self.snap.payouts.len())),
                    (JobsTab::OperatorsDispatch, "Operators & Mail", format!("{}", self.snap.operators.len())),
                ];
                for (t, label, badge) in tabs {
                    let sel = self.tab == t;
                    let resp = egui::Frame::new()
                        .fill(if sel { theme::bg_sel() } else { theme::bg_card() })
                        .stroke(egui::Stroke::new(1.0, if sel { theme::border_gold() } else { theme::border() }))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 9))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(label)
                                        .size(13.0)
                                        .strong()
                                        .color(if sel { theme::amber() } else { theme::ink() }),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(egui::RichText::new(badge).size(11.0).color(theme::cyan()));
                                });
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if resp.clicked() {
                        self.tab = t;
                    }
                    ui.add_space(6.0);
                }

                ui.add_space(12.0);
                egui::Frame::new()
                    .fill(theme::bg_card())
                    .stroke(egui::Stroke::new(1.0, theme::border()))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("My Account").strong().size(12.0).color(theme::ink()));
                        ui.label(egui::RichText::new(&self.account_id).size(10.5).color(theme::ink_dim()));
                        ui.label(
                            egui::RichText::new(format!("Available: {}", fmt_kes(self.snap.my_wallet.available_kes_cents)))
                                .size(11.5)
                                .color(theme::emerald()),
                        );
                        ui.label(
                            egui::RichText::new(format!("In Escrow: {}", fmt_kes(self.snap.my_wallet.in_escrow_kes_cents)))
                                .size(11.5)
                                .color(theme::amber()),
                        );
                        ui.label(
                            egui::RichText::new(format!("Earned: {}", fmt_kes(self.snap.my_wallet.total_earned_kes_cents)))
                                .size(11.5)
                                .color(theme::cyan()),
                        );
                    });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::bg_ground()).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                if let Some((ok, ref msg, when)) = self.toast.clone() {
                    if when.elapsed() < Duration::from_secs(7) {
                        let col = if ok { theme::emerald() } else { theme::amber() };
                        egui::Frame::new()
                            .fill(col.gamma_multiply(0.14))
                            .stroke(egui::Stroke::new(1.0, col))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new(msg).color(col).strong());
                            });
                        ui.add_space(8.0);
                    }
                }

                egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                    JobsTab::Board => self.ui_board(ui),
                    JobsTab::PostJob => self.ui_post_job(ui),
                    JobsTab::PayoutsWallet => self.ui_wallet(ui),
                    JobsTab::OperatorsDispatch => self.ui_operators(ui),
                });
            });

        ctx.request_repaint_after(Duration::from_millis(500));
    }
}

impl JobsApp {
    fn ui_board(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("City Filter:").strong());
            for city in ["All", "Nairobi", "Mombasa", "Stockholm", "Global"] {
                if ui.selectable_label(self.city_filter == city, city).clicked() {
                    self.city_filter = city.into();
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("My M-Pesa/Phone:");
            ui.add(egui::TextEdit::singleline(&mut self.user_phone).desired_width(140.0));
            ui.label("Rail:");
            ui.selectable_value(&mut self.payout_rail, "mpesa".into(), "M-Pesa");
            ui.selectable_value(&mut self.payout_rail, "usd".into(), "USD");
            ui.label("Proof Notes:");
            ui.add(egui::TextEdit::singleline(&mut self.proof_notes).hint_text("On-site proof summary").desired_width(160.0));
            ui.label("Proof File:");
            ui.add(egui::TextEdit::singleline(&mut self.proof_file).hint_text("/path/to/photo.jpg").desired_width(150.0));
        });
        ui.add_space(8.0);

        let jobs = self.snap.jobs.clone();
        if jobs.is_empty() {
            ui.label("No physical jobs yet. Click 'Post Job + Escrow' to post a real Nairobi or global physical task.");
            return;
        }
        for job in jobs {
            if self.city_filter != "All"
                && !job.city.eq_ignore_ascii_case(&self.city_filter)
            {
                continue;
            }
            egui::Frame::new()
                .fill(theme::bg_card())
                .stroke(egui::Stroke::new(1.0, theme::border()))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&job.title).size(14.5).strong().color(theme::ink()));
                        ui.label(
                            egui::RichText::new(format!("[{} · {}]", job.city, job.status.to_uppercase()))
                                .size(11.5)
                                .color(theme::amber()),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} ({})",
                                    fmt_kes(job.total_kes_cents),
                                    fmt_usd(job.total_usd_cents)
                                ))
                                .strong()
                                .color(theme::emerald()),
                            );
                        });
                    });
                    ui.label(egui::RichText::new(&job.description).color(theme::ink_soft()));
                    ui.label(
                        egui::RichText::new(format!(
                            "ID: {} · Location: {} · Escrow Locked: {} · Released: {} · Operator: {}",
                            job.id,
                            job.location,
                            fmt_kes(job.escrow_locked_kes_cents),
                            fmt_kes(job.escrow_released_kes_cents),
                            if job.assigned_operator_name.is_empty() {
                                "Unclaimed"
                            } else {
                                &job.assigned_operator_name
                            }
                        ))
                        .size(11.0)
                        .color(theme::ink_dim()),
                    );
                    ui.horizontal(|ui| {
                        if job.status == "open_unfunded" && ui.button("Lock Escrow from Wallet").clicked() {
                            self.post_json(
                                self.snap.jobs_endpoint.clone(),
                                &format!("/v1/jobs/{}/fund", job.id),
                                json!({}),
                                &format!("Funded escrow for {}", job.id),
                            );
                        }
                        if (job.status == "funded" || job.status == "open_unfunded")
                            && job.assigned_operator_id.is_empty()
                            && ui.button("Claim Physical Job").clicked()
                        {
                            self.post_json(
                                self.snap.jobs_endpoint.clone(),
                                &format!("/v1/jobs/{}/claim", job.id),
                                json!({
                                    "operator_id": self.account_id,
                                    "operator_name": self.user_name,
                                    "operator_email": self.user_email,
                                    "operator_phone": self.user_phone,
                                    "payout_rail": self.payout_rail,
                                }),
                                &format!("Claimed job {} & dispatched confirmation!", job.id),
                            );
                        }
                    });
                    ui.add_space(4.0);
                    for ms in &job.milestones {
                        ui.horizontal(|ui| {
                            ui.label(format!(
                                "• {} ({}) — {} [{}]",
                                ms.id,
                                ms.title,
                                fmt_kes(ms.amount_kes_cents),
                                ms.status
                            ));
                            if ms.status == "pending" && !job.assigned_operator_id.is_empty() {
                                if ui.button("Submit Proof").clicked() {
                                    self.post_json(
                                        self.snap.jobs_endpoint.clone(),
                                        &format!("/v1/jobs/{}/milestones/{}/submit", job.id, ms.id),
                                        json!({
                                            "operator_id": job.assigned_operator_id,
                                            "proof_notes": if self.proof_notes.trim().is_empty() { "Completed on-site" } else { self.proof_notes.trim() },
                                            "proof_file": self.proof_file.trim(),
                                        }),
                                        &format!("Submitted proof for {}/{}", job.id, ms.id),
                                    );
                                }
                            }
                            if (ms.status == "submitted" || ms.status == "pending")
                                && !job.assigned_operator_id.is_empty()
                                && job.escrow_locked_kes_cents >= ms.amount_kes_cents
                            {
                                if ui.button("Approve & Release Payout").clicked() {
                                    self.post_json(
                                        self.snap.jobs_endpoint.clone(),
                                        &format!("/v1/jobs/{}/milestones/{}/release", job.id, ms.id),
                                        json!({"approver": self.account_id}),
                                        &format!("Released payout for {}/{}!", job.id, ms.id),
                                    );
                                }
                            }
                        });
                    }
                });
            ui.add_space(8.0);
        }
    }

    fn ui_post_job(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Post Real Physical Job (Auto-Dispatches to Leif, Operators & Kindly)").size(15.0).strong());
        ui.add_space(6.0);
        egui::Grid::new("post_job_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Job Title:");
            ui.add(egui::TextEdit::singleline(&mut self.f_title).desired_width(360.0));
            ui.end_row();
            ui.label("Category:");
            ui.add(egui::TextEdit::singleline(&mut self.f_category).desired_width(200.0));
            ui.end_row();
            ui.label("City / Region:");
            ui.add(egui::TextEdit::singleline(&mut self.f_city).desired_width(200.0));
            ui.end_row();
            ui.label("Exact Location:");
            ui.add(egui::TextEdit::singleline(&mut self.f_location).desired_width(360.0));
            ui.end_row();
            ui.label("Description:");
            ui.add(egui::TextEdit::multiline(&mut self.f_desc).desired_width(360.0).desired_rows(3));
            ui.end_row();
            ui.label("Milestone 1 (Title / KES):");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.f_ms1_title).desired_width(240.0));
                ui.add(egui::TextEdit::singleline(&mut self.f_ms1_kes).desired_width(90.0));
            });
            ui.end_row();
            ui.label("Milestone 2 (Optional):");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.f_ms2_title).desired_width(240.0));
                ui.add(egui::TextEdit::singleline(&mut self.f_ms2_kes).desired_width(90.0));
            });
            ui.end_row();
            ui.label("Lock Escrow Now:");
            ui.checkbox(&mut self.f_auto_fund, "Deduct full budget into milestone escrow immediately");
            ui.end_row();
        });
        ui.add_space(10.0);
        if ui.button("Post Physical Job & Dispatch Humans").clicked() {
            let mut milestones = Vec::new();
            if let Ok(v1) = self.f_ms1_kes.trim().parse::<f64>() {
                if v1 > 0.0 {
                    milestones.push(json!({"title": self.f_ms1_title, "amount_kes": v1}));
                }
            }
            if let Ok(v2) = self.f_ms2_kes.trim().parse::<f64>() {
                if v2 > 0.0 && !self.f_ms2_title.trim().is_empty() {
                    milestones.push(json!({"title": self.f_ms2_title, "amount_kes": v2}));
                }
            }
            self.post_json(
                self.snap.jobs_endpoint.clone(),
                "/v1/jobs",
                json!({
                    "title": self.f_title,
                    "description": self.f_desc,
                    "category": self.f_category,
                    "city": self.f_city,
                    "location": self.f_location,
                    "currency": "KES",
                    "requester_id": self.account_id,
                    "requester_name": self.user_name,
                    "requester_email": self.user_email,
                    "requester_phone": self.user_phone,
                    "auto_fund": self.f_auto_fund,
                    "milestones": milestones,
                }),
                "Physical job posted & dispatched to Leif + operators + Kindly!",
            );
        }
    }

    fn ui_wallet(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Wallet Deposit (Verified M-Pesa / USD Receipt)").size(15.0).strong());
        ui.horizontal(|ui| {
            ui.label("Amount KES:");
            ui.add(egui::TextEdit::singleline(&mut self.dep_kes).desired_width(100.0));
            ui.label("M-Pesa/USD Receipt Ref:");
            ui.add(egui::TextEdit::singleline(&mut self.dep_ref).desired_width(140.0));
            if ui.button("Credit Verified Deposit").clicked() {
                let amt = self.dep_kes.trim().parse::<f64>().unwrap_or(0.0);
                self.post_json(
                    self.snap.jobs_endpoint.clone(),
                    "/v1/wallet/deposit",
                    json!({
                        "account_id": self.account_id,
                        "amount_kes": amt,
                        "receipt_ref": self.dep_ref,
                        "rail": "mpesa",
                    }),
                    "Deposit credited to escrow wallet!",
                );
            }
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("M-Pesa / USD Payout Queue").size(15.0).strong());
            if ui.button("Export Queued Payout Batch (CSV)").clicked() {
                self.post_json(
                    self.snap.jobs_endpoint.clone(),
                    "/v1/payouts/export",
                    json!({"only_queued": true}),
                    "Exported M-Pesa payout CSV batch!",
                );
            }
        });
        if !self.exported_csv.is_empty() {
            ui.add(egui::TextEdit::multiline(&mut self.exported_csv).desired_rows(4).desired_width(f32::INFINITY));
        }
        ui.horizontal(|ui| {
            ui.label("M-Pesa Receipt Code to Confirm:");
            ui.add(egui::TextEdit::singleline(&mut self.confirm_code).desired_width(150.0));
        });
        for p in self.snap.payouts.clone() {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{} · {} ({}) · {} / {} · [{}] {}",
                    p.payout_id,
                    p.operator_name,
                    p.destination,
                    fmt_kes(p.amount_kes_cents),
                    fmt_usd(p.amount_usd_cents),
                    p.status,
                    p.receipt_code
                ));
                if p.status != "confirmed_paid" && ui.button("Mark Paid").clicked() {
                    self.post_json(
                        self.snap.jobs_endpoint.clone(),
                        &format!("/v1/payouts/{}/confirm", p.payout_id),
                        json!({"receipt_code": self.confirm_code, "confirmed_by": self.account_id}),
                        &format!("Confirmed payout {}", p.payout_id),
                    );
                }
            });
        }
    }

    fn ui_operators(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Register Real Human Operator (mail.server.local@1)").size(15.0).strong());
        egui::Grid::new("op_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Name:");
            ui.add(egui::TextEdit::singleline(&mut self.op_name).desired_width(240.0));
            ui.end_row();
            ui.label("Email:");
            ui.add(egui::TextEdit::singleline(&mut self.op_email).desired_width(240.0));
            ui.end_row();
            ui.label("M-Pesa Phone:");
            ui.add(egui::TextEdit::singleline(&mut self.op_phone).desired_width(180.0));
            ui.end_row();
            ui.label("Regions (comma):");
            ui.add(egui::TextEdit::singleline(&mut self.op_region).desired_width(240.0));
            ui.end_row();
            ui.label("Capabilities:");
            ui.add(egui::TextEdit::singleline(&mut self.op_caps).desired_width(360.0));
            ui.end_row();
        });
        if ui.button("Register Operator").clicked() {
            let regions: Vec<String> = self.op_region.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            let caps: Vec<String> = self.op_caps.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            self.post_json(
                self.snap.mail_endpoint.clone(),
                "/v1/operators",
                json!({
                    "id": "",
                    "name": self.op_name,
                    "email": self.op_email,
                    "mpesa_phone": self.op_phone,
                    "regions": regions,
                    "capabilities": caps,
                    "active": true,
                    "role": "operator",
                }),
                "Registered local operator in mail.server.local@1!",
            );
        }
        ui.add_space(10.0);
        ui.label(egui::RichText::new("Active Operators (Auto-Emailed on Dispatches)").strong());
        for op in &self.snap.operators {
            ui.label(format!(
                "• {} <{}> · {} · regions={}",
                op["name"].as_str().unwrap_or(""),
                op["email"].as_str().unwrap_or(""),
                op["role"].as_str().unwrap_or(""),
                op["regions"]
            ));
        }
        ui.add_space(10.0);
        ui.label(egui::RichText::new("Recent Email & Kindly Dispatches").strong());
        for d in self.snap.dispatches.iter().rev().take(15) {
            ui.label(format!(
                "• [{}] {} -> {:?} (Kindly={})",
                d["capability"].as_str().unwrap_or(""),
                d["subject"].as_str().unwrap_or(""),
                d["recipients"],
                d["kindly"]["inbox_written"].as_bool().unwrap_or(false)
            ));
        }
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 740.0])
            .with_title("ce-net Physical Jobs & Earning (jobs.local@1)"),
        ..Default::default()
    };
    eframe::run_native(
        "ce-jobs-app",
        options,
        Box::new(|_cc| Ok(Box::new(JobsApp::new()))),
    )
}
