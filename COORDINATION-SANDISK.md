# SanDisk (`/dev/disk4`) & `ce-os-linux` Collision-Prevention Lock Map

**Updated:** 2026-12-16 09:33 EAT (`[neon]`)

## Strict Non-Overlapping Ownership
1. **`macbook:codex-raw` (`GPT-6.3-Astra` High):**
   - Owns `desktop/defab/*`, base Defab worker builds (`zzzzzz-compute.squashfs` — 6 z's), and `CEPAYLOAD/Defab/`.
2. **Custom `ce-os` Layer (`boot-custom/`, `desktop/wayland-shell/`, `kernel/ce-gpu-fabric/`, `foreman-ops-1:ce-os-unified-style-neon`):**
   - Owns ONLY `boot-custom/`, `desktop/wayland-shell/`, `kernel/ce-gpu-fabric/`, and the **top overlay SquashFS layer `zzzzzzz-ce-os-custom.squashfs` (7 z's)** + `/boot/grub/themes/ce-os/`.
   - **ZERO edits** to `desktop/defab/*`, `filesystem.squashfs..zzzzzz-compute.squashfs`, or `CEPAYLOAD/Defab/`.

## Current State of SanDisk (`/dev/disk4`) — Safely Ejected
- Base Defab layers (`filesystem.squashfs` .. `zzzzzz-compute.squashfs`) and `CEPAYLOAD/Defab/` are **100% untouched**.
- Stacked cleanly on top: `/Volumes/CEBOOT/live/zzzzzzz-ce-os-custom.squashfs` (`3.8 MiB`, SHA-256 `acdaeac7fc9bb34a6321a64b0b49dd11e62830d2dbb283a517c32e926b276af6`) + `/Volumes/CEBOOT/boot/grub/themes/ce-os/` + themed `grub.cfg` (`set default="0"`, Entry #0 = `CE OS — Install on this laptop` `ceinstall=1`).
- **Rule for future flashes:** If `codex-raw` updates `zzzzzz-compute.squashfs`, keep `zzzzzzz-ce-os-custom.squashfs` + `/boot/grub/themes/ce-os/` intact (or re-run `boot-custom/apply-custom-os-to-stick.sh` right after) so neither lane ever overwrites the other!
