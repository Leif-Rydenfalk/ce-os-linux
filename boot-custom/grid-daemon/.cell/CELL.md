# `ce-grid-daemon` (`ce://wm/grid`) — Native Rust X11 Tiling / Grid Manager

Event-driven native Rust X11 window tiling & grid manager for `ce-os` (XFCE / Xorg):
- Subscribes directly to X11 Root `SubstructureNotifyMask | PropertyChangeMask` (`MapNotify`, `UnmapNotify`, `DestroyNotify`, `_NET_CLIENT_LIST`, `_NET_CURRENT_DESKTOP`, `_NET_WORKAREA`) for instant auto-arrangement when windows open, close, or change workspace.
- Adaptive layouts (`auto`, `grid`, `master-stack`, `columns`, `rows`, `float`) with configurable gaps, `_NET_WORKAREA` panel awareness, `_NET_FRAME_EXTENTS` border subtraction, and smooth cubic ease-out geometry animation.
- Skips fullscreen windows, dialogs, docks, desktop surfaces, menus, splash screens, and hidden windows cleanly.
- Controlled live via `~/.config/ce-os/grid.json` or `ce-grid-daemon layout <mode> | toggle | arrange-once | status`.
