# [neon] author: neon — Permanent 2x HiDPI Scaling (GDK_SCALE=2, QT_SCALE_FACTOR=2, Xft.dpi=192 on 4K)
if [ -r "${HOME:-/root}/.config/ce-os/hidpi-scale.env" ]; then
  . "${HOME:-/root}/.config/ce-os/hidpi-scale.env"
elif [ -r /run/ce-os/hidpi-scale.env ]; then
  . /run/ce-os/hidpi-scale.env
fi

# Auto-detect 4K / HiDPI display (>= 3000px wide) permanently when not explicitly overridden
if [ -z "${GDK_SCALE:-}" ] && [ -n "${DISPLAY:-}" ] && command -v xrandr >/dev/null 2>&1; then
  _ce_max_w="$(xrandr --current 2>/dev/null | awk '/\*/{split($1,a,"x"); if (a[1]+0 > m) m = a[1]+0} END{print m+0}')"
  if [ "${_ce_max_w:-0}" -ge 3000 ]; then
    export GDK_SCALE=2
    export GDK_DPI_SCALE=0.5
    export QT_SCALE_FACTOR=2
    export QT_AUTO_SCREEN_SCALE_FACTOR=0
    export XCURSOR_SIZE=40
    if command -v xrdb >/dev/null 2>&1; then
      printf 'Xft.dpi: 192\nXcursor.size: 40\n' | xrdb -merge >/dev/null 2>&1 || true
    fi
    mkdir -p "${HOME:-/root}/.config/ce-os" 2>/dev/null || true
    cat > "${HOME:-/root}/.config/ce-os/hidpi-scale.env" 2>/dev/null <<'HIDPI_EOF' || true
export GDK_SCALE=2
export GDK_DPI_SCALE=0.5
export QT_SCALE_FACTOR=2
export QT_AUTO_SCREEN_SCALE_FACTOR=0
export XCURSOR_SIZE=40
export CE_XFT_DPI=192
HIDPI_EOF
  fi
fi
