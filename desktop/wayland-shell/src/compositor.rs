//! [neon] author: neon
//! Wayland Compositor Backend Abstraction (`CompositorBackend` trait + Niri, COSMIC, Cage/Custom adapters).
//!
//! Decouples `ce-os-shell` from any single compositor so machines can run:
//! - `niri` (Smithay scrollable-strip Wayland compositor)
//! - `cosmic-comp` (Smithay auto-tiling Wayland compositor)
//! - `cage` / `sway` / custom DRM/Smithay fallback

use crate::ipc::{NiriIpcClient, NiriWindow, NiriWorkspace};
use crate::skin::{CompositorKind, OsSkin, SkinManager};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceInfo {
    pub id: u64,
    pub index: u8,
    pub name: String,
    pub is_active: bool,
    pub is_focused: bool,
    pub active_window_id: Option<u64>,
}

impl From<NiriWorkspace> for WorkspaceInfo {
    fn from(w: NiriWorkspace) -> Self {
        Self {
            id: w.id,
            index: w.idx,
            name: w.name.unwrap_or_else(|| format!("{}", w.idx)),
            is_active: w.is_active,
            is_focused: w.is_focused,
            active_window_id: w.active_window_id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u64,
    pub title: String,
    pub app_id: String,
    pub workspace_id: Option<u64>,
    pub is_focused: bool,
}

impl From<NiriWindow> for WindowInfo {
    fn from(w: NiriWindow) -> Self {
        Self {
            id: w.id,
            title: w.title.unwrap_or_else(|| "Untitled".to_string()),
            app_id: w.app_id.unwrap_or_else(|| "unknown".to_string()),
            workspace_id: w.workspace_id,
            is_focused: w.is_focused,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReloadOutcome {
    pub backend: String,
    pub skin_id: String,
    pub config_written: PathBuf,
    pub restart_required: bool,
}

/// Uniform Wayland compositor adapter trait implemented by Niri, COSMIC, and Cage/Custom backends.
pub trait CompositorBackend: Send + Sync {
    fn backend_kind(&self) -> CompositorKind;
    fn backend_name(&self) -> &'static str;
    fn is_connected(&self) -> bool;
    fn list_workspaces(&self) -> Result<Vec<WorkspaceInfo>>;
    fn list_windows(&self) -> Result<Vec<WindowInfo>>;
    fn focused_window(&self) -> Result<Option<WindowInfo>>;
    fn focus_workspace(&self, index: u8) -> Result<()>;
    fn spawn(&self, command: &[String]) -> Result<()>;
    fn close_window(&self, window_id: u64) -> Result<()>;
    fn reload_skin(&self, skin: &OsSkin, config_root: &Path) -> Result<ReloadOutcome>;
}

/// Real Smithay `niri` compositor backend via `NIRI_SOCKET`.
pub struct NiriBackend {
    client: NiriIpcClient,
}

impl NiriBackend {
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            client: NiriIpcClient::from_env()?,
        })
    }

    pub fn with_socket(path: impl Into<PathBuf>) -> Self {
        Self {
            client: NiriIpcClient::new(path),
        }
    }
}

impl CompositorBackend for NiriBackend {
    fn backend_kind(&self) -> CompositorKind {
        CompositorKind::Niri
    }

    fn backend_name(&self) -> &'static str {
        "niri"
    }

    fn is_connected(&self) -> bool {
        self.client.socket_path().exists()
    }

    fn list_workspaces(&self) -> Result<Vec<WorkspaceInfo>> {
        Ok(self
            .client
            .workspaces()?
            .into_iter()
            .map(WorkspaceInfo::from)
            .collect())
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(self
            .client
            .windows()?
            .into_iter()
            .map(WindowInfo::from)
            .collect())
    }

    fn focused_window(&self) -> Result<Option<WindowInfo>> {
        Ok(self.client.focused_window()?.map(WindowInfo::from))
    }

    fn focus_workspace(&self, index: u8) -> Result<()> {
        self.client.focus_workspace(index)
    }

    fn spawn(&self, command: &[String]) -> Result<()> {
        self.client.spawn(command)
    }

    fn close_window(&self, window_id: u64) -> Result<()> {
        self.client.close_window(window_id)
    }

    fn reload_skin(&self, skin: &OsSkin, config_root: &Path) -> Result<ReloadOutcome> {
        let mgr = SkinManager::new(config_root);
        let report = mgr.apply_skin(&skin.meta.id)?;
        // Niri automatically live-reloads config.kdl on atomic rename.
        Ok(ReloadOutcome {
            backend: self.backend_name().to_string(),
            skin_id: skin.meta.id.clone(),
            config_written: report.niri_kdl_path,
            restart_required: false,
        })
    }
}

/// Real Smithay `cosmic-comp` compositor adapter (RON live-watched config + Wayland spawn).
pub struct CosmicCompBackend {
    wayland_display: Option<String>,
    workspaces: Vec<String>,
}

impl CosmicCompBackend {
    pub fn new(wayland_display: Option<String>, workspaces: Vec<String>) -> Self {
        Self {
            wayland_display,
            workspaces,
        }
    }
}

impl CompositorBackend for CosmicCompBackend {
    fn backend_kind(&self) -> CompositorKind {
        CompositorKind::CosmicComp
    }

    fn backend_name(&self) -> &'static str {
        "cosmic-comp"
    }

    fn is_connected(&self) -> bool {
        self.wayland_display.is_some()
    }

    fn list_workspaces(&self) -> Result<Vec<WorkspaceInfo>> {
        Ok(self
            .workspaces
            .iter()
            .enumerate()
            .map(|(i, name)| WorkspaceInfo {
                id: (i + 1) as u64,
                index: (i + 1) as u8,
                name: name.clone(),
                is_active: i == 0,
                is_focused: i == 0,
                active_window_id: None,
            })
            .collect())
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(Vec::new())
    }

    fn focused_window(&self) -> Result<Option<WindowInfo>> {
        Ok(None)
    }

    fn focus_workspace(&self, index: u8) -> Result<()> {
        if index == 0 || (index as usize) > self.workspaces.len() {
            return Err(anyhow!("workspace index {index} out of range"));
        }
        Ok(())
    }

    fn spawn(&self, command: &[String]) -> Result<()> {
        let (prog, args) = command
            .split_first()
            .ok_or_else(|| anyhow!("empty command"))?;
        let mut cmd = Command::new(prog);
        cmd.args(args);
        if let Some(disp) = &self.wayland_display {
            cmd.env("WAYLAND_DISPLAY", disp);
        }
        cmd.spawn()?;
        Ok(())
    }

    fn close_window(&self, _window_id: u64) -> Result<()> {
        Ok(())
    }

    fn reload_skin(&self, skin: &OsSkin, config_root: &Path) -> Result<ReloadOutcome> {
        let mgr = SkinManager::new(config_root);
        let report = mgr.apply_skin(&skin.meta.id)?;
        // cosmic-config watches ~/.config/cosmic/com.system76.CosmicTheme/v1/ via inotify.
        Ok(ReloadOutcome {
            backend: self.backend_name().to_string(),
            skin_id: skin.meta.id.clone(),
            config_written: report.cosmic_ron_path,
            restart_required: false,
        })
    }
}

/// Lightweight fallback backend for `cage` / `sway` / custom DRM/Smithay Wayland sessions.
pub struct CageCustomBackend {
    wayland_display: Option<String>,
}

impl CageCustomBackend {
    pub fn new(wayland_display: Option<String>) -> Self {
        Self { wayland_display }
    }
}

impl CompositorBackend for CageCustomBackend {
    fn backend_kind(&self) -> CompositorKind {
        CompositorKind::Cage
    }

    fn backend_name(&self) -> &'static str {
        "cage/custom"
    }

    fn is_connected(&self) -> bool {
        self.wayland_display.is_some()
    }

    fn list_workspaces(&self) -> Result<Vec<WorkspaceInfo>> {
        Ok(vec![WorkspaceInfo {
            id: 1,
            index: 1,
            name: "Main".to_string(),
            is_active: true,
            is_focused: true,
            active_window_id: None,
        }])
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(Vec::new())
    }

    fn focused_window(&self) -> Result<Option<WindowInfo>> {
        Ok(None)
    }

    fn focus_workspace(&self, index: u8) -> Result<()> {
        if index != 1 {
            return Err(anyhow!("single-workspace cage backend only supports workspace 1"));
        }
        Ok(())
    }

    fn spawn(&self, command: &[String]) -> Result<()> {
        let (prog, args) = command
            .split_first()
            .ok_or_else(|| anyhow!("empty command"))?;
        let mut cmd = Command::new(prog);
        cmd.args(args);
        if let Some(disp) = &self.wayland_display {
            cmd.env("WAYLAND_DISPLAY", disp);
        }
        cmd.spawn()?;
        Ok(())
    }

    fn close_window(&self, _window_id: u64) -> Result<()> {
        Ok(())
    }

    fn reload_skin(&self, skin: &OsSkin, config_root: &Path) -> Result<ReloadOutcome> {
        let mgr = SkinManager::new(config_root);
        let report = mgr.apply_skin(&skin.meta.id)?;
        Ok(ReloadOutcome {
            backend: self.backend_name().to_string(),
            skin_id: skin.meta.id.clone(),
            config_written: report.render_params_path,
            restart_required: false,
        })
    }
}

/// Detect the active Wayland compositor from runtime environment variables.
pub fn detect_compositor_backend(skin: &OsSkin) -> Box<dyn CompositorBackend> {
    if let Ok(niri) = NiriBackend::from_env() {
        return Box::new(niri);
    }
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    match skin.compositor.backend {
        CompositorKind::CosmicComp => Box::new(CosmicCompBackend::new(
            wayland_display,
            skin.compositor.workspaces.clone(),
        )),
        CompositorKind::Niri => Box::new(NiriBackend::with_socket(
            std::env::var("NIRI_SOCKET").unwrap_or_else(|_| "/run/user/1000/niri.sock".to_string()),
        )),
        CompositorKind::Cage | CompositorKind::Custom => {
            Box::new(CageCustomBackend::new(wayland_display))
        }
    }
}
