//! `ce-os-windows` — Native Windows 10/11 ce-os desktop app & 1-click mesh joiner.

pub mod ai_router;
pub mod app_store;
pub mod comms;
pub mod devices;
pub mod identity;
pub mod mpesa;
pub mod qr;
pub mod sandbox;
pub mod setup;
pub mod telemetry;
pub mod theme;
pub mod win32_tray;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
