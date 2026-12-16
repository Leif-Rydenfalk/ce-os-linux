# ce.gpu-fabric (`[neon]`)

- **author:** neon
- **id:** `cell:ce.gpu-fabric@0.1.0`
- **protocol:** `ce-vgpu-v1` (framed TCP / `ce-scale` overlay)
- **compatibility:** `.cell/dna.json` (`ce-dot/dna@1`) + `cell.toml` (`ce-wire` / `ce-door`) + `ce-mount` JSON export

Sovereign kernel-level GPU driver abstraction (`nvdriver` clean-room Rust `nvidia_rs.ko`, NVIDIA open/proprietary `nvidia.ko`, AMD `amdgpu`/`amdkfd`/ROCm/RADV, Apple Silicon Metal, CPU fallback) and One-Device Single-System-Image (SSI) work dispatcher for `ce-os` over `ce-net`.

Every lease and kernel dispatch requires a valid Ed25519 `ce-cap` token (zero ambient trust) and enforces local host owner ceilings (battery/AC-only guard, thermal limit, VRAM reservation ceiling, TTL auto-expiry, and Linux `cgroups v2` + eBPF steering isolation).
