#!/usr/bin/env bash
# [neon] author: neon — ce-os 1-Click Dark Observatory Approval Button Prompt
# Reads /etc/ce-os/auth-policy.json (default: mode="approval_button", password_required=false).
#   - In default approval_button mode: displays a 1-click Dark Observatory [ APPROVE ] / [ DENY ]
#     confirmation button (ZERO password prompt!) and executes the approved action.
#   - If the owner explicitly enabled optional password mode in Settings / Ops Dashboard:
#     delegates to pkexec / sudo password verification cleanly.
#
# Usage:
#   ce-approve [--root] [--title "Action"] [--detail "Description"] [-- <command> [args...]]
#   ce-approve --test
set -uo pipefail

POLICY_FILE="${CE_AUTH_POLICY_FILE:-/etc/ce-os/auth-policy.json}"
RUN_AS_ROOT=0
TITLE="Approve System Action"
DETAIL="ce-os is asking your permission to run this action."
TEST_ONLY=0

while [ $# -gt 0 ]; do
  case "$1" in
    --root) RUN_AS_ROOT=1; shift ;;
    --title) TITLE="${2:-$TITLE}"; shift 2 ;;
    --detail) DETAIL="${2:-$DETAIL}"; shift 2 ;;
    --test) TEST_ONLY=1; TITLE="Test 1-Click Approval"; DETAIL="Default ce-os auth is passwordless auto-login + 1-click approval button."; shift ;;
    --) shift; break ;;
    -h|--help)
      echo "Usage: ce-approve [--root] [--title <title>] [--detail <text>] [-- <command> [args...]]"
      exit 0
      ;;
    *) break ;;
  esac
done

read_policy_mode() {
  if [ -r "$POLICY_FILE" ] && command -v python3 >/dev/null 2>&1; then
    python3 - "$POLICY_FILE" <<'PY' 2>/dev/null || echo "approval_button"
import json, sys
try:
    d = json.load(open(sys.argv[1]))
    if d.get("password_required") is True or d.get("mode") in ("optional_password", "password"):
        print("optional_password")
    else:
        print("approval_button")
except Exception:
    print("approval_button")
PY
  else
    echo "approval_button"
  fi
}

MODE="$(read_policy_mode)"

if [ "$MODE" = "optional_password" ] && [ "$TEST_ONLY" -eq 0 ]; then
  if [ "$RUN_AS_ROOT" -eq 1 ] && [ $# -gt 0 ]; then
    if [ -n "${DISPLAY:-}" ] && command -v pkexec >/dev/null 2>&1; then
      exec pkexec "$@"
    fi
    exec sudo "$@"
  fi
fi

# Show 1-click Dark Observatory Approval Button dialog (GTK3 if DISPLAY, else zenity / terminal)
APPROVED=0
if [ -n "${DISPLAY:-}" ] && command -v python3 >/dev/null 2>&1; then
  CMD_PREVIEW="$*"
  python3 - "$TITLE" "$DETAIL" "$CMD_PREVIEW" "$MODE" <<'PY' && APPROVED=1 || APPROVED=0
import sys
try:
    import gi
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk, Gdk
except Exception:
    sys.exit(2)

title, detail, cmd, mode = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
css = b"""
window { background-color: #070807; color: #f2f3ef; }
.card { background-color: #0d0f0d; border: 1px solid rgba(245,165,36,0.55); border-radius: 3px; padding: 18px; }
.kicker { color: #9bd16b; font-family: monospace; font-size: 11px; font-weight: bold; }
.title { color: #f2f3ef; font-size: 16px; font-weight: bold; }
.detail { color: #c4c7c0; font-size: 12px; }
.cmd { background-color: #141614; color: #f5a524; font-family: monospace; font-size: 11px; padding: 8px; border-radius: 2px; }
button.approve { background-color: #f5a524; color: #070807; border: 1px solid #f5a524; border-radius: 2px; font-weight: bold; padding: 10px 18px; }
button.approve:hover { background-color: #ffc35a; }
button.deny { background-color: #141614; color: #f2f3ef; border: 1px solid rgba(255,255,255,0.16); border-radius: 2px; padding: 10px 16px; }
"""
prov = Gtk.CssProvider()
prov.load_from_data(css)
Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), prov, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)

result = {"ok": False}
win = Gtk.Window(title=f"ce-os // {title}")
win.set_default_size(460, 210)
win.set_position(Gtk.WindowPosition.CENTER)
win.set_keep_above(True)
win.set_resizable(False)

card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
card.get_style_context().add_class("card")
card.set_margin_top(14); card.set_margin_bottom(14); card.set_margin_start(14); card.set_margin_end(14)

k = Gtk.Label(label=f"CE-OS // 1-CLICK APPROVAL ({mode.upper()} · NO PASSWORD REQUIRED)")
k.get_style_context().add_class("kicker"); k.set_xalign(0)
t = Gtk.Label(label=title)
t.get_style_context().add_class("title"); t.set_xalign(0)
d = Gtk.Label(label=detail)
d.get_style_context().add_class("detail"); d.set_xalign(0); d.set_line_wrap(True)
card.pack_start(k, False, False, 0)
card.pack_start(t, False, False, 0)
card.pack_start(d, False, False, 0)

if cmd:
    c = Gtk.Label(label=cmd)
    c.get_style_context().add_class("cmd"); c.set_xalign(0); c.set_line_wrap(True)
    card.pack_start(c, False, False, 2)

row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10)
row.set_halign(Gtk.Align.END)
b_deny = Gtk.Button(label="DENY")
b_deny.get_style_context().add_class("deny")
b_ok = Gtk.Button(label="APPROVE")
b_ok.get_style_context().add_class("approve")

def on_ok(*_):
    result["ok"] = True
    Gtk.main_quit()

def on_deny(*_):
    result["ok"] = False
    Gtk.main_quit()

b_ok.connect("clicked", on_ok)
b_deny.connect("clicked", on_deny)
win.connect("destroy", Gtk.main_quit)
row.pack_start(b_deny, False, False, 0)
row.pack_start(b_ok, False, False, 0)
card.pack_end(row, False, False, 4)

win.add(card)
win.show_all()
b_ok.grab_focus()
Gtk.main()
sys.exit(0 if result["ok"] else 1)
PY
elif [ -t 0 ]; then
  printf '[ce-os Approval] %s\n  %s\nApprove? [Y/n]: ' "$TITLE" "$DETAIL" >&2
  read -r ans || ans="n"
  case "${ans:-Y}" in
    y|Y|yes|YES|"") APPROVED=1 ;;
    *) APPROVED=0 ;;
  esac
else
  # Non-interactive headless invocation in approval_button mode
  APPROVED=1
fi

if [ "$APPROVED" -ne 1 ]; then
  echo "[ce-approve | neon] Action denied by laptop owner." >&2
  exit 126
fi

if [ "$TEST_ONLY" -eq 1 ] || [ $# -eq 0 ]; then
  echo "[ce-approve | neon] Approved (mode=${MODE}, password_required=false)."
  exit 0
fi

if [ "$RUN_AS_ROOT" -eq 1 ] && [ "$(id -u)" -ne 0 ]; then
  exec sudo -n "$@"
fi
exec "$@"
