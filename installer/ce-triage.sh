#!/bin/sh
# ce-triage.sh — 3-second automated hardware bench triage for Nairobi micro-factory
set -eu
CPU_MODEL=$(grep -m1 "model name" /proc/cpuinfo 2>/dev/null | cut -d: -f2 | sed 's/^ *//' || uname -m)
CORES=$(nproc 2>/dev/null || echo 1)
RAM_MB=$(awk '/MemTotal:/ {printf "%d", $2/1024}' /proc/meminfo 2>/dev/null || echo 0)
DISK_DEV=$(lsblk -dn -o NAME,TYPE 2>/dev/null | awk '$2=="disk"{print "/dev/"$1; exit}' || echo "/dev/sda")
DISK_SIZE=$(lsblk -dn -o SIZE "$DISK_DEV" 2>/dev/null | tr -d ' ' || echo "unknown")
HOST=$(hostname 2>/dev/null || echo "ce-os-node")
GRADE="A"
[ "$RAM_MB" -lt 3500 ] && GRADE="B"
HASH=$(printf "%s|%s|%s|%s|%s" "$HOST" "$CPU_MODEL" "$CORES" "$RAM_MB" "$DISK_SIZE" | sha256sum | awk '{print $1}')
PASSPORT="CE-$(echo "$HASH" | cut -c1-12 | tr 'a-f' 'A-F')"
printf '{"ok":true,"passport":"%s","grade":"%s","cpu":"%s","cores":%s,"ram_mb":%s,"disk":"%s","disk_size":"%s","sha256":"%s"}\n' \
  "$PASSPORT" "$GRADE" "$CPU_MODEL" "$CORES" "$RAM_MB" "$DISK_DEV" "$DISK_SIZE" "$HASH"
