//! [neon] author: neon
//! Native `ce://` Protocol Launcher, App Switcher, and Dual `.cell` + Rust Cell Dispatch.
//!
//! Supports:
//! - Built-in `ce://` OS apps: `ce://launchpad`, `ce://accounts`, `ce://mesh`, `ce://compute`, `ce://settings`
//! - `.cell` packages (`ce-dotcell` / `.cell/dna.json` / `ce-cell-runner`)
//! - Native Rust cells (`ce-wire` / `ce-door` / `cell.toml`)
//! - Local freedesktop `.desktop` applications
//! - Mandatory Ed25519 `ce-cap` verification for privileged OS actions (`os.power`, `os.ceiling`,
//!   `os.update`, `os.install`, `os.skin`) and capability-scoped cell operations.

use crate::cap::{CapError, CapabilityGate, CapabilityToken, VerifiedGrant};
use crate::mesh::{CellPackageFormat, DiscoveredCell};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LaunchError {
    #[error("invalid ce:// URI '{0}'")]
    InvalidUri(String),
    #[error("unknown launcher target '{0}'")]
    NotFound(String),
    #[error("capability required for privileged action '{scope}'")]
    CapabilityRequired { scope: String },
    #[error("capability verification denied: {0}")]
    CapabilityDenied(#[from] CapError),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CeUri {
    pub app: String,
    pub route: String,
    pub query: Option<String>,
}

impl CeUri {
    pub fn parse(raw: &str) -> Result<Self, LaunchError> {
        let trimmed = raw.trim();
        // Canonical ce:// everywhere; cell:// accepted only as a silent alias.
        let rest = trimmed
            .strip_prefix("ce://")
            .or_else(|| trimmed.strip_prefix("cell://"))
            .ok_or_else(|| LaunchError::InvalidUri(raw.to_string()))?;
        if rest.is_empty() {
            return Err(LaunchError::InvalidUri(raw.to_string()));
        }
        let (path_part, query) = match rest.split_once('?') {
            Some((p, q)) => (p, Some(q.to_string())),
            None => (rest, None),
        };
        let (app, route) = match path_part.split_once('/') {
            Some((a, r)) => (a.to_string(), format!("/{r}")),
            None => (path_part.to_string(), "/".to_string()),
        };
        if app.is_empty() {
            return Err(LaunchError::InvalidUri(raw.to_string()));
        }
        Ok(Self { app, route, query })
    }

    pub fn canonical(&self) -> String {
        match &self.query {
            Some(q) => format!("ce://{}{}?{q}", self.app, self.route),
            None if self.route == "/" => format!("ce://{}", self.app),
            None => format!("ce://{}{}", self.app, self.route),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum LaunchKind {
    BuiltinCeApp,
    DotCellPackage,
    RustNativeCell,
    DualInteropCell,
    FreedesktopApp,
    PrivilegedOsAction,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LaunchEntry {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub uri: String,
    pub kind: LaunchKind,
    pub command: Vec<String>,
    pub required_scope: String,
    pub privileged: bool,
}

/// Verified dispatch plan returned after capability check succeeds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchPlan {
    pub entry: LaunchEntry,
    pub command: Vec<String>,
    pub verified_grant: Option<VerifiedGrant>,
}

/// Native `ce://` launcher catalog combining built-in apps, `.cell` packages, Rust cells, and `.desktop` apps.
pub struct CeLauncher {
    entries: Vec<LaunchEntry>,
    node_id: String,
}

impl CeLauncher {
    pub fn new(node_id: impl Into<String>) -> Self {
        let mut launcher = Self {
            entries: Vec::new(),
            node_id: node_id.into(),
        };
        launcher.register_builtins();
        launcher
    }

    fn register_builtins(&mut self) {
        let builtins = [
            (
                "observatory",
                "Foreman Observatory",
                "Canonical Dark Observatory HUD: specs, GPU fabric, ce://market & split mesh work",
                "ce://observatory",
                LaunchKind::BuiltinCeApp,
                vec!["ce-os-shell".into(), "hud".into(), "snapshot".into()],
                "ce.launch:observatory",
                false,
            ),
            (
                "market",
                "CE Market",
                "Emergent ce://market browser, capabilities & 1-click .cell install",
                "ce://market",
                LaunchKind::BuiltinCeApp,
                vec!["ce-os-shell".into(), "hud".into(), "market".into()],
                "ce.launch:market",
                false,
            ),
            (
                "launchpad",
                "CE Launchpad",
                "Mesh app index, capabilities & sovereign services",
                "ce://launchpad",
                LaunchKind::BuiltinCeApp,
                vec!["ce-os-shell".into(), "open".into(), "ce://launchpad".into()],
                "ce.launch:launchpad",
                false,
            ),
            (
                "accounts",
                "Accounts & Keys",
                "Ed25519 sovereign keys, delegated ce-cap grants & wallets",
                "ce://accounts",
                LaunchKind::BuiltinCeApp,
                vec!["ce-os-shell".into(), "open".into(), "ce://accounts".into()],
                "ce.launch:accounts",
                false,
            ),
            (
                "mesh",
                "ce-scale Mesh",
                "Live PQC WireGuard peers, exit nodes & DERP relays",
                "ce://mesh",
                LaunchKind::BuiltinCeApp,
                vec!["ce-os-shell".into(), "mesh".into(), "status".into()],
                "ce.launch:mesh",
                false,
            ),
            (
                "compute",
                "Compute & Yield",
                "Owner Ceiling Guard, AC-only lock, thermal limits & yield",
                "ce://compute",
                LaunchKind::BuiltinCeApp,
                vec!["ce-os-shell".into(), "ceiling".into(), "status".into()],
                "ce.launch:compute",
                false,
            ),
            (
                "settings",
                "OS Skins & Settings",
                "Hot-switch Wayland skins, Niri/COSMIC layout & typography",
                "ce://settings",
                LaunchKind::BuiltinCeApp,
                vec!["ce-os-shell".into(), "skin".into(), "list".into()],
                "ce.launch:settings",
                false,
            ),
            (
                "os-power",
                "System Power Control",
                "Capability-gated reboot / poweroff / suspend",
                "ce://settings/power",
                LaunchKind::PrivilegedOsAction,
                vec!["systemctl".into(), "poweroff".into()],
                "os.power",
                true,
            ),
            (
                "os-ceiling",
                "Modify Owner Ceiling",
                "Capability-gated CPU/RAM/thermal compute budget change",
                "ce://compute/ceiling",
                LaunchKind::PrivilegedOsAction,
                vec!["ce-os-shell".into(), "ceiling".into(), "set".into()],
                "os.ceiling",
                true,
            ),
            (
                "os-update",
                "OS Layer Update",
                "Capability-gated atomic ce-os Wayland SquashFS update",
                "ce://settings/update",
                LaunchKind::PrivilegedOsAction,
                vec!["ce-os-shell".into(), "system".into(), "update".into()],
                "os.update",
                true,
            ),
            (
                "os-install",
                "Install Mesh Cell/App",
                "Capability-gated cell-install / ce-dotcell install",
                "ce://launchpad/install",
                LaunchKind::PrivilegedOsAction,
                vec!["cell-install".into()],
                "os.install",
                true,
            ),
        ];

        for (id, title, subtitle, uri, kind, command, scope, privileged) in builtins {
            self.entries.push(LaunchEntry {
                id: id.to_string(),
                title: title.to_string(),
                subtitle: subtitle.to_string(),
                uri: uri.to_string(),
                kind,
                command,
                required_scope: scope.to_string(),
                privileged,
            });
        }
    }

    /// Register discovered `.cell` packages AND native Rust cells into the unified launcher.
    pub fn register_cells(&mut self, cells: &[DiscoveredCell]) {
        for cell in cells {
            let (kind, command, subtitle) = match cell.format {
                CellPackageFormat::DotCell => (
                    LaunchKind::DotCellPackage,
                    vec![
                        "ce-cell-runner".to_string(),
                        "run".to_string(),
                        cell.manifest_path.display().to_string(),
                    ],
                    format!(".cell package ({}) v{}", cell.runtime, cell.version),
                ),
                CellPackageFormat::RustCell => (
                    LaunchKind::RustNativeCell,
                    vec![
                        "ce".to_string(),
                        "cell".to_string(),
                        "call".to_string(),
                        cell.api.clone(),
                        "HealthOp".to_string(),
                        "{}".to_string(),
                    ],
                    format!("Native Rust cell ({}) v{}", cell.runtime, cell.version),
                ),
                CellPackageFormat::DualInterop => (
                    LaunchKind::DualInteropCell,
                    vec![
                        "ce".to_string(),
                        "cell".to_string(),
                        "call".to_string(),
                        cell.api.clone(),
                        "HealthOp".to_string(),
                        "{}".to_string(),
                    ],
                    format!(
                        "Dual .cell + Rust ce-wire cell ({}) v{}",
                        cell.runtime, cell.version
                    ),
                ),
            };

            let scope = cell
                .ops
                .first()
                .map(|o| o.needs_scope.clone())
                .unwrap_or_else(|| format!("{}:call", cell.api));

            self.entries.push(LaunchEntry {
                id: format!("cell:{}", cell.api),
                title: cell.name.clone(),
                subtitle,
                uri: format!("ce://cell/{}", cell.api),
                kind,
                command,
                required_scope: scope,
                privileged: true,
            });
        }
    }

    /// Scan freedesktop `.desktop` files (e.g. `/usr/share/applications`, `~/.local/share/applications`).
    pub fn scan_desktop_dirs(&mut self, dirs: &[PathBuf]) {
        for dir in dirs {
            if let Ok(read) = fs::read_dir(dir) {
                for entry in read.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) == Some("desktop") {
                        if let Some(app) = parse_desktop_file(&path) {
                            self.entries.push(app);
                        }
                    }
                }
            }
        }
    }

    pub fn entries(&self) -> &[LaunchEntry] {
        &self.entries
    }

    pub fn search(&self, query: &str) -> Vec<&LaunchEntry> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return self.entries.iter().collect();
        }
        self.entries
            .iter()
            .filter(|e| {
                e.title.to_lowercase().contains(&q)
                    || e.uri.to_lowercase().contains(&q)
                    || e.subtitle.to_lowercase().contains(&q)
                    || e.id.to_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn resolve_uri(&self, uri_or_id: &str) -> Result<&LaunchEntry, LaunchError> {
        if uri_or_id.starts_with("ce://") || uri_or_id.starts_with("cell://") {
            let parsed = CeUri::parse(uri_or_id)?;
            let canonical = parsed.canonical();
            if let Some(exact) = self.entries.iter().find(|e| e.uri == canonical) {
                return Ok(exact);
            }
            // Match `ce://cell/<api>` or built-in `ce://<app>`
            if let Some(found) = self
                .entries
                .iter()
                .find(|e| e.id == parsed.app || e.uri == format!("ce://{}", parsed.app))
            {
                return Ok(found);
            }
            return Err(LaunchError::NotFound(canonical));
        }

        self.entries
            .iter()
            .find(|e| e.id == uri_or_id || e.title.eq_ignore_ascii_case(uri_or_id))
            .ok_or_else(|| LaunchError::NotFound(uri_or_id.to_string()))
    }

    /// Build a verified `LaunchPlan`.
    /// Privileged OS actions and capability-scoped cells STRICTLY require a verified Ed25519 `ce-cap` token!
    pub fn prepare_launch(
        &self,
        uri_or_id: &str,
        token: Option<&CapabilityToken>,
        gate: &CapabilityGate,
        now_unix: u64,
    ) -> Result<LaunchPlan, LaunchError> {
        let entry = self.resolve_uri(uri_or_id)?.clone();

        let verified_grant = if entry.privileged {
            let tok = token.ok_or_else(|| LaunchError::CapabilityRequired {
                scope: entry.required_scope.clone(),
            })?;
            let grant =
                gate.verify_action(tok, &entry.required_scope, &self.node_id, now_unix)?;
            Some(grant)
        } else if let Some(tok) = token {
            // Even for unprivileged entries, if a token is provided, verify it cleanly.
            let grant =
                gate.verify_action(tok, &entry.required_scope, &self.node_id, now_unix)?;
            Some(grant)
        } else {
            None
        };

        Ok(LaunchPlan {
            command: entry.command.clone(),
            entry,
            verified_grant,
        })
    }
}

fn parse_desktop_file(path: &Path) -> Option<LaunchEntry> {
    let raw = fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut name = None;
    let mut exec = None;
    let mut comment = None;
    let mut no_display = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_entry = trimmed == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            match k.trim() {
                "Name" if name.is_none() => name = Some(v.trim().to_string()),
                "Exec" if exec.is_none() => exec = Some(v.trim().to_string()),
                "Comment" if comment.is_none() => comment = Some(v.trim().to_string()),
                "NoDisplay" => no_display = v.trim().eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }

    if no_display {
        return None;
    }
    let title = name?;
    let exec_str = exec?;
    let cmd: Vec<String> = exec_str
        .split_whitespace()
        .filter(|tok| !tok.starts_with('%'))
        .map(String::from)
        .collect();
    if cmd.is_empty() {
        return None;
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("desktop-app");

    Some(LaunchEntry {
        id: format!("desktop:{stem}"),
        title,
        subtitle: comment.unwrap_or_else(|| "Local Wayland / freedesktop application".to_string()),
        uri: format!("ce://app/{stem}"),
        kind: LaunchKind::FreedesktopApp,
        command: cmd,
        required_scope: format!("ce.launch:{stem}"),
        privileged: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap::SovereignIdentity;

    #[test]
    fn ce_uri_parses_and_enforces_capabilities_for_privileged_actions() {
        let uri = CeUri::parse("ce://compute/ceiling?ac=true").expect("parse ce uri");
        assert_eq!(uri.app, "compute");
        assert_eq!(uri.route, "/ceiling");
        assert_eq!(uri.query.as_deref(), Some("ac=true"));

        let id = SovereignIdentity::ephemeral();
        let gate = id.gate();
        let launcher = CeLauncher::new(id.node_id());
        let now = 1_800_000_000;

        // Read-only UI entry launches cleanly
        let mesh_plan = launcher
            .prepare_launch("ce://mesh", None, &gate, now)
            .expect("ce://mesh launches");
        assert_eq!(mesh_plan.entry.id, "mesh");

        // Privileged os.power MUST fail without a capability token
        assert!(matches!(
            launcher.prepare_launch("ce://settings/power", None, &gate, now),
            Err(LaunchError::CapabilityRequired { ref scope }) if scope == "os.power"
        ));

        // Privileged os.power MUST succeed with a valid Ed25519 ce-cap token
        let power_cap = CapabilityToken::mint_root(
            id.signing_key(),
            &id.verifying_key(),
            id.node_id(),
            vec!["os.power".into()],
            now,
            300,
        );
        let plan = launcher
            .prepare_launch("ce://settings/power", Some(&power_cap), &gate, now + 5)
            .expect("valid os.power cap succeeds");
        assert!(plan.verified_grant.is_some());
    }
}
