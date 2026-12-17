# `browser.rust-fast` (`ce://browser/rust`) — Fast Rust Browser Cell (Verso / Servo / Blitz)

Instant-launch Rust browser capability wired directly to `net.uri.resolve`:
- Engine priority: `verso` (Verso browser on Servo) -> `servo` -> `blitz` / `blitz-shell` -> lightweight native fallback (`chromium --app` / `ce-net-browser`).
- Always resolves `ce://` URIs cleanly through `net.uri.resolve` (`ce-resolve` / `ce-net-browser --resolve-only`) and **refuses broken raw-IP `ce://web/<ip>:<port>/` links**.
- Supports `run --resolve-only <uri>`, `run <ce://uri>`, `status`, and `install` (installs/builds open-source Verso/Servo/Blitz).
