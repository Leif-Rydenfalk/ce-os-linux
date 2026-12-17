# `build.rust-farm` (`ce://build/rust-farm`) — Local Rust Build Farm Cell

Pools Rust compiler cores & `sccache` across your 2 `ce-os` laptops:
- Binds ephemeral port `:0` and announces `build.rust-farm.cell.json` (`ce://build/rust-farm`).
- Auto-discovers sibling laptop build-farm peers from `/run/ce-os/cluster-peers.json`.
- Starts local `sccache` server if installed, enforces safe `CARGO_BUILD_JOBS` + `CARGO_INCREMENTAL=0`, and exposes `/health`, `/v1/status`, `/v1/peers`, and `/v1/build` (accepting `{manifest_path, profile, action}` jailed to `~/dev` / `~/ce-os` / `/tmp`).
