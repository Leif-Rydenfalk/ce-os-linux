//! [neon] author: neon
//! `ce-installer` — Native pure-Rust 4-step OS installer, sovereign Ed25519
//! capability engine, GRUB/Plymouth theme asset synthesizer, and pixel-accurate
//! 1280x720 preview renderer for `ce-os`.

pub mod cap;
pub mod disk;
pub mod install;
pub mod network;
pub mod ota;
pub mod preview;
pub mod profile;
pub mod tui;
