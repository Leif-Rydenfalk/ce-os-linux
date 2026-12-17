# [neon] author: neon — Auto-load 4K HiDPI environment (GDK_SCALE, QT_SCALE_FACTOR, XCURSOR_SIZE)
if [ -r "${HOME:-/root}/.config/ce-os/hidpi-scale.env" ]; then
  . "${HOME:-/root}/.config/ce-os/hidpi-scale.env"
elif [ -r /run/ce-os/hidpi-scale.env ]; then
  . /run/ce-os/hidpi-scale.env
fi
