#!/usr/bin/env bash
# [neon] author: neon — greetd Launcher Wrapper
# Prefers upstream /usr/sbin/greetd with /etc/greetd/config.toml; if booting atop a minimal
# base squashfs where /usr/sbin/greetd is not yet unpacked, launches ce-os-boot-dispatch directly.
set -euo pipefail

if [ -x /usr/sbin/greetd ]; then
  exec /usr/sbin/greetd --config /etc/greetd/config.toml
elif [ -x /usr/bin/greetd ]; then
  exec /usr/bin/greetd --config /etc/greetd/config.toml
else
  exec /usr/local/bin/ce-os-boot-dispatch
fi
