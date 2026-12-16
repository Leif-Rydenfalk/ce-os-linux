//! [neon] author: neon
//! Step 3 — Wi-Fi, Sovereign Mesh Identity, Owner Ceilings & Preinstalled Builder Kit (`src/network.rs`).
//!
//! Generates:
//! - NetworkManager `.nmconnection` profile (`/etc/NetworkManager/system-connections/<ssid>.nmconnection`, 0600)
//! - Sovereign device Ed25519 identity & mesh enrollment config (`/etc/ce-os/mesh.toml`)
//! - Owner compute ceiling policy (`/etc/ce-os/owner-ceilings.toml`: AC-only, non-metered Wi-Fi, instant pause)
//! - Preinstalled Builder Kit config & `ce-publish *.ce-net.com` launcher (`/etc/ce-os/builder-kit.toml`)

use crate::cap::{owner_full_caps, stranger_bwrap_caps};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WifiConfig {
    pub ssid: String,
    /// Empty string for open network; otherwise WPA2/WPA3 PSK.
    pub psk: String,
    pub hidden: bool,
    /// Mark as unmetered (`2` in NetworkManager) or metered (`1`) or auto (`0`).
    pub metered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OwnerCeilings {
    /// Only share compute when plugged into AC power (protects laptop battery).
    pub ac_power_only: bool,
    /// Never burn metered mobile hotspots / cellular tethering.
    pub non_metered_wifi_only: bool,
    /// Hardware/tray instant pause toggle (`Super+Shift+P` immediately drains mesh tasks).
    pub instant_pause_toggle: bool,
    pub max_cpu_percent: u8,
    pub max_ram_percent: u8,
    pub max_temp_celsius: u8,
}

impl Default for OwnerCeilings {
    fn default() -> Self {
        Self {
            ac_power_only: true,
            non_metered_wifi_only: true,
            instant_pause_toggle: true,
            max_cpu_percent: 70,
            max_ram_percent: 65,
            max_temp_celsius: 78,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BuilderKitConfig {
    /// Master toggle for the Preinstalled Builder Kit.
    pub enabled: bool,
    /// VSCodium preconfigured with obsidian theme & Rust/ce-net settings.
    pub vscodium: bool,
    /// Local / ce-scale Mesh AI Copilot (Ed25519 capability-authenticated).
    pub ai_copilot: bool,
    /// Multi-pane agent Terminal Swarms workspace.
    pub terminal_swarms: bool,
    /// 1-command `ce-publish *.ce-net.com` mesh web deployment CLI.
    pub one_command_ce_publish: bool,
    /// Default subdomain published via `ce-publish` (e.g. `moms-shop.ce-net.com`).
    pub default_publish_domain: String,
}

impl BuilderKitConfig {
    pub fn enabled_for(mesh_name: &str) -> Self {
        let slug = sanitize_dns_label(mesh_name);
        Self {
            enabled: true,
            vscodium: true,
            ai_copilot: true,
            terminal_swarms: true,
            one_command_ce_publish: true,
            default_publish_domain: format!("{slug}.ce-net.com"),
        }
    }

    pub fn disabled() -> Self {
        Self {
            enabled: false,
            vscodium: false,
            ai_copilot: false,
            terminal_swarms: false,
            one_command_ce_publish: false,
            default_publish_domain: String::new(),
        }
    }
}

/// [neon] Local LAN Build-Server Mode profile (`/etc/ce-os/build-server.toml`).
/// Compiles and installs code directly on the laptop's own CPUs & NVMe over LAN-only `ce-scale`
/// with zero WAN round-trips, granting Defab Org Owner full capabilities while confining strangers
/// to strict `bwrap+scope` isolation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BuildServerProfile {
    pub enabled: bool,
    pub lan_only_source_sync: bool,
    pub local_compile_install: bool,
    pub allow_wan_binary_push: bool,
    pub org_name: String,
    pub owner_root_pk_hex: String,
    pub stranger_isolation: String,
    pub workspace_root: String,
    pub cargo_target_dir: String,
    pub exposed_capabilities: Vec<String>,
    pub toolchain_packages: Vec<String>,
}

impl Default for BuildServerProfile {
    fn default() -> Self {
        build_server_profile("")
    }
}

/// [neon] Construct the canonical Local LAN Build-Server Mode profile for an onboarded laptop.
pub fn build_server_profile(owner_root_pk_hex: impl Into<String>) -> BuildServerProfile {
    BuildServerProfile {
        enabled: true,
        lan_only_source_sync: true,
        local_compile_install: true,
        allow_wan_binary_push: false,
        org_name: "defab".to_string(),
        owner_root_pk_hex: owner_root_pk_hex.into(),
        stranger_isolation: "bwrap+scope".to_string(),
        workspace_root: "/var/lib/ce-os/build-workspaces".to_string(),
        cargo_target_dir: "/var/cache/ce-os/cargo-target".to_string(),
        exposed_capabilities: owner_full_caps(),
        toolchain_packages: vec![
            "rustc".to_string(),
            "cargo".to_string(),
            "gcc".to_string(),
            "git".to_string(),
            "pkg-config".to_string(),
            "src-checkout".to_string(),
            "ce-mount".to_string(),
            "cell-build".to_string(),
            "ui.window.open".to_string(),
            "ai.llm.*".to_string(),
            "bwrap".to_string(),
        ],
    }
}

impl BuildServerProfile {
    /// Emit `/etc/ce-os/build-server.toml` configuring local LAN compilation & `cell.build` / `src.checkout`.
    pub fn render_build_server_toml(&self, node_id: &str, effective_owner_pk: &str) -> String {
        let caps_toml = self
            .exposed_capabilities
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let pkg_toml = self
            .toolchain_packages
            .iter()
            .map(|p| format!("\"{p}\""))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "# [neon] author: neon — ce-os Local LAN Build-Server Mode Configuration\n\
             # Compiles & installs locally on the laptop's own CPUs/NVMe — zero WAN build round-trips.\n\
             [build_server]\n\
             enabled = {}\n\
             node_id = \"{}\"\n\
             lan_only_source_sync = {}\n\
             local_compile_install = {}\n\
             allow_wan_binary_push = {}\n\
             source_sync_fabric = \"ce-scale-lan\"\n\
             workspace_root = \"{}\"\n\
             cargo_target_dir = \"{}\"\n\
             cargo_incremental = 0\n\
             \n\
             [toolchains]\n\
             bootstrap_on_boot = true\n\
             packages = [{}]\n\
             \n\
             [capabilities]\n\
             org = \"{}\"\n\
             owner_root_pk_hex = \"{}\"\n\
             owner_scopes = [{}]\n\
             stranger_isolation = \"{}\"\n",
            self.enabled,
            node_id,
            self.lan_only_source_sync,
            self.local_compile_install,
            self.allow_wan_binary_push,
            self.workspace_root,
            self.cargo_target_dir,
            pkg_toml,
            self.org_name,
            effective_owner_pk,
            caps_toml,
            self.stranger_isolation
        )
    }

    /// Emit `/etc/ce-os/owner-policy.toml` pinning the Defab Org Owner root key & `bwrap+scope` stranger boundary.
    pub fn render_owner_policy_toml(
        &self,
        node_id: &str,
        device_pk_hex: &str,
        effective_owner_pk: &str,
    ) -> String {
        let owner_caps = owner_full_caps()
            .into_iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let stranger_caps = stranger_bwrap_caps()
            .into_iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "# [neon] author: neon — Defab Org Owner Full Capability & Stranger Isolation Policy\n\
             [owner]\n\
             org = \"{}\"\n\
             node_id = \"{}\"\n\
             owner_root_pk_hex = \"{}\"\n\
             device_sovereign_pk_hex = \"{}\"\n\
             grants = [{}]\n\
             \n\
             [stranger_isolation]\n\
             mode = \"{}\"\n\
             bwrap_required = true\n\
             deny_owner_scopes = true\n\
             allowed_scopes = [{}]\n",
            self.org_name,
            node_id,
            effective_owner_pk,
            device_pk_hex,
            owner_caps,
            self.stranger_isolation,
            stranger_caps
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetworkAndBuilderPlan {
    pub mesh_name: String,
    pub mesh_domain: String,
    pub wifi: Option<WifiConfig>,
    pub ceilings: OwnerCeilings,
    pub builder_kit: BuilderKitConfig,
    #[serde(default)]
    pub build_server: BuildServerProfile,
}

pub fn sanitize_dns_label(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if (ch == '-' || ch == '_' || ch == ' ') && !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "sovereign-node".to_string()
    } else {
        out
    }
}

/// Deterministic RFC-4122-formatted UUID derived from SSID via SHA-256 (for idempotent `.nmconnection`).
pub fn deterministic_nm_uuid(ssid: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"ce-os-nm-wifi-v1:");
    h.update(ssid.as_bytes());
    let b = h.finalize();
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-5{:01x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3],
        b[4], b[5],
        b[6] & 0x0f, b[7],
        (b[8] & 0x3f) | 0x80, b[9],
        b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

impl WifiConfig {
    pub fn filename(&self) -> String {
        format!("{}.nmconnection", sanitize_dns_label(&self.ssid))
    }

    /// Render a valid NetworkManager keyfile (must be written with mode `0600`).
    pub fn render_nmconnection(&self) -> String {
        let uuid = deterministic_nm_uuid(&self.ssid);
        let metered_val = if self.metered { 1 } else { 2 };
        let security = if self.psk.is_empty() {
            String::new()
        } else {
            format!(
                "\n[wifi-security]\nauth-alg=open\nkey-mgmt=wpa-psk\npsk={}\n",
                self.psk
            )
        };
        format!(
            "# [neon] author: neon — Provisioned by ce-installer\n\
             [connection]\n\
             id={ssid}\n\
             uuid={uuid}\n\
             type=wifi\n\
             autoconnect=true\n\
             metered={metered_val}\n\
             \n\
             [wifi]\n\
             mode=infrastructure\n\
             ssid={ssid}\n\
             hidden={hidden}\n\
             {security}\n\
             [ipv4]\n\
             method=auto\n\
             \n\
             [ipv6]\n\
             method=auto\n",
            ssid = self.ssid,
            uuid = uuid,
            metered_val = metered_val,
            hidden = if self.hidden { "true" } else { "false" },
            security = security,
        )
    }
}

impl OwnerCeilings {
    pub fn render_toml(&self) -> String {
        format!(
            "# [neon] author: neon — ce-os Sovereign Owner Compute Ceilings\n\
             # Enforced locally by each device's sovereign controller (never overridden remotely).\n\
             [ceilings]\n\
             ac_power_only = {}\n\
             non_metered_wifi_only = {}\n\
             instant_pause_toggle = {}\n\
             pause_hotkey = \"Super+Shift+P\"\n\
             max_cpu_percent = {}\n\
             max_ram_percent = {}\n\
             max_temp_celsius = {}\n",
            self.ac_power_only,
            self.non_metered_wifi_only,
            self.instant_pause_toggle,
            self.max_cpu_percent.min(100),
            self.max_ram_percent.min(100),
            self.max_temp_celsius.clamp(50, 95),
        )
    }
}

impl BuilderKitConfig {
    pub fn render_toml(&self, node_id: &str) -> String {
        format!(
            "# [neon] author: neon — ce-os Preinstalled Builder Kit Manifest\n\
             [builder_kit]\n\
             enabled = {}\n\
             node_id = \"{}\"\n\
             vscodium = {}\n\
             ai_copilot = {}\n\
             terminal_swarms = {}\n\
             one_command_ce_publish = {}\n\
             default_publish_domain = \"{}\"\n\
             \n\
             [copilot]\n\
             mode = \"local-or-mesh\"\n\
             capability_scope = \"ce.builder.publish\"\n\
             local_endpoint = \"http://127.0.0.1:11434\"\n\
             mesh_fallback = \"ce-scale://inference\"\n",
            self.enabled,
            node_id,
            self.vscodium,
            self.ai_copilot,
            self.terminal_swarms,
            self.one_command_ce_publish,
            self.default_publish_domain
        )
    }

    /// Generate the 1-command `/usr/local/bin/ce-publish` helper wired to `*.ce-net.com`.
    pub fn render_ce_publish_script(&self) -> String {
        format!(
            "#!/usr/bin/env bash\n\
             # [neon] author: neon — 1-Command ce-publish (*.ce-net.com) Builder Kit CLI\n\
             set -euo pipefail\n\
             SRC_DIR=\"${{1:-.}}\"\n\
             DOMAIN=\"${{2:-{domain}}}\"\n\
             NODE_ID=\"$(cat /etc/ce-os/identity/node-id 2>/dev/null || echo unknown)\"\n\
             CAP_FILE=\"/etc/ce-os/identity/root-install.cap.json\"\n\
             if [ ! -f \"${{CAP_FILE}}\" ]; then\n\
                 echo \"[ce-publish] ERROR: missing Ed25519 capability at ${{CAP_FILE}}\" >&2\n\
                 exit 1\n\
             fi\n\
             echo \"[ce-publish] Packaging ${{SRC_DIR}} -> https://${{DOMAIN}} (node=${{NODE_ID}})\"\n\
             if command -v ce >/dev/null 2>&1; then\n\
                 exec ce scale publish \"${{SRC_DIR}}\" --domain \"${{DOMAIN}}\" --cap \"${{CAP_FILE}}\"\n\
             else\n\
                 echo \"[ce-publish] Staged bundle for https://${{DOMAIN}} (connect ce-scale daemon to announce live)\"\n\
             fi\n",
            domain = if self.default_publish_domain.is_empty() {
                "app.ce-net.com"
            } else {
                &self.default_publish_domain
            }
        )
    }
}

impl NetworkAndBuilderPlan {
    pub fn render_mesh_toml(&self, node_id: &str, public_key_hex: &str) -> String {
        format!(
            "# [neon] author: neon — ce-os Sovereign Device Identity & Mesh Enrollment Plan\n\
             [sovereign]\n\
             node_id = \"{}\"\n\
             public_key_hex = \"{}\"\n\
             key_path = \"/etc/ce-os/identity/sovereign.key\"\n\
             capability_path = \"/etc/ce-os/identity/root-install.cap.json\"\n\
             controller_mode = \"sovereign-local\"\n\
             \n\
             [mesh]\n\
             name = \"{}\"\n\
             domain = \"{}\"\n\
             join_fabric = \"ce-scale\"\n\
             auto_discover_lan = true\n",
            node_id, public_key_hex, self.mesh_name, self.mesh_domain
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_nmconnection_and_ceilings_and_builder_kit() {
        let wifi = WifiConfig {
            ssid: "NairobiShop5G".to_string(),
            psk: "super-secret-pass".to_string(),
            hidden: false,
            metered: false,
        };
        let nm = wifi.render_nmconnection();
        assert!(nm.contains("ssid=NairobiShop5G"));
        assert!(nm.contains("key-mgmt=wpa-psk"));
        assert!(nm.contains("metered=2"));
        assert_eq!(wifi.filename(), "nairobishop5g.nmconnection");

        let ceilings = OwnerCeilings::default();
        let parsed: toml::Value = toml::from_str(&ceilings.render_toml()).unwrap();
        assert_eq!(parsed["ceilings"]["ac_power_only"].as_bool(), Some(true));
        assert_eq!(
            parsed["ceilings"]["non_metered_wifi_only"].as_bool(),
            Some(true)
        );
        assert_eq!(
            parsed["ceilings"]["instant_pause_toggle"].as_bool(),
            Some(true)
        );

        let bk = BuilderKitConfig::enabled_for("Moms Shop 01");
        assert_eq!(bk.default_publish_domain, "moms-shop-01.ce-net.com");
        let parsed_bk: toml::Value = toml::from_str(&bk.render_toml("ce-node-abc123")).unwrap();
        assert_eq!(parsed_bk["builder_kit"]["vscodium"].as_bool(), Some(true));
        assert_eq!(parsed_bk["builder_kit"]["ai_copilot"].as_bool(), Some(true));
        assert_eq!(
            parsed_bk["builder_kit"]["terminal_swarms"].as_bool(),
            Some(true)
        );
        assert_eq!(
            parsed_bk["builder_kit"]["one_command_ce_publish"].as_bool(),
            Some(true)
        );
        let pub_script = bk.render_ce_publish_script();
        assert!(pub_script.contains("moms-shop-01.ce-net.com"));
        assert!(pub_script.contains("root-install.cap.json"));
    }
}
