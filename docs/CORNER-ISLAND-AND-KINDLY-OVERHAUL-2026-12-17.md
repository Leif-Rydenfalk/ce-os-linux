# Always-On Bottom-Right Corner Island (`ce-corner-island`) & Complete Kindly (`ce-chat`) Overhaul

**Date:** 2026-12-17  
**Design Standard:** Pure Rust (`iced` / `wgpu`), Light Theme default + OS Light/Dark toggle, macOS/Palantir Digital-Twin polish, smooth micro-animations, zero WebKitGTK/HTML lag, 100% self-reproducing via `bake-custom-os-layer.sh` + `device.self-reproduce@1`.

---

## 1. Always-On Bottom-Right Corner Island (`ui.corner.island@1` — `ce-corner-island`)
Modeled after the MacBook CE-Net / Foreman Island, anchored cleanly in the **bottom-right corner** on every `ce-os` laptop (always on top, compact pill when idle, smoothly expands on hover/click or when heavy compute starts):

1. **Live Heavy-Compute Alert:** Automatically pulses with a clean non-intrusive badge when a remote compute buyer or local AI agent uses >50% CPU or >40% RAM (showing who/what job is running, CPU%, RAM MB, temp °C, fan RPM).
2. **Real-Time Value & Earnings Display:** Shows live earnings generated right now (`KES/hr` & `USD/hr`), today's total, and monthly projected payout directly inside the pill so the laptop owner sees *why* their laptop is working and how much money it is making them.
3. **Smooth Live Throttle Slider (NOT Just Kill!) + 1-Click Stop:**
   - Live capacity slider / presets: **`100% Max Earn` → `75%` → `50% Balanced` → `25% Quiet Work` → `Pause`**.
   - Immediately updates real systemd cgroups v2 limits on `ce-ai.slice` and `ce-untrusted.slice` (`systemctl set-property ce-ai.slice CPUQuota=<pct>% MemoryHigh=<mb>M`), giving the user instant butter-smooth headroom to browse/work/play **while still earning money at reduced capacity!**
   - Dedicated **Stop Heavy Task** button for immediate instant halt if needed.
4. **Built-In Quick Global Search (`ce-find` + Launchpad + Ask Kindly):**
   - Search bar / icon directly inside the Corner Island (also triggered by `Super+Space`): instant fuzzy search across installed native apps, `.cell/` capabilities, open-source Marketplace repos, local files, AND 1-click **"Ask Kindly"** handoff!

---

## 2. Complete Kindly App Overhaul (`ce-chat` → Pure-Rust `iced` Flagship Messaging & AI Hub)
- **Clear Identity:** **Kindly** = the CE-Net AI + Foreman assistant & communications platform helping users build anything they want, discover open-source apps/builders, and invoke real capabilities; **Leif / owner** = the human user.
- **Zero Token Prompts:** 100% automatic device Ed25519 identity authentication — never asks for an API key or IRC code.
- **Complete Visual & Architectural Upgrade (GPT-6.3-Astra Design):**
  - Pure-Rust GPU-accelerated **`iced`** UI (60–120 FPS, Light Theme default + instant Light/Dark toggle, cohesive typography & smooth animations).
  - Unified channels: **Direct AI (`Kindly` powered by local `Qwen4-35B` / `opencode` / `ai.agents` / `tmux`)**, **Mesh People & Builders**, **Real-World Capability Dispatch Cards** (click to launch apps, deploy `ce://site/*`, track physical jobs/orders/emails, inspect live code diffs).
  - Seamless bridge to the live `opencode` + local `Qwen4` + `tmux` autonomy sessions!
