// [neon] ce-gpu-fabric — ce-os Kernel GPU Driver Abstraction & One-Device Work Dispatcher
// author: neon
//
// Sovereign per-node GPU fabric uniting NVIDIA (nvdriver/nvidia_rs.ko + open/proprietary),
// AMD (amdgpu/amdkfd/ROCm/RADV), Apple Silicon (Metal), and CPU nodes into a single
// capability-gated Single-System-Image (SSI) virtual device pool over ce-net / ce-scale.

pub mod cap;
pub mod cell_bridge;
pub mod dispatch;
pub mod driver;
pub mod isolation;
pub mod protocol;
pub mod thermal_gate;

pub const AUTHOR: &str = "neon";
pub const PROTOCOL_VERSION: &str = "ce-vgpu-v1";
pub const DEFAULT_PORT: u16 = 7840;
