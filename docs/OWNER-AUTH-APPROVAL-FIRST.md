# ce-os Owner Authentication Policy — 1-Click Approval Button First, Optional Configurable Password

**Leif Directive (2026-12-16 17:06 EAT):**
> *"I dont want to ahve to choose a password. as a laptop owner i want it to be optional and just approve with a aprpoval button prompt at first and password is configurable"*

## Standard Policy (`/etc/ce-os/auth-policy.json`)
```json
{
  "mode": "approval_button",
  "password_required": false,
  "password_configurable": true,
  "autologin": true
}
```

## Rules for All `ce-os` Agents (Installer, Calamares, Desktop, IAM, Scrutiny)
1. **Installer / First Boot:** Never force the laptop owner to create or type a password. Default to passwordless auto-login (`defab`) + 1-click **Approve / Deny** button prompts (`/usr/local/bin/ce-approve`) backed by `/etc/sudoers.d/90-ce-owner-approval` and `/etc/polkit-1/rules.d/49-ce-owner-approval.rules`.
2. **Optional Configurable Password:** Owners can optionally set, change, or disable a password anytime via **Ops Dashboard → Owner Auth & Approval** (`POST /api/auth-policy`) or Settings.
3. **Network / Mesh Security Remains Cryptographic:** Remote access (`ce-cap-exec`, `ce-cluster`, `ce-deploy`, `ce-reverse-tunnel`) NEVER uses passwords — it remains strictly fail-closed Ed25519 capability tokens (`cecap1.`) verified against `/etc/ce-os/identity/owner-root.pub`.
