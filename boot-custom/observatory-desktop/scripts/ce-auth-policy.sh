#!/usr/bin/env bash
# [neon] author: neon — ce-os Auth Policy Controller (/etc/ce-os/auth-policy.json)
# Default policy: mode="approval_button", password_required=false, autologin=true, lock_screen_password=false.
# Password authentication is strictly OPTIONAL and configurable later in Settings / Ops Dashboard.
set -euo pipefail

POLICY_FILE="${CE_AUTH_POLICY_FILE:-/etc/ce-os/auth-policy.json}"
SUDOERS_FILE="${CE_AUTH_SUDOERS_FILE:-/etc/sudoers.d/90-ce-os-approval}"
LIGHTDM_CONF="${CE_AUTH_LIGHTDM_CONF:-/etc/lightdm/lightdm.conf.d/99-ce-os-observatory.conf}"

ensure_default_policy() {
  if [ ! -f "$POLICY_FILE" ]; then
    mkdir -p "$(dirname "$POLICY_FILE")"
    cat > "$POLICY_FILE" <<'EOF'
{
  "mode": "approval_button",
  "password_required": false,
  "password_configurable": true,
  "autologin": true
}
EOF
    chmod 0644 "$POLICY_FILE" 2>/dev/null || true
  fi
}

write_policy() {
  local mode="$1"
  local pw_req="$2"
  local autologin="$3"
  mkdir -p "$(dirname "$POLICY_FILE")"
  cat > "$POLICY_FILE" <<EOF
{
  "mode": "${mode}",
  "password_required": ${pw_req},
  "password_configurable": true,
  "autologin": ${autologin}
}
EOF
  chmod 0644 "$POLICY_FILE" 2>/dev/null || true
}

cmd="${1:-status}"
shift || true

case "$cmd" in
  status)
    ensure_default_policy
    cat "$POLICY_FILE"
    ;;
  set-approval-button)
    write_policy "approval_button" "false" "true"
    if [ "$(id -u)" -eq 0 ] || [ -w "$(dirname "$SUDOERS_FILE")" ]; then
      mkdir -p "$(dirname "$SUDOERS_FILE")"
      cat > "$SUDOERS_FILE" <<'EOF'
# [neon] author: neon — ce-os Passwordless Approval Button sudoers rule
%sudo ALL=(ALL:ALL) NOPASSWD: ALL
user ALL=(ALL:ALL) NOPASSWD: ALL
defab ALL=(ALL:ALL) NOPASSWD: ALL
EOF
      chmod 0440 "$SUDOERS_FILE" 2>/dev/null || true
    fi
    if [ "$POLICY_FILE" = "/etc/ce-os/auth-policy.json" ] && [ -x /usr/local/bin/ce-desktop-always ]; then
      /usr/local/bin/ce-desktop-always --quiet 2>/dev/null || true
    elif [ -w "$LIGHTDM_CONF" ] 2>/dev/null; then
      sed -i 's/^#autologin-user=/autologin-user=/' "$LIGHTDM_CONF" 2>/dev/null || true
    fi
    echo "[ce-auth-policy | neon] Active policy: approval_button (password_required=false, password_configurable=true, autologin=true)"
    ;;
  set-password)
    TARGET_USER="${1:-${SUDO_USER:-${USER:-user}}}"
    AUTOLOGIN="false"
    if [ "${2:-}" = "--keep-autologin" ]; then
      AUTOLOGIN="true"
    fi
    if [ ! -t 0 ]; then
      # Read optional new password from stdin when invoked by Settings UI
      NEW_PASS="$(cat || true)"
      if [ -n "$NEW_PASS" ] && [ "$(id -u)" -eq 0 ] && command -v chpasswd >/dev/null 2>&1; then
        printf '%s:%s\n' "$TARGET_USER" "$NEW_PASS" | chpasswd
      fi
    fi
    write_policy "optional_password" "true" "$AUTOLOGIN"
    if [ -f "$SUDOERS_FILE" ] && { [ "$(id -u)" -eq 0 ] || [ -w "$(dirname "$SUDOERS_FILE")" ]; }; then
      rm -f "$SUDOERS_FILE"
    fi
    if [ "$POLICY_FILE" = "/etc/ce-os/auth-policy.json" ] && [ -x /usr/local/bin/ce-desktop-always ]; then
      /usr/local/bin/ce-desktop-always --quiet 2>/dev/null || true
    elif [ -w "$LIGHTDM_CONF" ] 2>/dev/null && [ "$AUTOLOGIN" = "false" ]; then
      sed -i 's/^autologin-user=/#autologin-user=/' "$LIGHTDM_CONF" 2>/dev/null || true
    fi
    echo "[ce-auth-policy | neon] Active policy: optional_password (password_required=true, autologin=${AUTOLOGIN})"
    ;;
  -h|--help)
    echo "Usage: ce-auth-policy [status | set-approval-button | set-password [user] [--keep-autologin]]"
    ;;
  *)
    echo "[ce-auth-policy | neon] unknown command: $cmd" >&2
    exit 1
    ;;
esac
