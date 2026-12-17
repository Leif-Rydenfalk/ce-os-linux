# `android.waydroid` (`ce://android/waydroid`) — Waydroid Android Phone Emulator Cell

Instant-launch container-based Android phone right on your `ce-os` X11/XFCE or Wayland desktop:
- Verifies Linux `binder` kernel support and `waydroid` installation.
- On X11/XFCE sessions, automatically opens a phone-proportioned nested Wayland window (`weston --width=430 --height=860` or `cage`) so Waydroid runs smoothly alongside your tiled desktop windows!
- Supports `run` (launch Android UI), `run install-apk <path.apk>`, `run launch-app <pkg>`, `status`, and `stop`.
