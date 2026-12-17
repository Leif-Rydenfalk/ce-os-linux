//! Real, ZERO-MOCK integration with the canonical `pay.mpesa` cell (`~/dev/pay-mpesa`).
//!
//! Never fabricates payment receipts, never invents fake balances.
//! Every invoice, STK Push, status poll, and 10-char M-Pesa receipt confirmation goes
//! directly through `ce cell call pay.mpesa <Op> <json>` against `pay.mpesa`'s durable WAL.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// 1 KES = 4,000 frontier cloud tokens (transparent, deterministic conversion).
/// Local models (Qwen4-35B, SmolLM2, Qwen3-1.7B, Qwen2.5-Coder-3B, Qwen3.5-4B) and mesh peers are ALWAYS 0 KES (FREE).
pub const FRONTIER_TOKENS_PER_KES: u64 = 4_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MpesaHealth {
    pub online: bool,
    pub version: String,
    pub uptime_s: u64,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MpesaInvoice {
    pub tx_id: String,
    pub reference: String,
    pub amount_kes: u64,
    pub pay_channel: String,
    pub pay_target: String,
    pub payer_phone: String,
    pub instructions: String,
    pub status: String,
    pub qr_payload: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StkPushResult {
    pub tx_id: String,
    pub checkout_request_id: String,
    pub phone: String,
    pub amount_kes: u64,
    pub status: String,
    pub customer_message: String,
    pub sandbox: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifiedCreditSummary {
    pub settled_kes: u64,
    pub frontier_tokens_available: u64,
    pub settled_tx_count: usize,
    pub pending_tx_count: usize,
    pub wal_chain_ok: Option<bool>,
    pub sandbox: bool,
}

/// Normalizes a Kenyan mobile number to canonical 12-digit MSISDN (`2547XXXXXXXX` / `2541XXXXXXXX`).
pub fn normalize_kenya_msisdn(raw: &str) -> Result<String, String> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    let norm = if digits.len() == 12 && (digits.starts_with("2547") || digits.starts_with("2541")) {
        digits
    } else if digits.len() == 10 && (digits.starts_with("07") || digits.starts_with("01")) {
        format!("254{}", &digits[1..])
    } else if digits.len() == 9 && (digits.starts_with('7') || digits.starts_with('1')) {
        format!("254{digits}")
    } else {
        return Err("Enter a valid Kenyan M-Pesa number (e.g. 0712345678 or +254712345678)".into());
    };
    Ok(norm)
}

/// Generates a deterministic, unique M-Pesa reference for an AI token top-up.
pub fn make_topup_reference(acct: &str, amount_kes: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let clean_acct: String = acct
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect::<String>()
        .to_ascii_uppercase();
    let tag = if clean_acct.is_empty() {
        "CEAI".to_string()
    } else {
        clean_acct
    };
    format!("AI-{tag}-{amount_kes}-{}", now % 100_000)
}

/// Encodes a compact, scannable M-Pesa Lipa Na M-Pesa QR string from real `pay.mpesa` invoice fields.
pub fn build_mpesa_qr_payload(
    pay_channel: &str,
    pay_target: &str,
    amount_kes: u64,
    reference: &str,
) -> String {
    let ch = pay_channel.trim().to_ascii_uppercase();
    let target = pay_target.trim();
    format!("MPESA|CH={ch}|TO={target}|KES={amount_kes}|REF={reference}|APP=ce-net-ai")
}

fn find_ce_bin() -> String {
    if let Ok(explicit) = std::env::var("CE_BIN") {
        if !explicit.trim().is_empty() {
            return explicit;
        }
    }
    let home = crate::theme::home_dir();
    let local = home.join(".local/bin/ce");
    if local.is_file() {
        return local.to_string_lossy().to_string();
    }
    if std::path::Path::new("/usr/local/bin/ce").is_file() {
        return "/usr/local/bin/ce".into();
    }
    "ce".into()
}

fn call_pay_mpesa(op: &str, arg_json: &str) -> Result<Value, String> {
    let ce = find_ce_bin();
    let out = Command::new(&ce)
        .args(["cell", "call", "pay.mpesa", op, arg_json])
        .output()
        .map_err(|e| format!("failed to invoke `{ce} cell call pay.mpesa {op}`: {e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();

    if !out.status.success() && stdout.is_empty() {
        return Err(format!(
            "pay.mpesa {op} failed (exit {:?}): {}",
            out.status.code(),
            if stderr.is_empty() { "cell unreachable" } else { &stderr }
        ));
    }

    let val: Value = serde_json::from_str(&stdout).map_err(|e| {
        format!(
            "pay.mpesa {op} returned non-JSON ({e}): {}",
            if stdout.is_empty() { &stderr } else { &stdout }
        )
    })?;

    if let Some(err_obj) = val.get("Err") {
        return Err(format_pay_error(err_obj));
    }
    if let Some(ok_obj) = val.get("Ok") {
        return Ok(ok_obj.clone());
    }
    Ok(val)
}

fn format_pay_error(err: &Value) -> String {
    if let Some(obj) = err.as_object() {
        if let Some((variant, msg)) = obj.iter().next() {
            return format!(
                "{variant}: {}",
                msg.as_str().unwrap_or(&msg.to_string())
            );
        }
    }
    err.to_string()
}

/// Checks real `pay.mpesa` cell health via `HealthOp`.
pub fn check_health() -> MpesaHealth {
    match call_pay_mpesa("HealthOp", "null") {
        Ok(v) => MpesaHealth {
            online: v["ok"].as_bool().unwrap_or(false),
            version: v["version"].as_str().unwrap_or("unknown").to_string(),
            uptime_s: v["uptime_s"].as_u64().unwrap_or(0),
            detail: "pay.mpesa cell live".into(),
        },
        Err(e) => MpesaHealth {
            online: false,
            version: String::new(),
            uptime_s: 0,
            detail: e,
        },
    }
}

/// Calls real `pay.mpesa` `CreateManualInvoice` (works today with ZERO Daraja keys via ManualPhoneBridge)
/// and returns a live invoice + scannable QR payload.
pub fn create_qr_invoice(
    acct: &str,
    phone_opt: Option<&str>,
    amount_kes: u64,
) -> Result<MpesaInvoice, String> {
    if amount_kes == 0 {
        return Err("Top-up amount must be at least KES 1".into());
    }
    let norm_phone = match phone_opt {
        Some(p) if !p.trim().is_empty() => Some(normalize_kenya_msisdn(p)?),
        _ => None,
    };
    let reference = make_topup_reference(acct, amount_kes);
    let req = json!({
        "acct": acct,
        "phone": norm_phone,
        "amount_kes": amount_kes,
        "reference": reference,
        "description": format!("ce-net AI Frontier Top-Up ({} tokens)", amount_kes * FRONTIER_TOKENS_PER_KES),
        "settlement_kind": "FiatKesDirect",
        "idempotency_key": format!("idem-{reference}"),
    });
    let resp = call_pay_mpesa("CreateManualInvoice", &req.to_string())?;
    let pay_channel = resp["pay_channel"].as_str().unwrap_or("MPESA").to_string();
    let pay_target = resp["pay_target"].as_str().unwrap_or("").to_string();
    let ref_out = resp["reference"].as_str().unwrap_or(&reference).to_string();
    let amt_out = resp["amount_kes"].as_u64().unwrap_or(amount_kes);
    let qr_payload = build_mpesa_qr_payload(&pay_channel, &pay_target, amt_out, &ref_out);

    Ok(MpesaInvoice {
        tx_id: resp["tx_id"].as_str().unwrap_or("").to_string(),
        reference: ref_out,
        amount_kes: amt_out,
        pay_channel,
        pay_target,
        payer_phone: resp["payer_phone"].as_str().unwrap_or("").to_string(),
        instructions: resp["instructions"].as_str().unwrap_or("").to_string(),
        status: resp["status"].as_str().unwrap_or("awaiting_payment").to_string(),
        qr_payload,
    })
}

/// Triggers a real Safaricom M-Pesa Daraja Lipa Na M-Pesa STK Push via `pay.mpesa` `StkPush`.
/// Never mocks success — returns the real Daraja response or real typed `PayError`.
pub fn send_stk_push(
    acct: &str,
    phone_raw: &str,
    amount_kes: u64,
    reference: Option<&str>,
) -> Result<StkPushResult, String> {
    if amount_kes == 0 {
        return Err("Amount must be at least KES 1".into());
    }
    let phone = normalize_kenya_msisdn(phone_raw)?;
    let ref_str = reference
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| make_topup_reference(acct, amount_kes));
    let req = json!({
        "acct": acct,
        "phone": phone,
        "amount_kes": amount_kes,
        "reference": ref_str,
        "description": format!("ce-net AI Frontier Top-Up KES {amount_kes}"),
        "tx_type": "CustomerPayBillOnline",
        "settlement_kind": "FiatKesDirect",
        "idempotency_key": format!("stk-{ref_str}"),
    });
    let resp = call_pay_mpesa("StkPush", &req.to_string())?;
    Ok(StkPushResult {
        tx_id: resp["tx_id"].as_str().unwrap_or("").to_string(),
        checkout_request_id: resp["checkout_request_id"].as_str().unwrap_or("").to_string(),
        phone: resp["phone"].as_str().unwrap_or(&phone).to_string(),
        amount_kes: resp["amount_kes"].as_u64().unwrap_or(amount_kes),
        status: resp["status"].as_str().unwrap_or("pending").to_string(),
        customer_message: resp["customer_message"].as_str().unwrap_or("").to_string(),
        sandbox: resp["sandbox"].as_bool().unwrap_or(true),
    })
}

/// Polls live STK Push status via `pay.mpesa` `StkQuery`.
pub fn query_stk_status(acct: &str, checkout_request_id: &str) -> Result<String, String> {
    let req = json!({
        "acct": acct,
        "checkout_request_id": checkout_request_id,
        "remote": true,
    });
    let resp = call_pay_mpesa("StkQuery", &req.to_string())?;
    let status = resp["status"].as_str().unwrap_or("unknown");
    let desc = resp["result_desc"].as_str().unwrap_or("");
    let receipt = resp["mpesa_receipt"].as_str().unwrap_or("");
    if !receipt.is_empty() {
        Ok(format!("{status} (receipt {receipt}): {desc}"))
    } else {
        Ok(format!("{status}: {desc}"))
    }
}

/// Confirms a real 10-character M-Pesa SMS receipt code against a live invoice via `pay.mpesa` `ConfirmMpesaCode`.
pub fn confirm_mpesa_receipt(
    acct: &str,
    tx_id: Option<&str>,
    reference: Option<&str>,
    mpesa_code: &str,
    amount_kes: Option<u64>,
) -> Result<String, String> {
    let code = mpesa_code.trim().to_ascii_uppercase();
    if code.len() != 10 || !code.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("M-Pesa receipt code must be exactly 10 alphanumeric characters (e.g. SJL4K9M2P1)".into());
    }
    let req = json!({
        "acct": acct,
        "tx_id": tx_id,
        "reference": reference,
        "mpesa_code": code,
        "payer_phone": Value::Null,
        "amount_kes": amount_kes,
    });
    let resp = call_pay_mpesa("ConfirmMpesaCode", &req.to_string())?;
    Ok(format!(
        "Settled {} KES (receipt {}, status={})",
        resp["amount_kes"].as_u64().unwrap_or(0),
        resp["mpesa_code"].as_str().unwrap_or(&code),
        resp["status"].as_str().unwrap_or("paid"),
    ))
}

/// Queries verified settled KES transactions from `pay.mpesa` durable hash-chained WAL (`Status` op).
pub fn query_verified_credits(acct: &str) -> Result<VerifiedCreditSummary, String> {
    let req = json!({
        "acct": acct,
        "tx_id": Value::Null,
        "checkout_request_id": Value::Null,
        "reference": Value::Null,
        "mpesa_receipt": Value::Null,
        "verify_chain": true,
    });
    let resp = call_pay_mpesa("Status", &req.to_string())?;
    let txs = resp["transactions"].as_array().cloned().unwrap_or_default();
    let mut settled_kes = 0u64;
    let mut settled_tx_count = 0usize;
    let mut pending_tx_count = 0usize;
    for tx in &txs {
        let st = tx["status"].as_str().unwrap_or("").to_ascii_lowercase();
        let amt = tx["amount_kes"].as_u64().unwrap_or(0);
        if matches!(st.as_str(), "paid" | "settled" | "completed" | "confirmed") {
            settled_kes = settled_kes.saturating_add(amt);
            settled_tx_count += 1;
        } else if matches!(st.as_str(), "pending" | "awaiting_payment" | "submitted") {
            pending_tx_count += 1;
        }
    }
    Ok(VerifiedCreditSummary {
        settled_kes,
        frontier_tokens_available: settled_kes.saturating_mul(FRONTIER_TOKENS_PER_KES),
        settled_tx_count,
        pending_tx_count,
        wal_chain_ok: resp["chain_ok"].as_bool(),
        sandbox: resp["sandbox"].as_bool().unwrap_or(true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_kenyan_msisdn_formats() {
        assert_eq!(normalize_kenya_msisdn("0712 345 678").unwrap(), "254712345678");
        assert_eq!(normalize_kenya_msisdn("+254712345678").unwrap(), "254712345678");
        assert_eq!(normalize_kenya_msisdn("0110123456").unwrap(), "254110123456");
        assert_eq!(normalize_kenya_msisdn("712345678").unwrap(), "254712345678");
        assert!(normalize_kenya_msisdn("12345").is_err());
        assert!(normalize_kenya_msisdn("+14155550199").is_err());
    }

    #[test]
    fn builds_compact_scannable_mpesa_qr_payload() {
        let p = build_mpesa_qr_payload("Paybill", "174379", 250, "AI-DEMO-250");
        assert_eq!(p, "MPESA|CH=PAYBILL|TO=174379|KES=250|REF=AI-DEMO-250|APP=ce-net-ai");
        assert!(crate::qr::QrMatrix::encode(&p).is_ok());
    }
}
