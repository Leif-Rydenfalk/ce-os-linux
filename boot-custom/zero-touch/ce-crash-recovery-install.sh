#!/usr/bin/env bash
# Writes into an image root (or / on a running machine) what keeps the logs of a crash and restarts after one.
# Takes effect at the next boot. Restarts nothing.
# Not covered: a laptop that lost power or shut itself off (battery, thermal trip) stays off.
set -euo pipefail
ROOT="${1:?usage: ce-crash-recovery-install.sh <image-root>}"
ROOT="${ROOT%/}"

mkdir -p "$ROOT/etc/systemd/journald.conf.d" "$ROOT/etc/systemd/system.conf.d" "$ROOT/etc/sysctl.d" \
  "$ROOT/etc/systemd/system/sysinit.target.wants" "$ROOT/var/log/journal"

cat > "$ROOT/etc/systemd/journald.conf.d/10-ce-persistent.conf" <<'CONF'
[Journal]
Storage=persistent
SystemMaxUse=512M
SyncIntervalSec=5s
CONF

# Panics and lockups reboot after 10 s. A plain oops is left running: most are one dead driver thread.
cat > "$ROOT/etc/sysctl.d/90-ce-crash-reboot.conf" <<'CONF'
kernel.panic = 10
kernel.softlockup_panic = 1
kernel.hardlockup_panic = 1
kernel.nmi_watchdog = 1
CONF

# A frozen machine stops petting the watchdog and the hardware resets it.
cat > "$ROOT/etc/systemd/system.conf.d/10-ce-watchdog.conf" <<'CONF'
[Manager]
RuntimeWatchdogSec=60s
RebootWatchdogSec=10min
CONF

# Distros blacklist the watchdog drivers from auto-loading; modprobe by name still loads them.
# softdog is the last resort: it cannot reset a hard-hung kernel.
cat > "$ROOT/etc/systemd/system/ce-watchdog-driver.service" <<'CONF'
[Unit]
Description=Load a watchdog driver
DefaultDependencies=no
Before=sysinit.target

[Service]
Type=oneshot
ExecStart=/bin/sh -c '[ -e /dev/watchdog0 ] || modprobe iTCO_wdt; [ -e /dev/watchdog0 ] || modprobe sp5100_tco; [ -e /dev/watchdog0 ] || modprobe softdog'

[Install]
WantedBy=sysinit.target
CONF
ln -sfn /etc/systemd/system/ce-watchdog-driver.service "$ROOT/etc/systemd/system/sysinit.target.wants/ce-watchdog-driver.service"
