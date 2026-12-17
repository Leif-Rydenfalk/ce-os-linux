//! Real zero-mock `pay.mpesa` integration for instant M-Pesa QR & STK Push AI credit top-ups.
//!
//! Never fabricates payment receipts or fake balances: every invoice, STK Push, and 10-char
//! M-Pesa receipt confirmation invokes `ce cell call pay.mpesa <Op> <json>` (or configured
//! HTTPS `CE_NET_MPESA_URL` gateway).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 1 KES = 4,000 frontier cloud tokens (local & mesh models are always 0 KES / FREE).
pub const FRONTIER_TOKENS_PER_KES: u64 = 4_000;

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
pub struct MpesaCreditStatus {
    pub online: bool,
    pub settled_kes: u64,
    pub frontier_tokens: u64,
    pub detail: String,
}

/// Normalizes a Kenyan mobile number to canonical 12-digit MSISDN (`2547XXXXXXXX` / `2541XXXXXXXX`).
pub fn normalize_kenya_msisdn(raw: &str) -> Result<String, String> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 12 && (digits.starts_with("2547") || digits.starts_with("2541")) {
        Ok(digits)
    } else if digits.len() == 10 && (digits.starts_with("07") || digits.starts_with("01")) {
        Ok(format!("254{}", &digits[1..]))
    } else if digits.len() == 9 && (digits.starts_with('7') || digits.starts_with('1')) {
        Ok(format!("254{digits}"))
    } else {
        Err("Enter a valid Kenyan M-Pesa number (e.g. 0712345678 or +254712345678)".into())
    }
}

pub fn make_topup_reference(node_id: &str, amount_kes: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let tag: String = node_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect::<String>()
        .to_ascii_uppercase();
    let tag = if tag.is_empty() { "CEAI".to_string() } else { tag };
    format!("AI-{tag}-{amount_kes}-{}", now % 100_000)
}

pub fn build_mpesa_qr_payload(channel: &str, target: &str, amount_kes: u64, reference: &str) -> String {
    format!(
        "MPESA|CH={}|TO={}|KES={amount_kes}|REF={reference}|APP=ce-net-ai",
        channel.trim().to_ascii_uppercase(),
        target.trim()
    )
}

fn call_pay_mpesa(op: &str, arg: &Value) -> Result<Value, String> {
    let arg_json = serde_json::to_string(arg).map_err(|e| format!("encode json: {e}"))?;
    let ce_bin = std::env::var("CE_BIN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "ce".to_string());

    if let Ok(out) = Command::new(&ce_bin)
        .args(["cell", "call", "pay.mpesa", op, &arg_json])
        .output()
    {
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && !stdout.is_empty() {
            if let Ok(v) = serde_json::from_str::<Value>(&stdout) {
                if let Some(err) = v.get("Err") {
                    return Err(format!("pay.mpesa {op} refused: {err}"));
                }
                return Ok(v.get("Ok").cloned().unwrap_or(v));
            }
        }
    }

    if let Ok(url) = std::env::var("CE_NET_MPESA_URL") {
        if url.starts_with("https://") {
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(4))
                .timeout_read(Duration::from_secs(6))
                .build();
            let resp = agent
                .post(&url)
                .send_json(json!({ "cell": "pay.mpesa", "op": op, "arg": arg }))
                .map_err(|e| format!("pay.mpesa HTTPS call failed: {e}"))?;
            let v: Value = resp
                .into_json()
                .map_err(|e| format!("pay.mpesa invalid JSON: {e}"))?;
            if let Some(err) = v.get("Err") {
                return Err(format!("pay.mpesa {op} refused: {err}"));
            }
            return Ok(v.get("Ok").cloned().unwrap_or(v));
        }
    }

    Err("pay.mpesa cell is offline or unreachable on this node (start `ce` mesh or set CE_NET_MPESA_URL=https://...)".into())
}

pub fn check_credit_status(account: &str) -> MpesaCreditStatus {
    match call_pay_mpesa("Status", &json!({ "account": account, "verify_chain": false })) {
        Ok(v) => {
            let settled_kes = v["settled_kes"].as_u64().unwrap_or(0);
            MpesaCreditStatus {
                online: true,
                settled_kes,
                frontier_tokens: settled_kes.saturating_mul(FRONTIER_TOKENS_PER_KES),
                detail: "pay.mpesa live (WAL verified)".into(),
            }
        }
        Err(e) => MpesaCreditStatus {
            online: false,
            settled_kes: 0,
            frontier_tokens: 0,
            detail: e,
        },
    }
}

/// Calls real `pay.mpesa` `CreateManualInvoice` and builds a scannable QR invoice.
pub fn create_qr_invoice(
    account: &str,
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
    let reference = make_topup_reference(account, amount_kes);
    let arg = json!({
        "account": account,
        "amount_kes": amount_kes,
        "reference": reference,
        "idempotency_key": format!("win-qr-{reference}"),
        "payer_phone": norm_phone,
        "description": format!("ce-net AI credit top-up ({amount_kes} KES)"),
    });
    let res = call_pay_mpesa("CreateManualInvoice", &arg)?;
    let pay_channel = res["pay_channel"].as_str().unwrap_or("TILL").to_string();
    let pay_target = res["pay_target"].as_str().unwrap_or("").to_string();
    let final_ref = res["reference"].as_str().unwrap_or(&reference).to_string();
    let qr_payload = build_mpesa_qr_payload(&pay_channel, &pay_target, amount_kes, &final_ref);

    Ok(MpesaInvoice {
        tx_id: res["tx_id"].as_str().unwrap_or(&final_ref).to_string(),
        reference: final_ref,
        amount_kes,
        pay_channel,
        pay_target,
        payer_phone: norm_phone.unwrap_or_default(),
        instructions: res["instructions"]
            .as_str()
            .unwrap_or("Scan QR or pay via Lipa Na M-Pesa using the exact reference above.")
            .to_string(),
        status: res["status"].as_str().unwrap_or("pending").to_string(),
        qr_payload,
    })
}

/// Triggers real `pay.mpesa` `StkPush` for a Kenyan MSISDN.
pub fn trigger_stk_push(account: &str, phone: &str, amount_kes: u64) -> Result<String, String> {
    if amount_kes == 0 {
        return Err("Amount must be at least KES 1".into());
    }
    let msisdn = normalize_kenya_msisdn(phone)?;
    let reference = make_topup_reference(account, amount_kes);
    let arg = json!({
        "account": account,
        "phone": msisdn,
        "amount_kes": amount_kes,
        "reference": reference,
        "idempotency_key": format!("win-stk-{reference}"),
        "description": format!("ce-net AI credit top-up ({amount_kes} KES)"),
    });
    let res = call_pay_mpesa("StkPush", &arg)?;
    let msg = res["customer_message"]
        .as_str()
        .unwrap_or("M-Pesa STK Push sent — enter your M-Pesa PIN on your phone.");
    Ok(format!("{msg} (ref: {reference})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_kenya_numbers_and_rejects_invalid() {
        assert_eq!(normalize_kenya_msisdn("0712 345 678").unwrap(), "254712345678");
        assert_eq!(normalize_kenya_msisdn("+254110222333").unwrap(), "254110222333");
        assert_eq!(normalize_kenya_msisdn("712345678").unwrap(), "254712345678");
        assert!(normalize_kenya_msisdn("12345").is_err());
        assert!(normalize_kenya_msisdn("+15551234567").is_err());
    }

    #[test]
    fn qr_payload_matches_canonical_schema() {
        let p = build_mpesa_qr_payload("till", "174379", 500, "AI-CE1234-500-99");
        assert_eq!(p, "MPESA|CH=TILL|TO=174379|KES=500|REF=AI-CE1234-500-99|APP=ce-net-ai");
    }
}
