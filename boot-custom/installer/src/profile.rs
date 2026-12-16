//! [neon] author: neon
//! Step 2 — Community OS Skin & Device Role Picker (`src/profile.rs`).
//!
//! Aligns 1:1 with `desktop/wayland-shell/skins/*.toml` (`shop-host`, `school-studio`,
//! `nairobi-solar`, `obsidian-glass`, `nordic-mono`, `defab-tactical`) and generates
//! ready-to-boot `/etc/ce-os/skin.toml`, `/etc/ce-os/profile.toml`, and `/etc/greetd/config.toml`.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceRole {
    FullDesktop,
    ShopSchoolCluster,
    HeadlessComputeWorker,
}

impl DeviceRole {
    pub const ALL: [Self; 3] = [
        Self::FullDesktop,
        Self::ShopSchoolCluster,
        Self::HeadlessComputeWorker,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::FullDesktop => "full-desktop",
            Self::ShopSchoolCluster => "shop-school-cluster",
            Self::HeadlessComputeWorker => "headless-compute-worker",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::FullDesktop => "Full Desktop",
            Self::ShopSchoolCluster => "Shop/School Hosting Cluster",
            Self::HeadlessComputeWorker => "Headless Compute Worker",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::FullDesktop => {
                "Spatial Wayland desktop + chosen OS skin + greetd + optional Builder Kit"
            }
            Self::ShopSchoolCluster => {
                "Desktop skin + ce-scale multi-laptop hosting fabric + 1-click customer/student handoff"
            }
            Self::HeadlessComputeWorker => {
                "Zero GUI overhead — sovereign controller + ce-scale compute worker + owner ceiling guard"
            }
        }
    }

    pub fn enables_wayland_desktop(self) -> bool {
        !matches!(self, Self::HeadlessComputeWorker)
    }

    pub fn parse(s: &str) -> Result<Self, ProfileError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "full-desktop" | "desktop" => Ok(Self::FullDesktop),
            "shop-school-cluster" | "cluster" | "shop-cluster" | "school-cluster" => {
                Ok(Self::ShopSchoolCluster)
            }
            "headless-compute-worker" | "headless" | "worker" => Ok(Self::HeadlessComputeWorker),
            other => Err(ProfileError::UnknownRole(other.to_string())),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkinSpec {
    pub id: String,
    pub name: String,
    pub edition: String,
    pub tagline: String,
    pub compositor: String,
    pub chrome_style: String,
    pub bg_top: String,
    pub bg_bottom: String,
    pub surface: String,
    pub text_primary: String,
    pub accent_primary: String,
    pub accent_secondary: String,
    pub light_theme: bool,
    pub default_role: DeviceRole,
}

#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("unknown community OS skin '{0}' (valid: foreman-observatory, shop-host, school-studio, nairobi-solar, obsidian-glass, nordic-mono, defab-tactical)")]
    UnknownSkin(String),
    #[error("unknown device role '{0}' (valid: full-desktop, shop-school-cluster, headless-compute-worker)")]
    UnknownRole(String),
}

/// Canonical catalog of all 7 community OS skins matching `desktop/wayland-shell/skins/*.toml`.
pub fn all_skins() -> Vec<SkinSpec> {
    vec![
        SkinSpec {
            id: "foreman-observatory".to_string(),
            name: "Dark Observatory".to_string(),
            edition: "Canonical ce-net Default".to_string(),
            tagline: "Obsidian #070807 ground, Twinton Amber #f5a524 chrome & planetary horizon".to_string(),
            compositor: "xfwm4".to_string(),
            chrome_style: "top-bar-dock".to_string(),
            bg_top: "#070807".to_string(),
            bg_bottom: "#0D0F0D".to_string(),
            surface: "#141614".to_string(),
            text_primary: "#F2F3EF".to_string(),
            accent_primary: "#F5A524".to_string(),
            accent_secondary: "#9BD16B".to_string(),
            light_theme: false,
            default_role: DeviceRole::FullDesktop,
        },
        SkinSpec {
            id: "shop-host".to_string(),
            name: "Shop Host".to_string(),
            edition: "Electronics Shop 50-Laptop Edition".to_string(),
            tagline: "Live ce://tech-shop host, shelf cluster & 1-click customer handoff".to_string(),
            compositor: "cosmic-comp".to_string(),
            chrome_style: "bottom-dock".to_string(),
            bg_top: "#0F1B24".to_string(),
            bg_bottom: "#162A36".to_string(),
            surface: "#13232E".to_string(),
            text_primary: "#F3FAF7".to_string(),
            accent_primary: "#10B981".to_string(),
            accent_secondary: "#F59E0B".to_string(),
            light_theme: false,
            default_role: DeviceRole::ShopSchoolCluster,
        },
        SkinSpec {
            id: "school-studio".to_string(),
            name: "School Studio".to_string(),
            edition: "School / Student Builder Edition".to_string(),
            tagline: "ce://school web host, offline/mesh AI STEM tutor & ce-scale publish".to_string(),
            compositor: "niri".to_string(),
            chrome_style: "top-island".to_string(),
            bg_top: "#EEF4FF".to_string(),
            bg_bottom: "#E2ECFF".to_string(),
            surface: "#FFFFFF".to_string(),
            text_primary: "#131A2C".to_string(),
            accent_primary: "#4F46E5".to_string(),
            accent_secondary: "#0EA5E9".to_string(),
            light_theme: true,
            default_role: DeviceRole::ShopSchoolCluster,
        },
        SkinSpec {
            id: "nairobi-solar".to_string(),
            name: "Nairobi Solar".to_string(),
            edition: "Sunlight-Readable Kenya Field Edition".to_string(),
            tagline: "High-contrast daylight OS with M-Pesa compute yield & touch launcher".to_string(),
            compositor: "cosmic-comp".to_string(),
            chrome_style: "bottom-dock".to_string(),
            bg_top: "#FBF5E9".to_string(),
            bg_bottom: "#F3E5CE".to_string(),
            surface: "#FFFDF9".to_string(),
            text_primary: "#1C140E".to_string(),
            accent_primary: "#D95D24".to_string(),
            accent_secondary: "#0E7C52".to_string(),
            light_theme: true,
            default_role: DeviceRole::FullDesktop,
        },
        SkinSpec {
            id: "obsidian-glass".to_string(),
            name: "Obsidian Glass".to_string(),
            edition: "Flagship Spatial Dark OS".to_string(),
            tagline: "Dynamic Island, frosted glass dock & Niri scrollable workspaces".to_string(),
            compositor: "niri".to_string(),
            chrome_style: "top-island".to_string(),
            bg_top: "#070913".to_string(),
            bg_bottom: "#10172A".to_string(),
            surface: "#111827".to_string(),
            text_primary: "#F8FAFC".to_string(),
            accent_primary: "#38BDF8".to_string(),
            accent_secondary: "#A78BFA".to_string(),
            light_theme: false,
            default_role: DeviceRole::FullDesktop,
        },
        SkinSpec {
            id: "nordic-mono".to_string(),
            name: "Nordic Mono".to_string(),
            edition: "Scandinavian Engineering Workstation".to_string(),
            tagline: "Crisp architectural monochrome with left vertical rail & zero noise".to_string(),
            compositor: "niri".to_string(),
            chrome_style: "left-rail".to_string(),
            bg_top: "#ECECE8".to_string(),
            bg_bottom: "#E4E4DF".to_string(),
            surface: "#F7F7F5".to_string(),
            text_primary: "#111214".to_string(),
            accent_primary: "#1D4ED8".to_string(),
            accent_secondary: "#111214".to_string(),
            light_theme: true,
            default_role: DeviceRole::FullDesktop,
        },
        SkinSpec {
            id: "defab-tactical".to_string(),
            name: "DeFab Tactical".to_string(),
            edition: "Factory & Field Diagnostics HUD".to_string(),
            tagline: "Live telemetry HUD, thermal ceilings & hardware probe bar".to_string(),
            compositor: "niri".to_string(),
            chrome_style: "minimal-hud".to_string(),
            bg_top: "#080D0A".to_string(),
            bg_bottom: "#0E1611".to_string(),
            surface: "#101914".to_string(),
            text_primary: "#E6F4EA".to_string(),
            accent_primary: "#22C55E".to_string(),
            accent_secondary: "#F59E0B".to_string(),
            light_theme: false,
            default_role: DeviceRole::FullDesktop,
        },
    ]
}

pub fn find_skin(id: &str) -> Result<SkinSpec, ProfileError> {
    let needle = id.trim().to_ascii_lowercase();
    all_skins()
        .into_iter()
        .find(|s| s.id == needle)
        .ok_or_else(|| ProfileError::UnknownSkin(id.to_string()))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstallProfile {
    pub skin_id: String,
    pub role: DeviceRole,
    pub username: String,
}

impl InstallProfile {
    pub fn skin(&self) -> Result<SkinSpec, ProfileError> {
        find_skin(&self.skin_id)
    }

    /// Generate `/etc/ce-os/skin.toml` consumed at boot by `ce-os-shell`.
    pub fn render_skin_selection_toml(&self) -> Result<String, ProfileError> {
        let skin = self.skin()?;
        Ok(format!(
            "# [neon] author: neon — Provisioned by ce-installer\n\
             [active_skin]\n\
             id = \"{}\"\n\
             name = \"{}\"\n\
             edition = \"{}\"\n\
             compositor = \"{}\"\n\
             chrome_style = \"{}\"\n\
             skin_file = \"/usr/share/ce-os/skins/{}.toml\"\n\
             \n\
             [palette]\n\
             bg_top = \"{}\"\n\
             bg_bottom = \"{}\"\n\
             surface = \"{}\"\n\
             text_primary = \"{}\"\n\
             accent_primary = \"{}\"\n\
             accent_secondary = \"{}\"\n",
            skin.id,
            skin.name,
            skin.edition,
            skin.compositor,
            skin.chrome_style,
            skin.id,
            skin.bg_top,
            skin.bg_bottom,
            skin.surface,
            skin.text_primary,
            skin.accent_primary,
            skin.accent_secondary
        ))
    }

    /// Generate `/etc/ce-os/profile.toml` binding role, skin, and boot mode.
    pub fn render_profile_toml(&self, node_id: &str, mesh_name: &str) -> Result<String, ProfileError> {
        let skin = self.skin()?;
        Ok(format!(
            "# [neon] author: neon — ce-os Sovereign Device Profile\n\
             [device]\n\
             node_id = \"{}\"\n\
             mesh_name = \"{}\"\n\
             username = \"{}\"\n\
             role = \"{}\"\n\
             role_label = \"{}\"\n\
             wayland_desktop = {}\n\
             \n\
             [shell]\n\
             skin_id = \"{}\"\n\
             compositor = \"{}\"\n\
             greeter = \"ce-os-shell greeter\"\n",
            node_id,
            mesh_name,
            self.username,
            self.role.id(),
            self.role.label(),
            self.role.enables_wayland_desktop(),
            skin.id,
            skin.compositor
        ))
    }

    /// Generate `/etc/greetd/config.toml` wired directly into `ce-os-shell` (zero GDM/LightDM bloat!).
    pub fn render_greetd_config(&self) -> Result<String, ProfileError> {
        let skin = self.skin()?;
        let command = if self.role.enables_wayland_desktop() {
            format!(
                "/usr/local/bin/ce-os-shell greeter --skin {} --compositor {} --role {}",
                skin.id,
                skin.compositor,
                self.role.id()
            )
        } else {
            "/usr/local/bin/ce-os-shell greeter --mode headless-worker".to_string()
        };

        Ok(format!(
            "# [neon] author: neon — ce-os greetd configuration (zero GDM/LightDM/XFCE bloat)\n\
             [terminal]\n\
             vt = 1\n\
             \n\
             [default_session]\n\
             command = \"{}\"\n\
             user = \"{}\"\n",
            command, self.username
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_six_community_skins_render_valid_toml_and_greetd() {
        let skins = all_skins();
        assert_eq!(skins.len(), 7);
        for skin in skins {
            let profile = InstallProfile {
                skin_id: skin.id.clone(),
                role: skin.default_role,
                username: "ce-os".to_string(),
            };
            let skin_toml = profile.render_skin_selection_toml().unwrap();
            let parsed: toml::Value = toml::from_str(&skin_toml).unwrap();
            assert_eq!(
                parsed["active_skin"]["id"].as_str(),
                Some(skin.id.as_str())
            );

            let prof_toml = profile
                .render_profile_toml("ce-node-deadbeefcafe", "shop-rack-01")
                .unwrap();
            let parsed_prof: toml::Value = toml::from_str(&prof_toml).unwrap();
            assert_eq!(
                parsed_prof["shell"]["skin_id"].as_str(),
                Some(skin.id.as_str())
            );

            let greetd = profile.render_greetd_config().unwrap();
            let parsed_greetd: toml::Value = toml::from_str(&greetd).unwrap();
            assert!(parsed_greetd["default_session"]["command"]
                .as_str()
                .unwrap()
                .contains(&skin.id));
        }
    }

    #[test]
    fn headless_worker_configures_headless_greetd_session() {
        let profile = InstallProfile {
            skin_id: "obsidian-glass".to_string(),
            role: DeviceRole::HeadlessComputeWorker,
            username: "ce-os".to_string(),
        };
        let greetd = profile.render_greetd_config().unwrap();
        assert!(greetd.contains("--mode headless-worker"));
    }
}
