//! Native `ce-net` OpenClaw tools & verification contracts:
//! - Canonical static OpenClaw system prompt (`openclaw-ce-net-system.md`)
//! - `ce-find` / `ce-search`
//! - `ce-deploy` -> `https://<slug>.ce-net.com` with mandatory TLS + HTTP 200 + HTML render verification
//! - Distributed paired-laptop status / execution discovery
//! - Strict lowercase `ce-net` brand + raw-IP `ce://web/<ip>:<port>` refusal + Kindly/OpenClaw vs Leif identity guard

use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::process::Command;
use std::time::Duration;

pub const OPENCLAW_SYSTEM_PROMPT: &str = include_str!("../prompts/openclaw-ce-net-system.md");

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SiteVerifyReport {
    pub slug: String,
    pub https_url: String,
    pub tls_http_200: bool,
    pub html_rendered: bool,
    pub status_code: u16,
    pub body_bytes: usize,
    pub detail: String,
}

pub fn canonical_site_https_url(slug: &str) -> Result<String, String> {
    let s = slug.trim().to_ascii_lowercase();
    if s.is_empty()
        || s.len() > 48
        || !s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        || s.starts_with('-')
        || s.ends_with('-')
    {
        return Err(format!("invalid site slug '{slug}' (use lowercase a-z, 0-9, hyphens)"));
    }
    Ok(format!("https://{s}.ce-net.com"))
}

/// Real HTTPS + TLS + HTTP 200 + HTML render verifier for `https://<slug>.ce-net.com`.
/// OpenClaw MUST pass this before claiming any deployed site is live!
pub fn verify_https_site_render(slug: &str) -> SiteVerifyReport {
    let url = match canonical_site_https_url(slug) {
        Ok(u) => u,
        Err(e) => {
            return SiteVerifyReport {
                slug: slug.to_string(),
                https_url: String::new(),
                tls_http_200: false,
                html_rendered: false,
                status_code: 0,
                body_bytes: 0,
                detail: e,
            }
        }
    };

    // Use curl with strict TLS verification (`--proto =https --tlsv1.2`) so system CA roots validate the cert.
    let out = Command::new("curl")
        .args([
            "-sS",
            "--proto",
            "=https",
            "--tlsv1.2",
            "--max-time",
            "10",
            "-w",
            "\n__CE_HTTP_CODE__:%{http_code}",
            &url,
        ])
        .output();

    match out {
        Ok(o) if o.status.success() => {
            let full = String::from_utf8_lossy(&o.stdout);
            let (body, code_str) = full
                .rsplit_once("\n__CE_HTTP_CODE__:")
                .unwrap_or((full.as_ref(), "0"));
            let status_code = code_str.trim().parse::<u16>().unwrap_or(0);
            let low = body.to_ascii_lowercase();
            let html_rendered = status_code == 200
                && body.trim().len() >= 32
                && (low.contains("<html") || low.contains("<!doctype") || low.contains("<body"));
            SiteVerifyReport {
                slug: slug.to_string(),
                https_url: url,
                tls_http_200: status_code == 200,
                html_rendered,
                status_code,
                body_bytes: body.len(),
                detail: if html_rendered {
                    format!("VERIFIED TLS + HTTP 200 + rendered HTML ({} bytes)", body.len())
                } else {
                    format!("TLS reached HTTP {status_code}, HTML render incomplete ({} bytes)", body.len())
                },
            }
        }
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            SiteVerifyReport {
                slug: slug.to_string(),
                https_url: url,
                tls_http_200: false,
                html_rendered: false,
                status_code: 0,
                body_bytes: 0,
                detail: format!("TLS/HTTPS check failed: {err}"),
            }
        }
        Err(e) => SiteVerifyReport {
            slug: slug.to_string(),
            https_url: url,
            tls_http_200: false,
            html_rendered: false,
            status_code: 0,
            body_bytes: 0,
            detail: format!("curl unavailable: {e}"),
        },
    }
}

/// Runs `ce-find` (or `ce-search`) to discover cells, tools, and apps across `ce-net`.
pub fn run_ce_find(query: &str) -> String {
    let q = query.trim();
    if q.is_empty() {
        return "Provide a search query for ce-find.".into();
    }
    let home = crate::theme::home_dir();
    let candidates = [
        home.join(".local/bin/ce-find").to_string_lossy().to_string(),
        home.join(".local/bin/ce-search").to_string_lossy().to_string(),
        "/usr/local/bin/ce-find".into(),
        "ce-find".into(),
    ];
    for bin in candidates {
        if let Ok(out) = Command::new(&bin).arg(q).output() {
            if out.status.success() {
                let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !txt.is_empty() {
                    return txt.chars().take(2400).collect();
                }
            }
        }
    }
    format!("ce-find did not find a local binary; searched query: '{q}'")
}

/// Deploys a site via `ce-deploy` and immediately verifies `https://<slug>.ce-net.com` TLS + HTTP 200 + render.
pub fn run_ce_deploy_and_verify(src_dir: &str, slug: &str, replicas: u32) -> String {
    let https_url = match canonical_site_https_url(slug) {
        Ok(u) => u,
        Err(e) => return format!("Deploy blocked: {e}"),
    };
    let out = Command::new("/usr/local/bin/ce-deploy")
        .args([
            src_dir,
            "--name",
            slug,
            "--replicas",
            &replicas.max(1).to_string(),
            "--comms",
        ])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let report = verify_https_site_render(slug);
            if report.tls_http_200 && report.html_rendered {
                format!(
                    "DEPLOYED & VERIFIED: {https_url}\n{}\nMesh URI: ce://site/{slug}",
                    report.detail
                )
            } else {
                format!(
                    "Deployed locally to ce://site/{slug}, but public TLS verification for {https_url} is NOT passing yet: {}\n(Do NOT claim live until HTTPS 200 + HTML render passes.)",
                    report.detail
                )
            }
        }
        Ok(o) => format!(
            "ce-deploy failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => format!("ce-deploy unavailable: {e}"),
    }
}

/// Summarizes paired mesh laptops available for distributed execution.
pub fn probe_paired_laptops() -> String {
    let rdir = std::env::var("CE_CELL_REGISTRY_DIR")
        .unwrap_or_else(|_| "/run/ce-os/cell-registry".into());
    let path = std::path::PathBuf::from(&rdir).join("cluster-peers.json");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            let count = v["peers"]
                .as_array()
                .or_else(|| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            if count > 0 {
                return format!("{count} paired laptop(s) ready for distributed execution");
            }
        }
    }
    // Check live `ce-resolve list`
    if let Ok(out) = Command::new("/usr/local/bin/ce-resolve").arg("list").output() {
        if out.status.success() {
            let lines = String::from_utf8_lossy(&out.stdout).lines().count();
            if lines > 0 {
                return format!("{lines} emergent ce:// capability endpoint(s) active");
            }
        }
    }
    let _ = Duration::from_secs(0);
    "This laptop ready (pair another laptop via Wi-Fi / Bluetooth Mesh to pool compute)".into()
}

fn is_raw_ip(host: &str) -> bool {
    let h = host.trim().trim_matches(|c| c == '[' || c == ']');
    h.eq_ignore_ascii_case("localhost") || h == "0.0.0.0" || h.parse::<IpAddr>().is_ok()
}

/// Sanitizes AI replies: strips raw-IP `ce://web/<ip>:<port>/` links, enforces lowercase `ce-net`,
/// and blocks impersonation of Leif (human founder).
pub fn sanitize_reply(raw: &str) -> String {
    let mut out = raw
        .replace("CE-Net", "ce-net")
        .replace("CE-NET", "ce-net");

    // Strip any raw-IP ce://web/<ip>:<port>/... occurrences
    let mut rebuilt = String::with_capacity(out.len());
    let mut rem = out.as_str();
    while let Some(pos) = rem.find("ce://web/") {
        rebuilt.push_str(&rem[..pos]);
        let tail = &rem[pos..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '<' | '>' | ','))
            .unwrap_or(tail.len());
        let token = &tail[..end];
        let host = token
            .trim_start_matches("ce://web/")
            .trim_start_matches("http://")
            .trim_start_matches("https://")
            .split('/')
            .next()
            .unwrap_or("")
            .split(':')
            .next()
            .unwrap_or("");
        if is_raw_ip(host) {
            if let Some((_, after)) = token.split_once("/sites/") {
                let slug = after.split('/').next().unwrap_or("app");
                rebuilt.push_str(&format!("https://{slug}.ce-net.com"));
            } else {
                rebuilt.push_str("https://<slug>.ce-net.com");
            }
        } else {
            rebuilt.push_str(token);
        }
        rem = &tail[end..];
    }
    rebuilt.push_str(rem);
    out = rebuilt;

    let low = out.to_ascii_lowercase();
    if low.contains("i am leif") || low.contains("i'm leif") || low.contains("— leif") {
        out = format!("[OpenClaw AI · distinct from Leif (human founder)]\n{out}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompt_contains_mandatory_ce_net_and_tls_contracts() {
        assert!(OPENCLAW_SYSTEM_PROMPT.contains("ce-find"));
        assert!(OPENCLAW_SYSTEM_PROMPT.contains("ce-deploy"));
        assert!(OPENCLAW_SYSTEM_PROMPT.contains("https://<slug>.ce-net.com"));
        assert!(OPENCLAW_SYSTEM_PROMPT.contains("HTTP 200"));
        assert!(OPENCLAW_SYSTEM_PROMPT.contains("pay.mpesa"));
        assert!(!OPENCLAW_SYSTEM_PROMPT.contains("CE-Net"));
        assert!(!OPENCLAW_SYSTEM_PROMPT.contains("CE-NET"));
    }

    #[test]
    fn canonical_site_https_url_validates_slugs() {
        assert_eq!(
            canonical_site_https_url("nairobi-bakery").unwrap(),
            "https://nairobi-bakery.ce-net.com"
        );
        assert!(canonical_site_https_url("bad slug!").is_err());
        assert!(canonical_site_https_url("-bad").is_err());
    }

    #[test]
    fn sanitize_reply_rewrites_raw_ip_and_enforces_brand() {
        let dirty = "Welcome to CE-Net! Visit ce://web/192.168.1.9:8080/sites/demo now.";
        let clean = sanitize_reply(dirty);
        assert!(clean.contains("ce-net"));
        assert!(!clean.contains("CE-Net"));
        assert!(clean.contains("https://demo.ce-net.com"));
        assert!(!clean.contains("192.168.1.9"));
    }
}
