//! [neon] Reusable Native Rust Mini-App Super-App OS Tab (`superapp_tab.rs`)
//!
//! ZERO MOCKS: connects dynamically via `/run/ce-os/cell-registry/` to live:
//! - `fulfill.shop@1`   (Taobao-style local marketplace + merchant listings)
//! - `fulfill.food@1`   (Meituan-style food & grocery delivery)
//! - `fulfill.ride@1`   (Taxi / Boda-Boda / Courier dispatch)
//! - `human.fulfill@1`  (Universal ce-net human capability bridge -> Leif + Operators + Kindly)
//! - `wallet.superapp@1`(Alipay / M-Pesa wallet, escrow hold/release/refund & cashout)
//! - `jobs.local@1`     (Quick launch into Physical Jobs & Real-World Earning)

use crate::theme;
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

fn home_dir() -> PathBuf {
    PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/home/defab".into()))
}

fn resolve_fulfill_endpoint() -> Option<String> {
    if let Ok(v) = env::var("CE_FULFILL_URL") {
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
        for fname in ["human.fulfill.cell.json", "fulfill.shop.cell.json"] {
            let p = dir.join(fname);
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
    }
    None
}

fn ensure_fulfill_cell() -> Option<String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(500))
        .timeout_read(Duration::from_millis(800))
        .build();
    if let Some(ep) = resolve_fulfill_endpoint() {
        if agent.get(&format!("{}/health", ep)).call().is_ok() {
            return Some(ep);
        }
    }
    for bin in [
        "/usr/local/bin/ce-fulfill".to_string(),
        home_dir()
            .join(".local/bin/ce-fulfill")
            .to_string_lossy()
            .to_string(),
        "ce-fulfill".to_string(),
    ] {
        if Command::new(&bin).arg("serve").spawn().is_ok() {
            for _ in 0..10 {
                thread::sleep(Duration::from_millis(150));
                if let Some(ep) = resolve_fulfill_endpoint() {
                    return Some(ep);
                }
            }
            break;
        }
    }
    resolve_fulfill_endpoint()
}

fn fmt_kes(cents: i64) -> String {
    format!("KES {:.2}", cents as f64 / 100.0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SuperMiniApp {
    Shop,
    Food,
    Ride,
    HumanFulfill,
    WalletOrders,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ListingRow {
    id: String,
    title: String,
    category: String,
    merchant_name: String,
    city: String,
    price_kes_cents: i64,
    stock_qty: u32,
    description: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct OrderRow {
    id: String,
    capability: String,
    title: String,
    city: String,
    address: String,
    amount_kes_cents: i64,
    payment_mode: String,
    escrow_locked_kes_cents: i64,
    status: String,
    #[serde(default)]
    linked_job_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct WalletSnap {
    available_kes_cents: i64,
    escrow_kes_cents: i64,
    merchant_earned_kes_cents: i64,
    withdrawn_kes_cents: i64,
}

#[derive(Clone, Debug, Default)]
struct SuperSnap {
    endpoint: String,
    mail_connected: bool,
    wal_seq: u64,
    listings: Vec<ListingRow>,
    orders: Vec<OrderRow>,
    wallet: WalletSnap,
}

enum SuperBg {
    Snap(SuperSnap),
    Toast { ok: bool, msg: String },
}

pub struct SuperAppState {
    mini: SuperMiniApp,
    customer_id: String,
    customer_name: String,
    customer_phone: String,
    city: String,
    delivery_address: String,
    payment_mode: String, // "escrow_wallet" | "mpesa_on_delivery"
    // Food form
    food_restaurant: String,
    food_items: String,
    food_kes: String,
    // Ride form
    ride_vehicle: String,
    ride_pickup: String,
    ride_dropoff: String,
    ride_kes: String,
    // Shop add-listing form
    new_item_title: String,
    new_item_merchant: String,
    new_item_kes: String,
    new_item_qty: String,
    // Human fulfill form
    hf_title: String,
    hf_instructions: String,
    hf_budget_kes: String,
    hf_also_job: bool,
    // Wallet deposit / withdraw
    dep_kes: String,
    dep_ref: String,
    wd_kes: String,
    wd_dest: String,
    // Live state
    snap: SuperSnap,
    toast: Option<(bool, String, Instant)>,
    last_refresh: Instant,
    tx: Sender<SuperBg>,
    rx: Receiver<SuperBg>,
}

impl SuperAppState {
    pub fn new(customer_id: String, customer_name: String, customer_phone: String) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut st = Self {
            mini: SuperMiniApp::Shop,
            customer_id: if customer_id.trim().is_empty() {
                "ce-user-local".into()
            } else {
                customer_id
            },
            customer_name: if customer_name.trim().is_empty() {
                "ce-os User".into()
            } else {
                customer_name
            },
            customer_phone: if customer_phone.trim().is_empty() {
                "+2547".into()
            } else {
                customer_phone
            },
            city: "Nairobi".into(),
            delivery_address: "Westlands, Nairobi".into(),
            payment_mode: "escrow_wallet".into(),
            food_restaurant: "Java House Westlands".into(),
            food_items: "".into(),
            food_kes: "1200".into(),
            ride_vehicle: "boda".into(),
            ride_pickup: "Westlands".into(),
            ride_dropoff: "Kilimani".into(),
            ride_kes: "300".into(),
            new_item_title: String::new(),
            new_item_merchant: String::new(),
            new_item_kes: "1500".into(),
            new_item_qty: "5".into(),
            hf_title: String::new(),
            hf_instructions: String::new(),
            hf_budget_kes: "1500".into(),
            hf_also_job: true,
            dep_kes: "5000".into(),
            dep_ref: String::new(),
            wd_kes: "1000".into(),
            wd_dest: "+2547".into(),
            snap: SuperSnap::default(),
            toast: None,
            last_refresh: Instant::now() - Duration::from_secs(60),
            tx,
            rx,
        };
        st.refresh_async();
        st
    }

    pub fn refresh_async(&mut self) {
        self.last_refresh = Instant::now();
        let tx = self.tx.clone();
        let cid = self.customer_id.clone();
        thread::spawn(move || {
            let ep = ensure_fulfill_cell().unwrap_or_default();
            let mut snap = SuperSnap {
                endpoint: ep.clone(),
                ..Default::default()
            };
            if !ep.is_empty() {
                let agent = ureq::AgentBuilder::new()
                    .timeout_connect(Duration::from_secs(2))
                    .timeout_read(Duration::from_secs(3))
                    .build();
                if let Ok(r) = agent.get(&format!("{}/v1/status", ep)).call() {
                    if let Ok(v) = r.into_json::<Value>() {
                        snap.mail_connected = v["mail_server_connected"].as_bool().unwrap_or(false);
                        snap.wal_seq = v["wal_seq"].as_u64().unwrap_or(0);
                    }
                }
                if let Ok(r) = agent.get(&format!("{}/v1/shop/listings", ep)).call() {
                    if let Ok(v) = r.into_json::<Value>() {
                        snap.listings = serde_json::from_value(v["listings"].clone()).unwrap_or_default();
                    }
                }
                if let Ok(r) = agent.get(&format!("{}/v1/orders", ep)).call() {
                    if let Ok(v) = r.into_json::<Value>() {
                        snap.orders = serde_json::from_value(v["orders"].clone()).unwrap_or_default();
                    }
                }
                if let Ok(r) = agent.get(&format!("{}/v1/wallet/accounts", ep)).call() {
                    if let Ok(v) = r.into_json::<Value>() {
                        if let Some(w) = v["wallets"].get(&cid) {
                            snap.wallet = serde_json::from_value(w.clone()).unwrap_or_default();
                        }
                    }
                }
            }
            let _ = tx.send(SuperBg::Snap(snap));
        });
    }

    fn post_action(&self, path: &str, payload: Value, ok_msg: &str) {
        let tx = self.tx.clone();
        let ep = self.snap.endpoint.clone();
        let p = path.to_string();
        let msg = ok_msg.to_string();
        thread::spawn(move || {
            let base = if ep.is_empty() {
                ensure_fulfill_cell().unwrap_or_default()
            } else {
                ep
            };
            if base.is_empty() {
                let _ = tx.send(SuperBg::Toast {
                    ok: false,
                    msg: "ce-fulfill cell not running — start ce-fulfill serve.".into(),
                });
                return;
            }
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(3))
                .timeout_read(Duration::from_secs(8))
                .build();
            let url = format!("{}{}", base.trim_end_matches('/'), p);
            match agent.post(&url).send_json(payload) {
                Ok(_) => {
                    let _ = tx.send(SuperBg::Toast { ok: true, msg });
                }
                Err(ureq::Error::Status(_, resp)) => {
                    let v: Value = resp.into_json().unwrap_or_default();
                    let err = v["error"].as_str().unwrap_or("request rejected");
                    let _ = tx.send(SuperBg::Toast {
                        ok: false,
                        msg: format!("Rejected: {}", err),
                    });
                }
                Err(e) => {
                    let _ = tx.send(SuperBg::Toast {
                        ok: false,
                        msg: format!("Error: {}", e),
                    });
                }
            }
        });
    }

    pub fn render(&mut self, ui: &mut egui::Ui) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                SuperBg::Snap(s) => self.snap = s,
                SuperBg::Toast { ok, msg } => {
                    self.toast = Some((ok, msg, Instant::now()));
                    self.refresh_async();
                }
            }
        }
        if self.last_refresh.elapsed() > Duration::from_secs(8) {
            self.refresh_async();
        }

        // Top header strip
        egui::Frame::new()
            .fill(theme::bg_card())
            .stroke(egui::Stroke::new(1.0, theme::border()))
            .corner_radius(10.0)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("ce-net Super-App · Daily Life & Real Human Fulfillment")
                            .size(15.5)
                            .strong()
                            .color(theme::ink()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Open Physical Jobs App").clicked() {
                            let _ = Command::new("/usr/local/bin/ce-jobs-app")
                                .spawn()
                                .or_else(|_| Command::new("ce-jobs-app").spawn());
                        }
                        if ui.button("Refresh").clicked() {
                            self.refresh_async();
                        }
                        let live = !self.snap.endpoint.is_empty();
                        ui.label(
                            egui::RichText::new(if live {
                                format!(
                                    "LIVE · Wallet {} · Escrow {} · Mail {}",
                                    fmt_kes(self.snap.wallet.available_kes_cents),
                                    fmt_kes(self.snap.wallet.escrow_kes_cents),
                                    if self.snap.mail_connected { "ON" } else { "LOCAL" }
                                )
                            } else {
                                "Starting ce-fulfill cell...".into()
                            })
                            .size(11.5)
                            .color(if live { theme::emerald() } else { theme::amber() }),
                        );
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    for (m, label) in [
                        (SuperMiniApp::Shop, "Taobao Local Shop (fulfill.shop@1)"),
                        (SuperMiniApp::Food, "Meituan Food (fulfill.food@1)"),
                        (SuperMiniApp::Ride, "Taxi / Boda (fulfill.ride@1)"),
                        (SuperMiniApp::HumanFulfill, "Human Bridge (human.fulfill@1)"),
                        (SuperMiniApp::WalletOrders, "Alipay/M-Pesa Wallet & Orders"),
                    ] {
                        let sel = self.mini == m;
                        if ui
                            .selectable_label(sel, egui::RichText::new(label).strong().size(12.0))
                            .clicked()
                        {
                            self.mini = m;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("City:");
                    ui.add(egui::TextEdit::singleline(&mut self.city).desired_width(90.0));
                    ui.label("Address:");
                    ui.add(egui::TextEdit::singleline(&mut self.delivery_address).desired_width(180.0));
                    ui.label("Phone:");
                    ui.add(egui::TextEdit::singleline(&mut self.customer_phone).desired_width(120.0));
                    ui.label("Pay:");
                    ui.selectable_value(&mut self.payment_mode, "escrow_wallet".into(), "Escrow Wallet");
                    ui.selectable_value(&mut self.payment_mode, "mpesa_on_delivery".into(), "M-Pesa on Delivery");
                });
            });

        if let Some((ok, ref msg, when)) = self.toast.clone() {
            if when.elapsed() < Duration::from_secs(7) {
                ui.add_space(6.0);
                let col = if ok { theme::emerald() } else { theme::amber() };
                egui::Frame::new()
                    .fill(col.gamma_multiply(0.14))
                    .stroke(egui::Stroke::new(1.0, col))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(msg).color(col).strong());
                    });
            }
        }

        ui.add_space(10.0);
        egui::ScrollArea::vertical().show(ui, |ui| match self.mini {
            SuperMiniApp::Shop => self.ui_shop(ui),
            SuperMiniApp::Food => self.ui_food(ui),
            SuperMiniApp::Ride => self.ui_ride(ui),
            SuperMiniApp::HumanFulfill => self.ui_human_fulfill(ui),
            SuperMiniApp::WalletOrders => self.ui_wallet_orders(ui),
        });
    }

    fn ui_shop(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Taobao-Style Local Marketplace · Live Inventory (fulfill.shop@1)").size(14.0).strong());
        ui.add_space(4.0);
        for item in self.snap.listings.clone() {
            egui::Frame::new()
                .fill(theme::bg_card())
                .stroke(egui::Stroke::new(1.0, theme::border()))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&item.title).strong().size(13.5));
                        ui.label(egui::RichText::new(format!("[{} · Stock {}]", item.city, item.stock_qty)).color(theme::ink_soft()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if item.stock_qty > 0 && ui.button("Order Now (Dispatch Human)").clicked() {
                                self.post_action(
                                    "/v1/fulfill/shop/order",
                                    json!({
                                        "listing_id": item.id,
                                        "qty": 1,
                                        "delivery_address": self.delivery_address,
                                        "city": self.city,
                                        "customer_id": self.customer_id,
                                        "customer_name": self.customer_name,
                                        "customer_phone": self.customer_phone,
                                        "payment_mode": self.payment_mode,
                                    }),
                                    &format!("Submitted fulfill.shop@1 order for {} -> emailed Leif + operator + Kindly!", item.title),
                                );
                            }
                            ui.label(egui::RichText::new(fmt_kes(item.price_kes_cents)).strong().color(theme::emerald()));
                        });
                    });
                    ui.label(egui::RichText::new(format!("{} · Merchant: {}", item.description, item.merchant_name)).size(11.5).color(theme::ink_dim()));
                });
            ui.add_space(6.0);
        }

        ui.add_space(8.0);
        ui.label(egui::RichText::new("Add Local Merchant Listing").strong());
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_item_title).hint_text("Item title").desired_width(180.0));
            ui.add(egui::TextEdit::singleline(&mut self.new_item_merchant).hint_text("Shop / Merchant").desired_width(140.0));
            ui.add(egui::TextEdit::singleline(&mut self.new_item_kes).hint_text("KES").desired_width(70.0));
            ui.add(egui::TextEdit::singleline(&mut self.new_item_qty).hint_text("Qty").desired_width(50.0));
            if ui.button("Publish Listing").clicked() {
                self.post_action(
                    "/v1/shop/listings",
                    json!({
                        "title": self.new_item_title,
                        "merchant_name": self.new_item_merchant,
                        "price_kes": self.new_item_kes.trim().parse::<f64>().unwrap_or(0.0),
                        "stock_qty": self.new_item_qty.trim().parse::<u64>().unwrap_or(1),
                        "city": self.city,
                    }),
                    "Published local merchant listing!",
                );
            }
        });
    }

    fn ui_food(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Meituan-Style Food & Grocery Delivery (fulfill.food@1)").size(14.0).strong());
        egui::Grid::new("food_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Restaurant / Kitchen:");
            ui.add(egui::TextEdit::singleline(&mut self.food_restaurant).desired_width(300.0));
            ui.end_row();
            ui.label("Order Items:");
            ui.add(egui::TextEdit::multiline(&mut self.food_items).desired_width(300.0).desired_rows(2));
            ui.end_row();
            ui.label("Total Budget (KES):");
            ui.add(egui::TextEdit::singleline(&mut self.food_kes).desired_width(120.0));
            ui.end_row();
        });
        if ui.button("Submit Food Delivery Order -> fulfill.food@1").clicked() {
            self.post_action(
                "/v1/fulfill/food/order",
                json!({
                    "restaurant": self.food_restaurant,
                    "items": self.food_items,
                    "delivery_address": self.delivery_address,
                    "city": self.city,
                    "customer_id": self.customer_id,
                    "customer_name": self.customer_name,
                    "customer_phone": self.customer_phone,
                    "total_kes": self.food_kes.trim().parse::<f64>().unwrap_or(0.0),
                    "payment_mode": self.payment_mode,
                }),
                "Food order submitted to fulfill.food@1 & dispatched to Leif + rider + Kindly!",
            );
        }
    }

    fn ui_ride(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Taxi / Boda-Boda / Courier Dispatch (fulfill.ride@1)").size(14.0).strong());
        ui.horizontal(|ui| {
            ui.label("Vehicle:");
            for v in ["boda", "taxi", "van", "courier"] {
                ui.selectable_value(&mut self.ride_vehicle, v.into(), v.to_uppercase());
            }
        });
        egui::Grid::new("ride_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Pickup:");
            ui.add(egui::TextEdit::singleline(&mut self.ride_pickup).desired_width(300.0));
            ui.end_row();
            ui.label("Dropoff:");
            ui.add(egui::TextEdit::singleline(&mut self.ride_dropoff).desired_width(300.0));
            ui.end_row();
            ui.label("Offered Fare (KES):");
            ui.add(egui::TextEdit::singleline(&mut self.ride_kes).desired_width(120.0));
            ui.end_row();
        });
        if ui.button("Dispatch Ride -> fulfill.ride@1").clicked() {
            self.post_action(
                "/v1/fulfill/ride/order",
                json!({
                    "vehicle": self.ride_vehicle,
                    "pickup": self.ride_pickup,
                    "dropoff": self.ride_dropoff,
                    "city": self.city,
                    "customer_id": self.customer_id,
                    "customer_name": self.customer_name,
                    "customer_phone": self.customer_phone,
                    "fare_kes": self.ride_kes.trim().parse::<f64>().unwrap_or(0.0),
                    "payment_mode": self.payment_mode,
                }),
                "Ride dispatched via fulfill.ride@1 -> emailed Leif + local rider + Kindly!",
            );
        }
    }

    fn ui_human_fulfill(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Invoke Real Human Capability (human.fulfill@1 -> Leif, Foreman & Operators)").size(14.0).strong());
        ui.label(egui::RichText::new("Whenever an AI or app cannot complete a physical step itself, invoke human.fulfill@1 so real humans execute it via email + Kindly + jobs.local@1.").size(11.5).color(theme::ink_soft()));
        egui::Grid::new("hf_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Task Title:");
            ui.add(egui::TextEdit::singleline(&mut self.hf_title).desired_width(340.0));
            ui.end_row();
            ui.label("Exact Instructions:");
            ui.add(egui::TextEdit::multiline(&mut self.hf_instructions).desired_width(340.0).desired_rows(3));
            ui.end_row();
            ui.label("Budget / Escrow (KES):");
            ui.add(egui::TextEdit::singleline(&mut self.hf_budget_kes).desired_width(120.0));
            ui.end_row();
            ui.label("Cross-post Physical Job:");
            ui.checkbox(&mut self.hf_also_job, "Also publish as claimable job on jobs.local@1");
            ui.end_row();
        });
        if ui.button("Invoke human.fulfill@1 (Email Leif + Operators + Kindly)").clicked() {
            self.post_action(
                "/v1/human/fulfill",
                json!({
                    "title": self.hf_title,
                    "instructions": self.hf_instructions,
                    "city": self.city,
                    "address": self.delivery_address,
                    "budget_kes": self.hf_budget_kes.trim().parse::<f64>().unwrap_or(0.0),
                    "customer_id": self.customer_id,
                    "customer_name": self.customer_name,
                    "customer_phone": self.customer_phone,
                    "payment_mode": self.payment_mode,
                    "also_post_physical_job": self.hf_also_job,
                }),
                "Invoked human.fulfill@1 -> dispatched to Leif + local operators + Kindly!",
            );
        }
    }

    fn ui_wallet_orders(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Alipay / M-Pesa Wallet & Escrow (SHA-256 WAL Verified)").size(14.0).strong());
        ui.horizontal(|ui| {
            ui.label("Deposit KES:");
            ui.add(egui::TextEdit::singleline(&mut self.dep_kes).desired_width(80.0));
            ui.label("M-Pesa Code:");
            ui.add(egui::TextEdit::singleline(&mut self.dep_ref).desired_width(120.0));
            if ui.button("Deposit").clicked() {
                self.post_action(
                    "/v1/wallet/deposit",
                    json!({
                        "account_id": self.customer_id,
                        "amount_kes": self.dep_kes.trim().parse::<f64>().unwrap_or(0.0),
                        "receipt_ref": self.dep_ref,
                        "rail": "mpesa",
                    }),
                    "Wallet deposit credited!",
                );
            }
        });
        ui.horizontal(|ui| {
            ui.label("Withdraw KES:");
            ui.add(egui::TextEdit::singleline(&mut self.wd_kes).desired_width(80.0));
            ui.label("To M-Pesa:");
            ui.add(egui::TextEdit::singleline(&mut self.wd_dest).desired_width(120.0));
            if ui.button("Queue Cashout").clicked() {
                self.post_action(
                    "/v1/wallet/withdraw",
                    json!({
                        "account_id": self.customer_id,
                        "amount_kes": self.wd_kes.trim().parse::<f64>().unwrap_or(0.0),
                        "destination": self.wd_dest,
                        "rail": "mpesa",
                    }),
                    "Cashout queued & dispatched to Leif + operators!",
                );
            }
        });
        ui.add_space(10.0);
        ui.label(egui::RichText::new("Live Super-App Orders & Escrow Controls").strong());
        for o in self.snap.orders.iter().rev().cloned() {
            egui::Frame::new()
                .fill(theme::bg_card())
                .stroke(egui::Stroke::new(1.0, theme::border()))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(format!("[{}] {}", o.capability, o.title)).strong());
                        ui.label(egui::RichText::new(format!("{} · {}", fmt_kes(o.amount_kes_cents), o.status.to_uppercase())).color(theme::amber()));
                    });
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(format!("ID: {} · {} · Escrow: {}", o.id, o.address, fmt_kes(o.escrow_locked_kes_cents))).size(11.0).color(theme::ink_dim()));
                        if o.status == "dispatched" || o.status == "assigned" {
                            if ui.button("Confirm Delivery (Release Escrow)").clicked() {
                                self.post_action(
                                    &format!("/v1/orders/{}/confirm-delivery", o.id),
                                    json!({}),
                                    &format!("Confirmed delivery & released escrow for {}!", o.id),
                                );
                            }
                            if ui.button("Cancel & Refund").clicked() {
                                self.post_action(
                                    &format!("/v1/orders/{}/cancel", o.id),
                                    json!({}),
                                    &format!("Cancelled & refunded {}!", o.id),
                                );
                            }
                        }
                    });
                });
            ui.add_space(4.0);
        }
    }
}
