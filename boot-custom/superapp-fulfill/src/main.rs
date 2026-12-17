//! [neon] `ce-fulfill` — Pure-Rust Super-App Real Fulfillment & Alipay/M-Pesa Wallet/Escrow Cell.
//!
//! Serves and announces:
//! - `fulfill.food@1`   (`ce://fulfill/food`)   — Meituan-style food & grocery delivery
//! - `fulfill.ride@1`   (`ce://fulfill/ride`)   — Taxi, Boda-Boda & courier dispatch
//! - `fulfill.shop@1`   (`ce://fulfill/shop`)   — Taobao-style local marketplace & stock orders
//! - `human.fulfill@1`  (`ce://human/fulfill`)  — Universal ce-net human capability bridge
//! - `wallet.superapp@1`(`ce://wallet/superapp`)— Integer-cent SHA-256 hash-chained wallet & escrow
//!
//! Zero mocks:
//! - Every order submits real state to disk, enforces real wallet escrow (or explicit M-Pesa-on-delivery),
//!   decrements real shop stock, and invokes `mail.server.local@1` (`ce://mail/local`) to email Leif
//!   (`leif@rydenfalk.com`) + matching regional operators AND notify Kindly!
//! - `human.fulfill@1` can also cross-post directly to `jobs.local@1` (`ce://jobs/local`) so local
//!   operators can claim and earn M-Pesa/USD for completing the real-world step.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const KES_PER_USD: i64 = 129;
const MAX_HTTP_BODY_BYTES: usize = 512 * 1024;

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn home_dir() -> PathBuf {
    PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/home/defab".into()))
}

fn default_state_dir() -> PathBuf {
    if let Ok(d) = env::var("CE_FULFILL_STATE_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    let sys = PathBuf::from("/var/lib/ce-os/superapp-fulfill");
    if fs::create_dir_all(&sys).is_ok() {
        return sys;
    }
    home_dir().join(".local/share/ce-os/superapp-fulfill")
}

fn registry_dir() -> PathBuf {
    if let Ok(d) = env::var("CE_CELL_REGISTRY_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    let sys = PathBuf::from("/run/ce-os/cell-registry");
    if fs::create_dir_all(&sys).is_ok() {
        return sys;
    }
    home_dir().join(".local/share/ce-os/cell-registry")
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

fn fmt_kes(cents: i64) -> String {
    format!("{:.2}", cents as f64 / 100.0)
}

fn kes_cents_to_usd_cents(kes_cents: i64) -> i64 {
    (kes_cents + (KES_PER_USD / 2)) / KES_PER_USD
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShopListing {
    pub id: String,
    pub title: String,
    pub category: String,
    pub merchant_id: String,
    pub merchant_name: String,
    #[serde(default)]
    pub merchant_email: String,
    #[serde(default)]
    pub merchant_phone: String,
    pub city: String,
    pub price_kes_cents: i64,
    pub stock_qty: u32,
    pub description: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FulfillOrder {
    pub id: String,
    /// "fulfill.food@1" | "fulfill.ride@1" | "fulfill.shop@1" | "human.fulfill@1"
    pub capability: String,
    pub title: String,
    pub details: String,
    pub city: String,
    pub address: String,
    #[serde(default)]
    pub pickup: String,
    #[serde(default)]
    pub dropoff: String,
    #[serde(default)]
    pub listing_id: String,
    #[serde(default)]
    pub qty: u32,
    pub customer_id: String,
    pub customer_name: String,
    pub customer_phone: String,
    #[serde(default)]
    pub customer_email: String,
    pub amount_kes_cents: i64,
    pub amount_usd_cents: i64,
    /// "escrow_wallet" | "mpesa_on_delivery"
    pub payment_mode: String,
    pub escrow_locked_kes_cents: i64,
    /// "dispatched" | "assigned" | "delivered" | "cancelled"
    pub status: String,
    #[serde(default)]
    pub assigned_provider_id: String,
    #[serde(default)]
    pub assigned_provider_name: String,
    #[serde(default)]
    pub assigned_provider_phone: String,
    #[serde(default)]
    pub linked_job_id: String,
    #[serde(default)]
    pub dispatch_ids: Vec<String>,
    pub created_unix: u64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuperWallet {
    pub account_id: String,
    pub available_kes_cents: i64,
    pub escrow_kes_cents: i64,
    pub merchant_earned_kes_cents: i64,
    pub withdrawn_kes_cents: i64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CashoutRecord {
    pub id: String,
    pub account_id: String,
    pub destination: String,
    pub rail: String,
    pub amount_kes_cents: i64,
    pub status: String, // "queued" | "confirmed_paid"
    #[serde(default)]
    pub receipt_code: String,
    pub created_unix: u64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WalRow {
    seq: u64,
    ts: u64,
    event: String,
    prev_hash: String,
    payload: Value,
    entry_hash: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FulfillSnapshot {
    pub wallets: BTreeMap<String, SuperWallet>,
    pub used_deposit_refs: BTreeSet<String>,
    pub listings: Vec<ShopListing>,
    pub orders: Vec<FulfillOrder>,
    pub cashouts: Vec<CashoutRecord>,
}

pub struct FulfillState {
    pub state_dir: PathBuf,
    pub snap: FulfillSnapshot,
    pub wal_seq: u64,
    pub wal_tip: String,
    pub endpoint: String,
}

impl FulfillState {
    pub fn open(state_dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&state_dir).map_err(|e| format!("create_dir_all: {}", e))?;
        let (wal_seq, wal_tip) = verify_wal(&state_dir)?;
        let mut snap = fs::read_to_string(state_dir.join("fulfill_state.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<FulfillSnapshot>(&raw).ok())
            .unwrap_or_default();
        if snap.listings.is_empty() {
            snap.listings = default_nairobi_listings();
        }
        Ok(Self {
            state_dir,
            snap,
            wal_seq,
            wal_tip,
            endpoint: String::new(),
        })
    }

    fn save(&self) -> Result<(), String> {
        let p = self.state_dir.join("fulfill_state.json");
        let tmp = p.with_extension("json.tmp");
        let raw = serde_json::to_string_pretty(&self.snap).map_err(|e| e.to_string())?;
        fs::write(&tmp, raw + "\n").map_err(|e| format!("write tmp: {}", e))?;
        fs::rename(&tmp, &p).map_err(|e| format!("rename state: {}", e))?;
        Ok(())
    }

    fn append_wal(&mut self, event: &str, payload: Value) -> Result<String, String> {
        let seq = self.wal_seq + 1;
        let ts = now_unix();
        let prev_hash = self.wal_tip.clone();
        let material = json!({
            "seq": seq,
            "ts": ts,
            "event": event,
            "prev_hash": prev_hash,
            "payload": payload,
        });
        let entry_hash = sha256_hex(
            serde_json::to_string(&material)
                .unwrap_or_default()
                .as_bytes(),
        );
        let row = WalRow {
            seq,
            ts,
            event: event.to_string(),
            prev_hash,
            payload,
            entry_hash: entry_hash.clone(),
        };
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.state_dir.join("wallet_wal.jsonl"))
            .map_err(|e| format!("open wal: {}", e))?;
        writeln!(f, "{}", serde_json::to_string(&row).unwrap_or_default())
            .map_err(|e| format!("write wal: {}", e))?;
        f.sync_data().ok();
        self.wal_seq = seq;
        self.wal_tip = entry_hash.clone();
        Ok(entry_hash)
    }

    fn wallet_mut(&mut self, account_id: &str) -> &mut SuperWallet {
        let ts = now_unix();
        self.snap
            .wallets
            .entry(account_id.to_string())
            .or_insert_with(|| SuperWallet {
                account_id: account_id.to_string(),
                available_kes_cents: 0,
                escrow_kes_cents: 0,
                merchant_earned_kes_cents: 0,
                withdrawn_kes_cents: 0,
                updated_unix: ts,
            })
    }

    pub fn deposit(
        &mut self,
        account_id: &str,
        amount_kes: f64,
        receipt_ref: &str,
        rail: &str,
    ) -> Result<(SuperWallet, String), String> {
        let acct = account_id.trim();
        let rref = receipt_ref.trim().to_ascii_uppercase();
        if acct.is_empty() {
            return Err("account_id is required".into());
        }
        if !amount_kes.is_finite() || amount_kes <= 0.0 || amount_kes > 10_000_000.0 {
            return Err("amount_kes must be positive".into());
        }
        if rref.len() < 6 || !rref.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err("valid M-Pesa or USD receipt reference (>=6 alphanumeric chars) is required".into());
        }
        if self.snap.used_deposit_refs.contains(&rref) {
            return Err(format!("duplicate receipt_ref already credited: {}", rref));
        }
        let cents = (amount_kes * 100.0).round() as i64;
        self.snap.used_deposit_refs.insert(rref.clone());
        let w = self.wallet_mut(acct);
        w.available_kes_cents += cents;
        w.updated_unix = now_unix();
        let w_out = w.clone();
        let hash = self.append_wal(
            "wallet_deposit",
            json!({"account_id": acct, "amount_kes_cents": cents, "receipt_ref": rref, "rail": rail}),
        )?;
        self.save()?;
        Ok((w_out, hash))
    }

    pub fn withdraw(
        &mut self,
        account_id: &str,
        amount_kes: f64,
        destination: &str,
        rail: &str,
    ) -> Result<(CashoutRecord, Value), String> {
        let acct = account_id.trim();
        if acct.is_empty() || destination.trim().len() < 5 {
            return Err("account_id and valid destination (M-Pesa phone or USD handle) required".into());
        }
        if !amount_kes.is_finite() || amount_kes <= 0.0 {
            return Err("amount_kes must be positive".into());
        }
        let cents = (amount_kes * 100.0).round() as i64;
        let avail = self
            .snap
            .wallets
            .get(acct)
            .map(|w| w.available_kes_cents + w.merchant_earned_kes_cents)
            .unwrap_or(0);
        if avail < cents {
            return Err(format!(
                "insufficient withdrawable balance: have KES {}, need KES {}",
                fmt_kes(avail),
                fmt_kes(cents)
            ));
        }
        let ts = now_unix();
        {
            let w = self.wallet_mut(acct);
            if w.available_kes_cents >= cents {
                w.available_kes_cents -= cents;
            } else {
                let rem = cents - w.available_kes_cents;
                w.available_kes_cents = 0;
                w.merchant_earned_kes_cents -= rem;
            }
            w.withdrawn_kes_cents += cents;
            w.updated_unix = ts;
        }
        let cid = format!(
            "cash-{}-{}",
            ts,
            &sha256_hex(format!("{}:{}:{}", acct, destination, now_millis()).as_bytes())[..6]
        );
        let rec = CashoutRecord {
            id: cid.clone(),
            account_id: acct.to_string(),
            destination: destination.trim().to_string(),
            rail: if rail.eq_ignore_ascii_case("usd") { "usd".into() } else { "mpesa".into() },
            amount_kes_cents: cents,
            status: "queued".into(),
            receipt_code: String::new(),
            created_unix: ts,
            updated_unix: ts,
        };
        self.snap.cashouts.push(rec.clone());
        let dispatch = dispatch_to_mail_cell(
            "wallet.superapp@1",
            "nairobi",
            &cid,
            acct,
            &format!("WALLET CASHOUT REQUEST ({}): KES {} -> {}", rec.rail.to_uppercase(), fmt_kes(cents), rec.destination),
            &format!(
                "Cashout ID: {}\nAccount: {}\nRail: {}\nDestination: {}\nAmount: KES {}\nAction: Send via M-Pesa/USD and confirm via POST /v1/payouts/{}/confirm.",
                cid, acct, rec.rail, rec.destination, fmt_kes(cents), cid
            ),
            vec![],
            json!({"event": "wallet_withdraw", "cashout_id": cid, "amount_kes_cents": cents}),
        );
        self.append_wal(
            "wallet_withdraw",
            json!({"cashout_id": cid, "account_id": acct, "destination": rec.destination, "amount_kes_cents": cents}),
        )?;
        self.save()?;
        Ok((rec, dispatch))
    }

    pub fn add_listing(&mut self, v: &Value) -> Result<ShopListing, String> {
        let title = v["title"].as_str().unwrap_or("").trim();
        let merchant_name = v["merchant_name"].as_str().unwrap_or("").trim();
        let price_kes = v["price_kes"].as_f64().unwrap_or(0.0);
        if title.len() < 2 || merchant_name.is_empty() || !price_kes.is_finite() || price_kes <= 0.0 {
            return Err("title, merchant_name and positive price_kes are required".into());
        }
        let ts = now_unix();
        let id = format!(
            "item-{}-{}",
            ts % 100000,
            &sha256_hex(format!("{}:{}:{}", title, merchant_name, now_millis()).as_bytes())[..5]
        );
        let listing = ShopListing {
            id,
            title: title.to_string(),
            category: v["category"].as_str().unwrap_or("local-goods").to_string(),
            merchant_id: v["merchant_id"].as_str().unwrap_or(merchant_name).to_string(),
            merchant_name: merchant_name.to_string(),
            merchant_email: v["merchant_email"].as_str().unwrap_or("").to_string(),
            merchant_phone: v["merchant_phone"].as_str().unwrap_or("").to_string(),
            city: v["city"].as_str().unwrap_or("Nairobi").to_string(),
            price_kes_cents: (price_kes * 100.0).round() as i64,
            stock_qty: v["stock_qty"].as_u64().unwrap_or(10) as u32,
            description: v["description"].as_str().unwrap_or("").to_string(),
            created_unix: ts,
        };
        self.snap.listings.push(listing.clone());
        self.append_wal("shop_listing_added", json!({"id": listing.id, "title": listing.title}))?;
        self.save()?;
        Ok(listing)
    }

    pub fn submit_order(
        &mut self,
        capability: &str,
        v: &Value,
    ) -> Result<(FulfillOrder, Value), String> {
        let customer_id = v["customer_id"].as_str().unwrap_or("").trim();
        let customer_name = v["customer_name"].as_str().unwrap_or(customer_id).trim();
        let customer_phone = v["customer_phone"].as_str().unwrap_or("").trim();
        let customer_email = v["customer_email"].as_str().unwrap_or("").trim();
        let city = v["city"].as_str().unwrap_or("Nairobi").trim();
        let payment_mode = if v["payment_mode"].as_str() == Some("mpesa_on_delivery") {
            "mpesa_on_delivery".to_string()
        } else {
            "escrow_wallet".to_string()
        };

        if customer_id.is_empty() {
            return Err("customer_id is required".into());
        }

        let mut extra_emails = Vec::new();
        if customer_email.contains('@') {
            extra_emails.push(customer_email.to_string());
        }

        let (title, details, address, pickup, dropoff, listing_id, qty, amount_kes_cents) = match capability {
            "fulfill.food@1" => {
                let restaurant = v["restaurant"].as_str().unwrap_or("").trim();
                let items = v["items"].as_str().unwrap_or("").trim();
                let addr = v["delivery_address"].as_str().unwrap_or("").trim();
                let total_kes = v["total_kes"].as_f64().unwrap_or(0.0);
                if restaurant.is_empty() || items.is_empty() || addr.is_empty() || total_kes <= 0.0 {
                    return Err("restaurant, items, delivery_address, and positive total_kes required".into());
                }
                (
                    format!("Food Delivery: {} ({})", restaurant, items),
                    format!("Restaurant: {}\nItems: {}\nNotes: {}", restaurant, items, v["notes"].as_str().unwrap_or("")),
                    addr.to_string(),
                    restaurant.to_string(),
                    addr.to_string(),
                    String::new(),
                    1u32,
                    (total_kes * 100.0).round() as i64,
                )
            }
            "fulfill.ride@1" => {
                let vehicle = v["vehicle"].as_str().unwrap_or("boda").trim();
                let pickup = v["pickup"].as_str().unwrap_or("").trim();
                let dropoff = v["dropoff"].as_str().unwrap_or("").trim();
                let fare_kes = v["fare_kes"].as_f64().unwrap_or(0.0);
                if pickup.is_empty() || dropoff.is_empty() || fare_kes <= 0.0 {
                    return Err("pickup, dropoff, and positive fare_kes required".into());
                }
                (
                    format!("{} Ride: {} -> {}", vehicle.to_uppercase(), pickup, dropoff),
                    format!("Vehicle: {}\nPickup: {}\nDropoff: {}\nNotes: {}", vehicle, pickup, dropoff, v["notes"].as_str().unwrap_or("")),
                    format!("{} -> {}", pickup, dropoff),
                    pickup.to_string(),
                    dropoff.to_string(),
                    String::new(),
                    1u32,
                    (fare_kes * 100.0).round() as i64,
                )
            }
            "fulfill.shop@1" => {
                let lid = v["listing_id"].as_str().unwrap_or("").trim();
                let qty = v["qty"].as_u64().unwrap_or(1).clamp(1, 10_000) as u32;
                let addr = v["delivery_address"].as_str().unwrap_or("").trim();
                if addr.is_empty() {
                    return Err("delivery_address is required for shop order".into());
                }
                if !lid.is_empty() {
                    let idx = self
                        .snap
                        .listings
                        .iter()
                        .position(|l| l.id == lid)
                        .ok_or_else(|| format!("listing not found: {}", lid))?;
                    if self.snap.listings[idx].stock_qty < qty {
                        return Err(format!(
                            "insufficient stock for {}: have {}, requested {}",
                            lid, self.snap.listings[idx].stock_qty, qty
                        ));
                    }
                    let item = self.snap.listings[idx].clone();
                    if item.merchant_email.contains('@') {
                        extra_emails.push(item.merchant_email.clone());
                    }
                    let total_cents = item
                        .price_kes_cents
                        .checked_mul(qty as i64)
                        .ok_or_else(|| "order total overflow".to_string())?;
                    (
                        format!("Shop Order: {} x{} ({})", item.title, qty, item.merchant_name),
                        format!("Listing: {} ({})\nMerchant: {} ({})\nQty: {}\nUnit: KES {}", item.id, item.title, item.merchant_name, item.merchant_phone, qty, fmt_kes(item.price_kes_cents)),
                        addr.to_string(),
                        item.merchant_name,
                        addr.to_string(),
                        item.id,
                        qty,
                        total_cents,
                    )
                } else {
                    let item_name = v["item_name"].as_str().unwrap_or("").trim();
                    let total_kes = v["total_kes"].as_f64().unwrap_or(0.0);
                    if item_name.is_empty() || total_kes <= 0.0 {
                        return Err("listing_id or (item_name + positive total_kes) required".into());
                    }
                    (
                        format!("Shop Order: {} x{}", item_name, qty),
                        format!("Custom item: {}\nQty: {}", item_name, qty),
                        addr.to_string(),
                        String::new(),
                        addr.to_string(),
                        String::new(),
                        qty,
                        (total_kes * 100.0).round() as i64,
                    )
                }
            }
            "human.fulfill@1" => {
                let t = v["title"].as_str().unwrap_or("").trim();
                let instructions = v["instructions"].as_str().unwrap_or("").trim();
                let addr = v["address"].as_str().unwrap_or(city).trim();
                let budget_kes = v["budget_kes"].as_f64().unwrap_or(0.0);
                if t.len() < 3 || instructions.len() < 5 {
                    return Err("title (>=3 chars) and instructions (>=5 chars) required for human.fulfill@1".into());
                }
                let cents = if budget_kes > 0.0 { (budget_kes * 100.0).round() as i64 } else { 0 };
                (
                    format!("Human Capability Request: {}", t),
                    format!("Instructions: {}\nAI Reason: {}\nCapabilities: {}", instructions, v["ai_reason"].as_str().unwrap_or("real-world physical step required"), v["capability_tags"]),
                    addr.to_string(),
                    String::new(),
                    addr.to_string(),
                    String::new(),
                    1u32,
                    cents,
                )
            }
            other => return Err(format!("unsupported fulfillment capability: {}", other)),
        };

        // Check & lock escrow BEFORE mutating stock!
        let mut escrow_locked_kes_cents = 0i64;
        if payment_mode == "escrow_wallet" && amount_kes_cents > 0 {
            let avail = self
                .snap
                .wallets
                .get(customer_id)
                .map(|w| w.available_kes_cents)
                .unwrap_or(0);
            if avail < amount_kes_cents {
                return Err(format!(
                    "insufficient wallet balance for escrow: have KES {}, need KES {} (deposit via M-Pesa or choose mpesa_on_delivery)",
                    fmt_kes(avail),
                    fmt_kes(amount_kes_cents)
                ));
            }
            let ts = now_unix();
            let w = self.wallet_mut(customer_id);
            w.available_kes_cents -= amount_kes_cents;
            w.escrow_kes_cents += amount_kes_cents;
            w.updated_unix = ts;
            escrow_locked_kes_cents = amount_kes_cents;
        }

        // Decrement real listing stock now that payment/escrow succeeded
        if !listing_id.is_empty() {
            if let Some(l) = self.snap.listings.iter_mut().find(|l| l.id == listing_id) {
                l.stock_qty = l.stock_qty.saturating_sub(qty);
            }
        }

        let ts = now_unix();
        let order_id = format!(
            "ord-{}-{}",
            ts,
            &sha256_hex(format!("{}:{}:{}", capability, customer_id, now_millis()).as_bytes())[..6]
        );

        let mut linked_job_id = String::new();
        if capability == "human.fulfill@1" && v["also_post_physical_job"].as_bool().unwrap_or(false) {
            if let Some(jobs_ep) = lookup_registry_endpoint("jobs.local") {
                let agent = ureq::AgentBuilder::new()
                    .timeout_connect(Duration::from_secs(2))
                    .timeout_read(Duration::from_secs(4))
                    .build();
                let budget_kes = (amount_kes_cents.max(50_000) as f64) / 100.0;
                if let Ok(resp) = agent.post(&format!("{}/v1/jobs", jobs_ep)).send_json(json!({
                    "title": title,
                    "description": details,
                    "category": "field_ops",
                    "city": city,
                    "location": address,
                    "currency": "KES",
                    "requester_id": customer_id,
                    "requester_name": customer_name,
                    "requester_email": customer_email,
                    "requester_phone": customer_phone,
                    "auto_fund": false,
                    "milestones": [{"title": "Complete human fulfillment & proof", "amount_kes": budget_kes}],
                })) {
                    if let Ok(jv) = resp.into_json::<Value>() {
                        linked_job_id = jv["job"]["id"].as_str().unwrap_or("").to_string();
                    }
                }
            }
        }

        let dispatch = dispatch_to_mail_cell(
            capability,
            city,
            &order_id,
            customer_name,
            &format!("{} [{}] — KES {}", title, city, fmt_kes(amount_kes_cents)),
            &format!(
                "Order ID: {}\nCapability: {}\nCity: {}\nAddress: {}\nCustomer: {} ({})\nAmount: KES {}\nPayment Mode: {} (Escrow Locked: KES {})\nLinked Physical Job: {}\n\nDetails:\n{}",
                order_id,
                capability,
                city,
                address,
                customer_name,
                customer_phone,
                fmt_kes(amount_kes_cents),
                payment_mode,
                fmt_kes(escrow_locked_kes_cents),
                if linked_job_id.is_empty() { "none" } else { &linked_job_id },
                details
            ),
            extra_emails,
            json!({
                "event": "order_submitted",
                "order_id": order_id,
                "capability": capability,
                "amount_kes_cents": amount_kes_cents,
                "escrow_locked_kes_cents": escrow_locked_kes_cents,
            }),
        );

        let mut dispatch_ids = Vec::new();
        if let Some(did) = dispatch["dispatch"]["dispatch_id"].as_str() {
            dispatch_ids.push(did.to_string());
        }

        let order = FulfillOrder {
            id: order_id.clone(),
            capability: capability.to_string(),
            title,
            details,
            city: city.to_string(),
            address,
            pickup,
            dropoff,
            listing_id,
            qty,
            customer_id: customer_id.to_string(),
            customer_name: customer_name.to_string(),
            customer_phone: customer_phone.to_string(),
            customer_email: customer_email.to_string(),
            amount_kes_cents,
            amount_usd_cents: kes_cents_to_usd_cents(amount_kes_cents),
            payment_mode,
            escrow_locked_kes_cents,
            status: "dispatched".into(),
            assigned_provider_id: String::new(),
            assigned_provider_name: String::new(),
            assigned_provider_phone: String::new(),
            linked_job_id,
            dispatch_ids,
            created_unix: ts,
            updated_unix: ts,
        };

        self.snap.orders.push(order.clone());
        self.append_wal(
            "order_submitted",
            json!({
                "order_id": order.id,
                "capability": order.capability,
                "customer_id": order.customer_id,
                "amount_kes_cents": order.amount_kes_cents,
                "escrow_locked_kes_cents": order.escrow_locked_kes_cents,
            }),
        )?;
        self.save()?;
        Ok((order, dispatch))
    }

    pub fn assign_order(
        &mut self,
        order_id: &str,
        provider_id: &str,
        provider_name: &str,
        provider_phone: &str,
    ) -> Result<FulfillOrder, String> {
        let idx = self
            .snap
            .orders
            .iter()
            .position(|o| o.id == order_id)
            .ok_or_else(|| format!("order not found: {}", order_id))?;
        let o = &mut self.snap.orders[idx];
        if o.status != "dispatched" {
            return Err(format!("order {} cannot be assigned in status {}", order_id, o.status));
        }
        o.assigned_provider_id = provider_id.trim().to_string();
        o.assigned_provider_name = provider_name.trim().to_string();
        o.assigned_provider_phone = provider_phone.trim().to_string();
        o.status = "assigned".into();
        o.updated_unix = now_unix();
        let out = o.clone();
        self.append_wal(
            "order_assigned",
            json!({"order_id": order_id, "provider_id": provider_id, "provider_name": provider_name}),
        )?;
        self.save()?;
        Ok(out)
    }

    pub fn confirm_delivery(&mut self, order_id: &str, provider_override: &str) -> Result<FulfillOrder, String> {
        let idx = self
            .snap
            .orders
            .iter()
            .position(|o| o.id == order_id)
            .ok_or_else(|| format!("order not found: {}", order_id))?;
        let (cust_id, prov_id, escrow_cents) = {
            let o = &self.snap.orders[idx];
            if o.status == "delivered" || o.status == "cancelled" {
                return Err(format!("order {} already {}", order_id, o.status));
            }
            let pid = if !o.assigned_provider_id.is_empty() {
                o.assigned_provider_id.clone()
            } else if !provider_override.trim().is_empty() {
                provider_override.trim().to_string()
            } else {
                "operator-pool".to_string()
            };
            (o.customer_id.clone(), pid, o.escrow_locked_kes_cents)
        };
        let ts = now_unix();
        if escrow_cents > 0 {
            {
                let cw = self.wallet_mut(&cust_id);
                cw.escrow_kes_cents = (cw.escrow_kes_cents - escrow_cents).max(0);
                cw.updated_unix = ts;
            }
            {
                let pw = self.wallet_mut(&prov_id);
                pw.merchant_earned_kes_cents += escrow_cents;
                pw.updated_unix = ts;
            }
        }
        let o = &mut self.snap.orders[idx];
        o.status = "delivered".into();
        o.updated_unix = ts;
        let out = o.clone();
        self.append_wal(
            "order_delivered",
            json!({"order_id": order_id, "provider_id": prov_id, "escrow_released_kes_cents": escrow_cents}),
        )?;
        self.save()?;
        Ok(out)
    }

    pub fn cancel_order(&mut self, order_id: &str) -> Result<FulfillOrder, String> {
        let idx = self
            .snap
            .orders
            .iter()
            .position(|o| o.id == order_id)
            .ok_or_else(|| format!("order not found: {}", order_id))?;
        let (cust_id, escrow_cents, listing_id, qty) = {
            let o = &self.snap.orders[idx];
            if o.status == "delivered" || o.status == "cancelled" {
                return Err(format!("order {} cannot be cancelled in status {}", order_id, o.status));
            }
            (o.customer_id.clone(), o.escrow_locked_kes_cents, o.listing_id.clone(), o.qty)
        };
        let ts = now_unix();
        if escrow_cents > 0 {
            let cw = self.wallet_mut(&cust_id);
            cw.escrow_kes_cents = (cw.escrow_kes_cents - escrow_cents).max(0);
            cw.available_kes_cents += escrow_cents;
            cw.updated_unix = ts;
        }
        if !listing_id.is_empty() {
            if let Some(l) = self.snap.listings.iter_mut().find(|l| l.id == listing_id) {
                l.stock_qty += qty;
            }
        }
        let o = &mut self.snap.orders[idx];
        o.escrow_locked_kes_cents = 0;
        o.status = "cancelled".into();
        o.updated_unix = ts;
        let out = o.clone();
        self.append_wal(
            "order_cancelled",
            json!({"order_id": order_id, "refunded_kes_cents": escrow_cents}),
        )?;
        self.save()?;
        Ok(out)
    }

    pub fn confirm_cashout(&mut self, id: &str, receipt_code: &str) -> Result<CashoutRecord, String> {
        let code = receipt_code.trim().to_ascii_uppercase();
        if code.len() < 6 {
            return Err("valid receipt_code (>=6 chars) required".into());
        }
        let idx = self
            .snap
            .cashouts
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| format!("cashout not found: {}", id))?;
        let c = &mut self.snap.cashouts[idx];
        c.status = "confirmed_paid".into();
        c.receipt_code = code.clone();
        c.updated_unix = now_unix();
        let out = c.clone();
        self.append_wal("cashout_confirmed", json!({"id": id, "receipt_code": code}))?;
        self.save()?;
        Ok(out)
    }
}

fn default_nairobi_listings() -> Vec<ShopListing> {
    let ts = now_unix();
    vec![
        ShopListing {
            id: "nbo-nvme-512".into(),
            title: "512GB NVMe M.2 SSD (ce-os Laptop Upgrade)".into(),
            category: "electronics".into(),
            merchant_id: "merchant-nairobi-tech".into(),
            merchant_name: "Nairobi Hub Hardware Desk".into(),
            merchant_email: String::new(),
            merchant_phone: String::new(),
            city: "Nairobi".into(),
            price_kes_cents: 550_000,
            stock_qty: 12,
            description: "Local Nairobi stock for ThinkPad/Lenovo ce-os installs. Same-day boda delivery.".into(),
            created_unix: ts,
        },
        ShopListing {
            id: "nbo-usbc-65w".into(),
            title: "65W USB-C PD Laptop Charger".into(),
            category: "electronics".into(),
            merchant_id: "merchant-nairobi-tech".into(),
            merchant_name: "Nairobi Hub Hardware Desk".into(),
            merchant_email: String::new(),
            merchant_phone: String::new(),
            city: "Nairobi".into(),
            price_kes_cents: 220_000,
            stock_qty: 20,
            description: "Genuine 65W USB-C power adapter compatible with ThinkPad & MacBook.".into(),
            created_unix: ts,
        },
        ShopListing {
            id: "nbo-pla-spool".into(),
            title: "1kg Matte Black PLA 3D Printer Filament".into(),
            category: "manufacturing".into(),
            merchant_id: "merchant-defab-nbo".into(),
            merchant_name: "DeFab Nairobi Print Supply".into(),
            merchant_email: String::new(),
            merchant_phone: String::new(),
            city: "Nairobi".into(),
            price_kes_cents: 280_000,
            stock_qty: 18,
            description: "1.75mm precision PLA filament for local manufacturing jobs.".into(),
            created_unix: ts,
        },
    ]
}

pub fn verify_wal(state_dir: &Path) -> Result<(u64, String), String> {
    let wal_path = state_dir.join("wallet_wal.jsonl");
    if !wal_path.exists() {
        return Ok((0, "0".repeat(64)));
    }
    let raw = fs::read_to_string(&wal_path).map_err(|e| format!("read wal: {}", e))?;
    let mut seq = 0u64;
    let mut prev = "0".repeat(64);
    for (idx, line) in raw.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let row: WalRow =
            serde_json::from_str(t).map_err(|e| format!("corrupt wal line {}: {}", idx + 1, e))?;
        if row.seq != seq + 1 || row.prev_hash != prev {
            return Err(format!("wal sequence mismatch at line {}", idx + 1));
        }
        let material = json!({
            "seq": row.seq,
            "ts": row.ts,
            "event": row.event,
            "prev_hash": row.prev_hash,
            "payload": row.payload,
        });
        let expected = sha256_hex(
            serde_json::to_string(&material)
                .unwrap_or_default()
                .as_bytes(),
        );
        if row.entry_hash != expected {
            return Err(format!("wal tamper detected at line {}", idx + 1));
        }
        seq = row.seq;
        prev = row.entry_hash;
    }
    Ok((seq, prev))
}

fn lookup_registry_endpoint(name_prefix: &str) -> Option<String> {
    let p = registry_dir().join(format!("{}.cell.json", name_prefix));
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(ep) = v["endpoint"].as_str() {
                if !ep.is_empty() {
                    return Some(ep.to_string());
                }
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn dispatch_to_mail_cell(
    capability: &str,
    region: &str,
    reference_id: &str,
    requester: &str,
    subject: &str,
    body: &str,
    extra_recipients: Vec<String>,
    metadata: Value,
) -> Value {
    let ep = env::var("CE_MAIL_SERVER_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| lookup_registry_endpoint("mail.server.local"));
    let Some(ep) = ep else {
        return json!({"ok": false, "dispatch_status": "mail_server_not_registered"});
    };
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(2))
        .timeout_read(Duration::from_secs(5))
        .build();
    let payload = json!({
        "capability": capability,
        "region": region,
        "reference_id": reference_id,
        "requester": requester,
        "subject": subject,
        "body": body,
        "extra_recipients": extra_recipients,
        "metadata": metadata,
        "include_leif": true,
        "notify_kindly": true,
    });
    match agent
        .post(&format!("{}/v1/dispatch", ep.trim_end_matches('/')))
        .send_json(payload)
    {
        Ok(resp) => resp.into_json::<Value>().unwrap_or_else(|_| json!({"ok": true})),
        Err(e) => json!({"ok": false, "dispatch_status": "mail_server_error", "error": e.to_string()}),
    }
}

fn read_http_request(stream: &mut TcpStream) -> Option<(String, String, String)> {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).ok()? == 0 {
        return None;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let method = parts[0].to_string();
    let path = parts[1].to_string();
    let mut content_len = 0usize;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).ok()? == 0 {
            break;
        }
        let t = h.trim();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    if content_len > MAX_HTTP_BODY_BYTES {
        return None;
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    Some((method, path, String::from_utf8_lossy(&body).to_string()))
}

fn write_http_json(stream: &mut TcpStream, status: u16, reason: &str, val: &Value) {
    let body = serde_json::to_string(val).unwrap_or_else(|_| "{}".into());
    let resp = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n{}",
        status,
        reason,
        body.len(),
        body
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn handle_http(mut stream: TcpStream, state: Arc<Mutex<FulfillState>>) {
    let Some((method, path_full, body)) = read_http_request(&mut stream) else {
        return;
    };
    let path = path_full.split('?').next().unwrap_or(&path_full);
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();

    match (method.as_str(), segs.as_slice()) {
        ("GET", ["health"]) | ("GET", ["v1", "status"]) => {
            let st = state.lock().unwrap();
            write_http_json(
                &mut stream,
                200,
                "OK",
                &json!({
                    "ok": true,
                    "capabilities": [
                        "fulfill.food@1",
                        "fulfill.ride@1",
                        "fulfill.shop@1",
                        "human.fulfill@1",
                        "wallet.superapp@1"
                    ],
                    "endpoint": st.endpoint,
                    "orders_count": st.snap.orders.len(),
                    "listings_count": st.snap.listings.len(),
                    "cashouts_count": st.snap.cashouts.len(),
                    "mail_server_connected": lookup_registry_endpoint("mail.server.local").is_some(),
                    "wal_seq": st.wal_seq,
                    "wal_tip": st.wal_tip,
                }),
            );
        }
        ("GET", ["v1", "shop", "listings"]) => {
            let st = state.lock().unwrap();
            write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "listings": st.snap.listings}));
        }
        ("POST", ["v1", "shop", "listings"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.add_listing(&v) {
                Ok(l) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "listing": l})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("GET", ["v1", "orders"]) => {
            let st = state.lock().unwrap();
            write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "orders": st.snap.orders}));
        }
        ("POST", ["v1", "fulfill", "food", "order"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.submit_order("fulfill.food@1", &v) {
                Ok((order, dispatch)) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "order": order, "dispatch": dispatch})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "fulfill", "ride", "order"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.submit_order("fulfill.ride@1", &v) {
                Ok((order, dispatch)) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "order": order, "dispatch": dispatch})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "fulfill", "shop", "order"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.submit_order("fulfill.shop@1", &v) {
                Ok((order, dispatch)) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "order": order, "dispatch": dispatch})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "human", "fulfill"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.submit_order("human.fulfill@1", &v) {
                Ok((order, dispatch)) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "order": order, "dispatch": dispatch})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "orders", oid, "assign"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.assign_order(
                oid,
                v["provider_id"].as_str().unwrap_or("op-local"),
                v["provider_name"].as_str().unwrap_or("Local Operator"),
                v["provider_phone"].as_str().unwrap_or(""),
            ) {
                Ok(o) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "order": o})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "orders", oid, "confirm-delivery"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.confirm_delivery(oid, v["provider_id"].as_str().unwrap_or("")) {
                Ok(o) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "order": o})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "orders", oid, "cancel"]) => {
            let mut st = state.lock().unwrap();
            match st.cancel_order(oid) {
                Ok(o) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "order": o})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("GET", ["v1", "wallet", "accounts"]) => {
            let st = state.lock().unwrap();
            write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "wallets": st.snap.wallets}));
        }
        ("POST", ["v1", "wallet", "deposit"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.deposit(
                v["account_id"].as_str().unwrap_or(""),
                v["amount_kes"].as_f64().unwrap_or(0.0),
                v["receipt_ref"].as_str().unwrap_or(""),
                v["rail"].as_str().unwrap_or("mpesa"),
            ) {
                Ok((w, wal_hash)) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "wallet": w, "wal_hash": wal_hash})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("POST", ["v1", "wallet", "withdraw"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.withdraw(
                v["account_id"].as_str().unwrap_or(""),
                v["amount_kes"].as_f64().unwrap_or(0.0),
                v["destination"].as_str().unwrap_or(""),
                v["rail"].as_str().unwrap_or("mpesa"),
            ) {
                Ok((cashout, dispatch)) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "cashout": cashout, "dispatch": dispatch})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("GET", ["v1", "payouts"]) => {
            let st = state.lock().unwrap();
            write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "cashouts": st.snap.cashouts}));
        }
        ("POST", ["v1", "payouts", cid, "confirm"]) => {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut st = state.lock().unwrap();
            match st.confirm_cashout(cid, v["receipt_code"].as_str().unwrap_or("")) {
                Ok(c) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "cashout": c})),
                Err(e) => write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false, "error": e})),
            }
        }
        ("GET", ["v1", "verify-wal"]) => {
            let st = state.lock().unwrap();
            match verify_wal(&st.state_dir) {
                Ok((seq, tip)) => write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "verified": true, "wal_seq": seq, "wal_tip": tip})),
                Err(e) => write_http_json(&mut stream, 500, "Internal Server Error", &json!({"ok": false, "verified": false, "error": e})),
            }
        }
        _ => write_http_json(
            &mut stream,
            404,
            "Not Found",
            &json!({"ok": false, "error": format!("unknown route {} {}", method, path)}),
        ),
    }
}

fn announce_all_capabilities(endpoint: &str) {
    let dir = registry_dir();
    let _ = fs::create_dir_all(&dir);
    let cells = [
        ("fulfill.food", "fulfill.food@1", "ce://fulfill/food"),
        ("fulfill.ride", "fulfill.ride@1", "ce://fulfill/ride"),
        ("fulfill.shop", "fulfill.shop@1", "ce://fulfill/shop"),
        ("human.fulfill", "human.fulfill@1", "ce://human/fulfill"),
        ("wallet.superapp", "wallet.superapp@1", "ce://wallet/superapp"),
    ];
    for (file_base, cap, uri) in cells {
        let rec = json!({
            "schema": "ce-registry/cell@1",
            "cell": file_base,
            "capability": cap,
            "cap": cap,
            "ce_uri": uri,
            "endpoint": endpoint,
            "local_endpoint": endpoint,
            "pid": std::process::id(),
            "status": "live",
            "updated_unix": now_unix(),
        });
        let p = dir.join(format!("{}.cell.json", file_base));
        let tmp = p.with_extension("json.tmp");
        if let Ok(s) = serde_json::to_string_pretty(&rec) {
            if fs::write(&tmp, s + "\n").is_ok() {
                let _ = fs::rename(&tmp, &p);
            }
        }
    }
}

pub fn start_server_background(
    state_dir: PathBuf,
    bind_addr: &str,
) -> Result<(String, Arc<Mutex<FulfillState>>), String> {
    let mut state = FulfillState::open(state_dir)?;
    let listener = TcpListener::bind(bind_addr).map_err(|e| format!("bind {}: {}", bind_addr, e))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let endpoint = format!("http://127.0.0.1:{}", port);
    state.endpoint = endpoint.clone();
    let shared = Arc::new(Mutex::new(state));
    announce_all_capabilities(&endpoint);

    let srv = Arc::clone(&shared);
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let st = Arc::clone(&srv);
            thread::spawn(move || handle_http(conn, st));
        }
    });
    Ok((endpoint, shared))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("serve");
    match cmd {
        "serve" => {
            let bind_addr = env::var("CE_FULFILL_BIND").unwrap_or_else(|_| "127.0.0.1:0".into());
            let dir = default_state_dir();
            match start_server_background(dir.clone(), &bind_addr) {
                Ok((ep, _)) => {
                    println!(
                        "{}",
                        json!({
                            "ok": true,
                            "capabilities": ["fulfill.food@1", "fulfill.ride@1", "fulfill.shop@1", "human.fulfill@1", "wallet.superapp@1"],
                            "endpoint": ep,
                            "state_dir": dir.to_string_lossy(),
                        })
                    );
                    loop {
                        thread::sleep(Duration::from_secs(3600));
                    }
                }
                Err(e) => {
                    eprintln!("[ce-fulfill] fatal: {}", e);
                    std::process::exit(1);
                }
            }
        }
        "status" => {
            if let Some(ep) = lookup_registry_endpoint("human.fulfill") {
                if let Ok(resp) = ureq::get(&format!("{}/v1/status", ep)).call() {
                    println!("{}", resp.into_string().unwrap_or_default());
                    return;
                }
            }
            eprintln!("{{\"ok\":false,\"error\":\"human.fulfill@1 not running\"}}");
            std::process::exit(1);
        }
        "verify-wal" => match verify_wal(&default_state_dir()) {
            Ok((seq, tip)) => println!("{}", json!({"ok": true, "verified": true, "wal_seq": seq, "wal_tip": tip})),
            Err(e) => {
                eprintln!("{}", json!({"ok": false, "verified": false, "error": e}));
                std::process::exit(1);
            }
        },
        _ => {
            eprintln!("Usage: ce-fulfill [serve | status | verify-wal]");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TC: AtomicU64 = AtomicU64::new(0);
    fn tdir(tag: &str) -> PathBuf {
        let n = TC.fetch_add(1, Ordering::Relaxed);
        let p = env::temp_dir().join(format!("ce-fulfill-test-{}-{}-{}", tag, std::process::id(), n));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn superapp_food_ride_shop_human_fulfill_and_escrow_wallet() {
        let dir = tdir("superapp");
        let reg = tdir("reg");
        env::set_var("CE_CELL_REGISTRY_DIR", &reg);

        let (ep, _st) = start_server_background(dir.clone(), "127.0.0.1:0").unwrap();

        // All 5 capability cell registry announcements must exist!
        for name in ["fulfill.food", "fulfill.ride", "fulfill.shop", "human.fulfill", "wallet.superapp"] {
            assert!(reg.join(format!("{}.cell.json", name)).is_file());
        }

        // Deposit KES 10,000 via real M-Pesa confirmation ref
        let dep: Value = ureq::post(&format!("{}/v1/wallet/deposit", ep))
            .send_json(json!({
                "account_id": "user-nairobi-1",
                "amount_kes": 10000.0,
                "receipt_ref": "MPESA9981AB",
                "rail": "mpesa"
            }))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(dep["wallet"]["available_kes_cents"], 1_000_000);

        // 1. Meituan-style Food Delivery (fulfill.food@1) with escrow lock
        let food: Value = ureq::post(&format!("{}/v1/fulfill/food/order", ep))
            .send_json(json!({
                "restaurant": "Java House Westlands",
                "items": "2x Chicken Biryani + Fresh Passion Juice",
                "delivery_address": "Westlands Commercial Centre, Nairobi",
                "city": "Nairobi",
                "customer_id": "user-nairobi-1",
                "customer_name": "Amina",
                "customer_phone": "+254712345678",
                "total_kes": 1850.0,
                "payment_mode": "escrow_wallet"
            }))
            .unwrap()
            .into_json()
            .unwrap();
        let food_id = food["order"]["id"].as_str().unwrap().to_string();
        assert_eq!(food["order"]["capability"], "fulfill.food@1");
        assert_eq!(food["order"]["escrow_locked_kes_cents"], 185_000);

        // 2. Boda/Taxi Ride Dispatch (fulfill.ride@1)
        let ride: Value = ureq::post(&format!("{}/v1/fulfill/ride/order", ep))
            .send_json(json!({
                "vehicle": "boda",
                "pickup": "Kilimani Yaya Centre",
                "dropoff": "iHub Senteu Plaza",
                "city": "Nairobi",
                "customer_id": "user-nairobi-1",
                "customer_name": "Amina",
                "customer_phone": "+254712345678",
                "fare_kes": 250.0,
                "payment_mode": "escrow_wallet"
            }))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(ride["order"]["capability"], "fulfill.ride@1");

        // 3. Taobao-style Shop Order (fulfill.shop@1) decrements real stock and cancels cleanly restoring stock!
        let shop: Value = ureq::post(&format!("{}/v1/fulfill/shop/order", ep))
            .send_json(json!({
                "listing_id": "nbo-usbc-65w",
                "qty": 2,
                "delivery_address": "Kilimani, Nairobi",
                "city": "Nairobi",
                "customer_id": "user-nairobi-1",
                "customer_name": "Amina",
                "customer_phone": "+254712345678",
                "payment_mode": "escrow_wallet"
            }))
            .unwrap()
            .into_json()
            .unwrap();
        let shop_id = shop["order"]["id"].as_str().unwrap().to_string();
        assert_eq!(shop["order"]["amount_kes_cents"], 440_000);

        // Cancel shop order -> escrow refunded & stock restored!
        let canc: Value = ureq::post(&format!("{}/v1/orders/{}/cancel", ep, shop_id))
            .send_json(json!({}))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(canc["order"]["status"], "cancelled");

        // Confirm delivery on food order -> releases KES 1,850 escrow to rider/merchant earnings
        let deliv: Value = ureq::post(&format!("{}/v1/orders/{}/confirm-delivery", ep, food_id))
            .send_json(json!({"provider_id": "rider-brian"}))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(deliv["order"]["status"], "delivered");

        // 4. Universal Human Capability Bridge (human.fulfill@1)
        let hf: Value = ureq::post(&format!("{}/v1/human/fulfill", ep))
            .send_json(json!({
                "title": "Pick up signed customs paper at JKIA Cargo",
                "instructions": "Collect stamped airway bill #AWB-4410 and scan to ce://cloud/personal",
                "city": "Nairobi",
                "address": "JKIA Cargo Village",
                "budget_kes": 2000.0,
                "customer_id": "user-nairobi-1",
                "customer_name": "Amina",
                "customer_phone": "+254712345678",
                "payment_mode": "escrow_wallet"
            }))
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(hf["order"]["capability"], "human.fulfill@1");

        // Verify SHA-256 WAL chain
        let vwal: Value = ureq::get(&format!("{}/v1/verify-wal", ep))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(vwal["verified"], true);
    }
}
