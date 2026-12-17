//! `ce-resolve` — Pure-Rust Canonical `ce://` Protocol URI Resolver (`.cell/` `net.uri.resolve`).
//! Zero hardcoded ports & ZERO raw-IP `ce://web/<ip>:<port>/` links:
//! - Normalizes legacy `cell://` -> `ce://`
//! - Detects & eliminates broken `ce://web/<raw-ip>[:<port>]/...` links by reverse-mapping them to
//!   registered clean capability URIs (`ce://site/<slug>` or `ce://<cap>`) or failing closed with
//!   an actionable error telling the caller to deploy via `ce-deploy --name <slug>`!
//! - Resolves any `ce://` URI across `/run/ce-os/cell-registry/*.cell.json`, live `ui.market`
//!   `/sites/<slug>/` fallback, sibling org laptops (`/run/ce-os/cluster-peers.json`), and `cell.registry`.

use serde_json::{json, Value};
use std::env;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug)]
struct Entry {
    file: String,
    cap: String,
    ce_uri: String,
    endpoint: String,
    local_endpoint: String,
    status: String,
}

fn normalize_uri(raw: &str) -> String {
    let t = raw.trim();
    if let Some(rest) = t.strip_prefix("cell://") {
        format!("ce://{rest}")
    } else if let Some(rest) = t.strip_prefix("CELL://") {
        format!("ce://{rest}")
    } else if let Some(rest) = t.strip_prefix("CE://") {
        format!("ce://{rest}")
    } else {
        t.to_string()
    }
}

fn reg_dir() -> PathBuf {
    env::var("CE_CELL_REGISTRY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/run/ce-os/cell-registry"))
}

fn split_query(u: &str) -> (&str, Option<&str>) {
    match u.split_once('?') {
        Some((base, q)) if !q.is_empty() => (base, Some(q)),
        Some((base, _)) => (base, None),
        None => (u, None),
    }
}

fn attach_query(base: &str, q: Option<&str>) -> String {
    match q {
        Some(qs) if !qs.is_empty() => {
            let sep = if base.contains('?') { '&' } else { '?' };
            format!("{base}{sep}{qs}")
        }
        _ => base.to_string(),
    }
}

/// Extract host (without port/brackets) from a `host[:port]` authority string.
fn extract_host(authority: &str) -> &str {
    let auth = authority.rsplit('@').next().unwrap_or(authority);
    if auth.starts_with('[') {
        if let Some(end) = auth.find(']') {
            return &auth[1..end];
        }
    }
    match auth.split_once(':') {
        Some((h, _)) => h,
        None => auth,
    }
}

/// Returns true if `host` is a raw IP literal, `localhost`, `.local`, single-label LAN host, or loopback address.
fn is_raw_ip_or_local_host(host: &str) -> bool {
    let h = host.trim().trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    if h == "localhost" || h.ends_with(".localhost") || h.ends_with(".local") || h == "0.0.0.0" {
        return true;
    }
    if h.parse::<IpAddr>().is_ok() {
        return true;
    }
    // Single-label bare hostname (e.g. `defab-laptop`) cannot have a public trusted TLS cert
    if !h.contains('.') {
        return true;
    }
    false
}

/// Returns true if `authority` specifies an explicit non-443 port (e.g. `:19714`, `:8080`).
/// Blindly prepending `https://` onto a plain-HTTP ephemeral port causes `Error performing TLS handshake`.
fn has_non_tls_port(authority: &str) -> bool {
    let auth = authority.rsplit('@').next().unwrap_or(authority);
    let port_str = if auth.starts_with('[') {
        auth.rsplit_once("]:").map(|(_, p)| p)
    } else {
        auth.rsplit_once(':').map(|(_, p)| p)
    };
    match port_str.and_then(|p| p.parse::<u16>().ok()) {
        Some(port) => port != 443,
        None => false,
    }
}

/// Inspects a URI and returns `Some((authority, path_with_leading_slash_or_empty))` if it is a
/// forbidden raw-IP / raw-port `ce://web/<ip-or-host>[:<port>]/...` (or `http://<ip>:<port>/...`) link.
fn parse_raw_ip_web_uri(uri: &str) -> Option<(String, String, Option<String>)> {
    let norm = normalize_uri(uri);
    let (base, q) = split_query(&norm);
    let is_ce_web = base.starts_with("ce://web/");
    let rest = base
        .strip_prefix("ce://web/")
        .or_else(|| base.strip_prefix("http://"))
        .or_else(|| base.strip_prefix("https://"))?;
    let rest = rest
        .strip_prefix("http://")
        .or_else(|| rest.strip_prefix("https://"))
        .unwrap_or(rest);
    let (auth, path) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, String::new()),
    };
    let host = extract_host(auth);
    if is_raw_ip_or_local_host(host) || (is_ce_web && has_non_tls_port(auth)) {
        Some((auth.to_string(), path, q.map(String::from)))
    } else {
        None
    }
}

fn load_registry_from(dir: &Path) -> Vec<Entry> {
    let mut entries = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return entries;
    };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else { continue };
        if !name.ends_with(".cell.json") && !name.ends_with(".json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&p) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else { continue };
        if !v.is_object() {
            continue;
        }
        let ce_uri = normalize_uri(
            v["ce_uri"]
                .as_str()
                .or_else(|| v["cell_uri"].as_str())
                .or_else(|| v["uri"].as_str())
                .unwrap_or(""),
        );
        let endpoint = normalize_ep(
            v["endpoint"]
                .as_str()
                .or_else(|| v["door_addr"].as_str())
                .unwrap_or(""),
        );
        let local_endpoint = normalize_ep(v["local_endpoint"].as_str().unwrap_or(""));
        let cap = v["cap"]
            .as_str()
            .or_else(|| v["capability"].as_str())
            .or_else(|| v["cell"].as_str())
            .unwrap_or(name)
            .to_string();
        let status = v["status"].as_str().unwrap_or("live").to_string();
        if !ce_uri.is_empty() || !endpoint.is_empty() || !local_endpoint.is_empty() {
            entries.push(Entry {
                file: name.to_string(),
                cap,
                ce_uri,
                endpoint,
                local_endpoint,
                status,
            });
        }
    }
    entries
}

fn normalize_ep(raw: &str) -> String {
    let s = raw.trim().trim_end_matches('/');
    if s.is_empty() {
        return String::new();
    }
    if s.starts_with("http://") || s.starts_with("https://") || s.starts_with("tcp://") {
        s.to_string()
    } else if !s.contains("://") && s.contains(':') {
        format!("http://{s}")
    } else {
        String::new()
    }
}

fn load_local_registry() -> Vec<Entry> {
    load_registry_from(&reg_dir())
}

/// Try to reverse-map a raw-IP `ce://web/<ip>:<port>/...` or `http://<ip>:<port>/...` URL into
/// its canonical `ce://` capability URI (e.g. `ce://site/<slug>` or `ce://ops`).
fn reverse_map_raw_ip(raw_uri: &str, entries: &[Entry]) -> Option<String> {
    let (auth, path, query) = parse_raw_ip_web_uri(raw_uri)?;
    let trimmed_path = path.trim_start_matches('/');

    // 1. Direct `/sites/<slug>[/<tail>]` pattern -> canonical `ce://site/<slug>[/<tail>]`
    if let Some(after_sites) = trimmed_path.strip_prefix("sites/") {
        let clean = after_sites.trim_matches('/');
        if !clean.is_empty() {
            let mut parts = clean.splitn(2, '/');
            let slug = parts.next().unwrap_or("");
            if !slug.is_empty()
                && slug
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            {
                let base = match parts.next() {
                    Some(tail) if !tail.is_empty() => format!("ce://site/{slug}/{tail}"),
                    _ => format!("ce://site/{slug}"),
                };
                return Some(attach_query(&base, query.as_deref()));
            }
        }
    }

    // 2. Match against registered endpoints in `/run/ce-os/cell-registry/*.cell.json`
    let needle_full = format!("http://{auth}{path}").trim_end_matches('/').to_string();
    let needle_origin = format!("http://{auth}");
    let mut best: Option<(usize, String)> = None;
    for e in entries {
        if e.ce_uri.is_empty() || e.ce_uri.starts_with("ce://web/") {
            continue;
        }
        for ep in [&e.endpoint, &e.local_endpoint] {
            if ep.is_empty() {
                continue;
            }
            let ep_clean = ep.trim_end_matches('/');
            if needle_full == ep_clean {
                let cand = attach_query(e.ce_uri.trim_end_matches('/'), query.as_deref());
                return Some(cand);
            }
            if let Some(suffix) = needle_full.strip_prefix(&format!("{ep_clean}/")) {
                let score = ep_clean.len();
                let cand = attach_query(
                    &format!("{}/{suffix}", e.ce_uri.trim_end_matches('/')),
                    query.as_deref(),
                );
                if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                    best = Some((score, cand));
                }
            } else if ep_clean == needle_origin {
                let score = ep_clean.len();
                let cand = if trimmed_path.is_empty() {
                    attach_query(e.ce_uri.trim_end_matches('/'), query.as_deref())
                } else {
                    attach_query(
                        &format!("{}/{trimmed_path}", e.ce_uri.trim_end_matches('/')),
                        query.as_deref(),
                    )
                };
                if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                    best = Some((score, cand));
                }
            }
        }
    }
    best.map(|(_, uri)| uri)
}

/// Canonicalizes a URI into clean `ce://` form.
/// Rejects unregistered raw-IP `ce://web/<ip>:<port>/` links with an actionable error.
fn canonicalize_uri_with_entries(raw_uri: &str, entries: &[Entry]) -> Result<String, String> {
    let norm = normalize_uri(raw_uri);
    if norm.starts_with("ce://web/") {
        if parse_raw_ip_web_uri(&norm).is_some() {
            if let Some(mapped) = reverse_map_raw_ip(&norm, entries) {
                return Ok(mapped);
            }
            return Err(format!(
                "REFUSED broken raw-IP/raw-port URI '{norm}': never emit ce://web/<ip-or-host>:<port>/ (causes TLS handshake errors). Deploy with `ce-deploy <dir> --name <slug>` for `https://<slug>.ce-net.com/` and `ce://site/<slug>`."
            ));
        }
        return Ok(norm);
    }
    if norm.starts_with("http://") || norm.starts_with("https://") {
        if let Some(mapped) = reverse_map_raw_ip(&norm, entries) {
            return Ok(mapped);
        }
    }
    Ok(norm)
}

fn resolve_from_peers(uri: &str) -> Option<String> {
    let raw = fs::read_to_string("/run/ce-os/cluster-peers.json").ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let peers = v["peers"].as_array()?;
    let (base_uri, q) = split_query(uri);
    let norm = base_uri.trim_end_matches('/');
    for p in peers {
        if p["self"].as_bool() == Some(true) {
            continue;
        }
        let Some(ip) = p["ip"].as_str() else { continue };
        let port = p["port"].as_u64().unwrap_or(0);
        if port == 0 {
            continue;
        }
        if let Ok(out) = Command::new("curl")
            .args([
                "--noproxy",
                "*",
                "-fsS",
                "--max-time",
                "2",
                &format!("http://{ip}:{port}/v1/caps"),
            ])
            .output()
        {
            if out.status.success() {
                if let Ok(cv) = serde_json::from_slice::<Value>(&out.stdout) {
                    if let Some(caps) = cv["caps"].as_array() {
                        for c in caps {
                            let c_uri = normalize_uri(
                                c["ce_uri"]
                                    .as_str()
                                    .or_else(|| c["cell_uri"].as_str())
                                    .unwrap_or(""),
                            );
                            let ep = normalize_ep(c["endpoint"].as_str().unwrap_or(""));
                            if c_uri.is_empty() || ep.is_empty() {
                                continue;
                            }
                            let c_base = c_uri.trim_end_matches('/');
                            if norm == c_base {
                                return Some(attach_query(&ep, q));
                            }
                            if let Some(suffix) = norm.strip_prefix(&format!("{c_base}/")) {
                                return Some(attach_query(&format!("{ep}/{suffix}"), q));
                            }
                        }
                    }
                }
            }
        }
        if norm == "ce://llm/rpc-worker" {
            return Some(format!("tcp://{ip}:50052"));
        }
    }
    None
}

fn best_ep(e: &Entry) -> Option<&str> {
    if !e.local_endpoint.is_empty() {
        Some(e.local_endpoint.as_str())
    } else if !e.endpoint.is_empty() {
        Some(e.endpoint.as_str())
    } else {
        None
    }
}

fn resolve_uri_with_entries(raw_uri: &str, entries: &[Entry], allow_remote: bool) -> Result<String, String> {
    let canonical = canonicalize_uri_with_entries(raw_uri, entries)?;
    if canonical.starts_with("http://") || canonical.starts_with("https://") {
        return Ok(canonical);
    }
    if !canonical.starts_with("ce://") {
        return Err(format!("Expected ce:// URI, got: {raw_uri}"));
    }
    // Public domain web bridge (non-IP!) e.g. ce://web/github.com/org -> https://github.com/org
    if let Some(rest) = canonical.strip_prefix("ce://web/") {
        return Ok(format!("https://{rest}"));
    }

    let (uri_no_q, query) = split_query(&canonical);
    let uri = uri_no_q.trim_end_matches('/');

    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| {
        let ar = if a.file.contains("ready") { 0 } else { 1 };
        let br = if b.file.contains("ready") { 0 } else { 1 };
        ar.cmp(&br).then_with(|| b.ce_uri.len().cmp(&a.ce_uri.len()))
    });

    // 1. Exact or prefix match on registered `ce_uri`
    for e in &sorted {
        let base = e.ce_uri.trim_end_matches('/');
        let Some(ep) = best_ep(e) else { continue };
        if base.is_empty() {
            continue;
        }
        if uri == base {
            let out = if base.starts_with("ce://site/") && !ep.ends_with('/') {
                format!("{ep}/")
            } else {
                ep.to_string()
            };
            return Ok(attach_query(&out, query));
        }
        if let Some(suffix) = uri.strip_prefix(&format!("{base}/")) {
            return Ok(attach_query(&format!("{ep}/{suffix}"), query));
        }
    }

    // 2. Match by capability name / well-known aliases
    let rest = &uri["ce://".len()..];
    let (head, path_part) = match rest.split_once('/') {
        Some((a, b)) => (a, Some(b)),
        None => (rest, None),
    };
    let dot_cap = rest.replace('/', ".");
    for e in &sorted {
        let Some(ep) = best_ep(e) else { continue };
        if e.cap == head || e.cap == dot_cap {
            let out = match path_part {
                Some(p) if e.cap == head => format!("{ep}/{p}"),
                _ => ep.to_string(),
            };
            return Ok(attach_query(&out, query));
        }
    }

    // 3. Fallback for `ce://site/<slug>[/<tail>]` via live `ui.market` endpoint (handles rotated ports)
    if head == "site" {
        if let Some(after) = path_part {
            let (slug, tail) = match after.split_once('/') {
                Some((s, t)) => (s, Some(t)),
                None => (after, None),
            };
            if !slug.is_empty() {
                if let Some(mkt) = sorted
                    .iter()
                    .find(|e| e.cap == "ui.market" || e.cap == "market.catalog" || e.ce_uri == "ce://market")
                    .and_then(best_ep)
                {
                    let site_url = match tail {
                        Some(t) if !t.is_empty() => format!("{mkt}/sites/{slug}/{t}"),
                        _ => format!("{mkt}/sites/{slug}/"),
                    };
                    return Ok(attach_query(&site_url, query));
                }
            }
        }
    }

    // 3b. Well-known `ce://devices` / `ce://cap/devices` -> local ce.devices cell or live HTTPS fleet directory
    if head == "devices" || (head == "cap" && path_part == Some("devices")) {
        if let Some(dev_ep) = sorted
            .iter()
            .find(|e| e.cap == "ce.devices" || e.ce_uri == "ce://devices" || e.ce_uri == "ce://cap/devices")
            .and_then(best_ep)
        {
            return Ok(attach_query(dev_ep, query));
        }
        return Ok(attach_query("https://coms.ce-net.com/v1/devices/ui", query));
    }

    // 4. Well-known views hosted by `ui.market`
    let view_q = match head {
        "ops" => Some("view=ops"),
        "home" => Some("view=home"),
        "qwen4" => Some("view=qwen4"),
        "games" => Some("view=games"),
        "market" => Some(""),
        _ => None,
    };
    if let Some(vq) = view_q {
        if let Some(mkt) = sorted
            .iter()
            .find(|e| e.cap == "ui.market" || e.cap == "market.catalog" || e.ce_uri == "ce://market")
            .and_then(best_ep)
        {
            let eff_q = query.or_else(|| if vq.is_empty() { None } else { Some(vq) });
            return Ok(attach_query(&format!("{mkt}/"), eff_q));
        }
    }

    if allow_remote {
        if let Some(peer_ep) = resolve_from_peers(&canonical) {
            return Ok(peer_ep);
        }

        // Fallback for `ce://site/<slug>[/<tail>]` -> live Cloudflare wildcard https://<slug>.ce-net.com/
        if head == "site" {
            if let Some(after) = path_part {
                let (slug, tail) = match after.split_once('/') {
                    Some((s, t)) => (s, Some(t)),
                    None => (after, None),
                };
                let valid_slug = (3..=40).contains(&slug.len())
                    && slug.as_bytes()[0].is_ascii_lowercase()
                    && !slug.ends_with('-')
                    && !slug.contains("--")
                    && slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                if valid_slug {
                    let pub_url = match tail {
                        Some(t) if !t.is_empty() => format!("https://{slug}.ce-net.com/{t}"),
                        _ => format!("https://{slug}.ce-net.com/"),
                    };
                    if let Ok(out) = Command::new("curl")
                        .args(["-fsSI", "--max-time", "3", &pub_url])
                        .output()
                    {
                        if out.status.success() {
                            return Ok(attach_query(&pub_url, query));
                        }
                    }
                }
            }
        }

        if let Ok(out) = Command::new("timeout")
            .args([
                "2",
                "ce",
                "cell",
                "call",
                "cell.registry",
                "Descriptor",
                &format!("\"{dot_cap}\""),
            ])
            .output()
        {
            if out.status.success() {
                if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
                    for k in ["endpoint", "http_url", "url"] {
                        if let Some(ep) = v[k].as_str() {
                            let base = ep.trim_end_matches('/');
                            let out = match path_part {
                                Some(p) => format!("{base}/{p}"),
                                None => base.to_string(),
                            };
                            return Ok(attach_query(&out, query));
                        }
                    }
                }
            }
        }
    }

    Err(format!("Unresolved ce:// URI: {canonical}"))
}

fn resolve_uri(raw_uri: &str) -> Result<String, String> {
    let entries = load_local_registry();
    resolve_uri_with_entries(raw_uri, &entries, true)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("list") => {
            let rows: Vec<Value> = load_local_registry()
                .into_iter()
                .map(|e| {
                    json!({
                        "ce_uri": e.ce_uri,
                        "cap": e.cap,
                        "endpoint": e.endpoint,
                        "local_endpoint": e.local_endpoint,
                        "status": e.status,
                    })
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&rows).unwrap());
        }
        Some("canonicalize") if args.len() >= 2 => {
            let entries = load_local_registry();
            match canonicalize_uri_with_entries(&args[1], &entries) {
                Ok(c) => println!("{c}"),
                Err(e) => {
                    eprintln!("ce-resolve: {e}");
                    std::process::exit(4);
                }
            }
        }
        Some("fetch") if args.len() >= 2 => match resolve_uri(&args[1]) {
            Ok(url) => {
                let status = Command::new("curl")
                    .args(["--noproxy", "*", "-fsS", "--max-time", "15", &url])
                    .status();
                match status {
                    Ok(s) if s.success() => {}
                    _ => std::process::exit(3),
                }
            }
            Err(e) => {
                eprintln!("ce-resolve: {e}");
                std::process::exit(2);
            }
        },
        Some("resolve") if args.len() >= 2 => match resolve_uri(&args[1]) {
            Ok(ep) => println!("{ep}"),
            Err(e) => {
                eprintln!("ce-resolve: {e}");
                std::process::exit(2);
            }
        },
        Some(u) if !u.starts_with('-') => match resolve_uri(u) {
            Ok(ep) => println!("{ep}"),
            Err(e) => {
                eprintln!("ce-resolve: {e}");
                std::process::exit(2);
            }
        },
        _ => {
            eprintln!("usage: ce-resolve <ce://uri> | resolve <ce://uri> | canonicalize <uri> | list | fetch <ce://uri>");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> Vec<Entry> {
        vec![
            Entry {
                file: "ui.market.cell.json".into(),
                cap: "ui.market".into(),
                ce_uri: "ce://market".into(),
                endpoint: "http://192.168.88.10:44123".into(),
                local_endpoint: "http://127.0.0.1:44123".into(),
                status: "live".into(),
            },
            Entry {
                file: "site.kofi-solar.cell.json".into(),
                cap: "site.kofi-solar".into(),
                ce_uri: "ce://site/kofi-solar".into(),
                endpoint: "http://192.168.88.10:44123/sites/kofi-solar".into(),
                local_endpoint: "http://127.0.0.1:44123/sites/kofi-solar".into(),
                status: "live".into(),
            },
            Entry {
                file: "cloud.personal.cell.json".into(),
                cap: "cloud.personal".into(),
                ce_uri: "ce://cloud/personal".into(),
                endpoint: "http://192.168.88.10:49100".into(),
                local_endpoint: "http://127.0.0.1:49100".into(),
                status: "live".into(),
            },
        ]
    }

    #[test]
    fn rejects_unregistered_raw_ip_ce_web_links() {
        let entries = sample_entries();
        let err = canonicalize_uri_with_entries("ce://web/192.168.88.55:9999/", &entries).unwrap_err();
        assert!(err.contains("REFUSED broken raw-IP/raw-port URI"));
        let err2 = canonicalize_uri_with_entries("ce://web/127.0.0.1:8080/foo", &entries).unwrap_err();
        assert!(err2.contains("REFUSED broken raw-IP/raw-port URI"));
        let err3 = canonicalize_uri_with_entries("ce://web/localhost:3000/", &entries).unwrap_err();
        assert!(err3.contains("REFUSED broken raw-IP/raw-port URI"));
        let err4 = canonicalize_uri_with_entries("ce://web/defab-55448d6258f3:19714/", &entries).unwrap_err();
        assert!(err4.contains("REFUSED broken raw-IP/raw-port URI"));
        let err5 = canonicalize_uri_with_entries("ce://web/my-laptop.local:19714/app", &entries).unwrap_err();
        assert!(err5.contains("REFUSED broken raw-IP/raw-port URI"));
        let err6 = canonicalize_uri_with_entries("ce://web/example.com:19714/", &entries).unwrap_err();
        assert!(err6.contains("REFUSED broken raw-IP/raw-port URI"));
    }

    #[test]
    fn resolves_ce_devices_uri() {
        let entries = sample_entries();
        assert_eq!(
            resolve_uri_with_entries("ce://devices", &entries, false).unwrap(),
            "https://coms.ce-net.com/v1/devices/ui"
        );
    }

    #[test]
    fn rewrites_raw_ip_sites_and_registered_endpoints_to_clean_ce_uri() {
        let entries = sample_entries();
        assert_eq!(
            canonicalize_uri_with_entries("ce://web/192.168.88.10:44123/sites/kofi-solar/?ref=qr", &entries).unwrap(),
            "ce://site/kofi-solar?ref=qr"
        );
        assert_eq!(
            canonicalize_uri_with_entries("ce://web/192.168.88.10:49100/files", &entries).unwrap(),
            "ce://cloud/personal/files"
        );
        assert_eq!(
            canonicalize_uri_with_entries("http://127.0.0.1:44123/sites/my-shop/pricing.html", &entries).unwrap(),
            "ce://site/my-shop/pricing.html"
        );
    }

    #[test]
    fn resolves_clean_ce_site_and_capability_uris() {
        let entries = sample_entries();
        assert_eq!(
            resolve_uri_with_entries("ce://site/kofi-solar", &entries, false).unwrap(),
            "http://127.0.0.1:44123/sites/kofi-solar/"
        );
        assert_eq!(
            resolve_uri_with_entries("cell://site/kofi-solar/about.html?x=1", &entries, false).unwrap(),
            "http://127.0.0.1:44123/sites/kofi-solar/about.html?x=1"
        );
        assert_eq!(
            resolve_uri_with_entries("ce://cloud/personal", &entries, false).unwrap(),
            "http://127.0.0.1:49100"
        );
        assert_eq!(
            resolve_uri_with_entries("ce://web/github.com/ce-net", &entries, false).unwrap(),
            "https://github.com/ce-net"
        );
    }
}
