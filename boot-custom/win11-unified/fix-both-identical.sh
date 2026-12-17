#!/bin/bash
set -e
DEFAB_PID=$(pgrep -u defab -f xfce4-session | head -n 1)
DBUS=$(tr '\0' '\n' < /proc/$DEFAB_PID/environ | grep '^DBUS_SESSION_BUS_ADDRESS=' | head -n 1)

# Update ce-hidpi-converge with calibrated i9 (4K) == i7 (1080p) EXACT physical match!
cat > /usr/local/bin/ce-hidpi-converge <<'HIDPI'
#!/bin/bash
export DISPLAY=${DISPLAY:-:0}
OUT=$(xrandr --current 2>/dev/null | awk '/ connected/{print $1; exit}')
if [ -n "$OUT" ] && xrandr --current 2>/dev/null | grep -q " 1920x1080 "; then
  xrandr --output "$OUT" --mode 1920x1080 --rate 60 >/dev/null 2>&1 || true
fi
W=$(xrandr --current 2>/dev/null | awk '/current /{print $8; exit}' | tr -d ',')
if [ "${W:-1920}" -ge 3000 ]; then
  # 4K fbdev (i9): calibrated Xft.dpi=132 + panel 42px => EXACT visual match to 1080p i7!
  DPI=132
  PANEL_SZ=42
  ICON_SZ=24
  CUR_SZ=36
else
  # 1080p DRM (i7): crisp Xft.dpi=104 + panel 34px
  DPI=104
  PANEL_SZ=34
  ICON_SZ=20
  CUR_SZ=24
fi
cat > /home/defab/.Xresources <<XR
Xft.dpi: $DPI
Xft.antialias: 1
Xft.hinting: 1
Xft.hintstyle: hintslight
Xft.rgba: rgb
Xcursor.size: $CUR_SZ
XR
xrdb -merge /home/defab/.Xresources 2>/dev/null || true
xfconf-query -c xsettings -p /Gdk/WindowScalingFactor -n -t int -s 1 2>/dev/null || true
xfconf-query -c xsettings -p /Xft/DPI -n -t int -s "$DPI" 2>/dev/null || true
xfconf-query -c xsettings -p /Gtk/FontName -n -t string -s "Noto Sans 10" 2>/dev/null || true
xfconf-query -c xsettings -p /Net/ThemeName -n -t string -s "Adwaita" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /panels/dark-mode -n -t bool -s false 2>/dev/null || true
xfconf-query -c xfce4-panel -p /panels/panel-1/size -n -t int -s "$PANEL_SZ" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /panels/panel-1/icon-size -n -t int -s "$ICON_SZ" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /panels/panel-2/size -n -t int -s "$PANEL_SZ" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /panels/panel-2/icon-size -n -t int -s "$((ICON_SZ + 8))" 2>/dev/null || true
xfconf-query -c xfce4-panel -p /plugins/plugin-1/button-icon -n -t string -s "/usr/share/pixmaps/ce-net-logo.svg" 2>/dev/null || true
xfconf-query -c xfce4-desktop -p /desktop-icons/style -n -t int -s 0 2>/dev/null || true
xfconf-query -c xfwm4 -p /general/workspace_count -n -t int -s 5 2>/dev/null || true
xfconf-query -c xfwm4 -p /general/workspace_names -n -t string -s "Ops" -t string -s "Dev" -t string -s "Comms" -t string -s "Mesh" -t string -s "AI" 2>/dev/null || true
HIDPI
chmod +x /usr/local/bin/ce-hidpi-converge

# Ensure ce-ai-openclaw & ce-launchpad-store use our clean zero-chrome app window!
cat > /usr/local/bin/ce-ai-openclaw <<'A'
#!/bin/bash
exec /usr/local/bin/ce-app-window ce-win-ai "AI · OpenClaw" "http://127.0.0.1:19690/ai"
A
cat > /usr/local/bin/ce-launchpad-store <<'S'
#!/bin/bash
exec /usr/local/bin/ce-app-window ce-win-store "Launchpad & App Store" "http://127.0.0.1:19690/store"
S
chmod +x /usr/local/bin/ce-ai-openclaw /usr/local/bin/ce-launchpad-store

# Disable CSS zoom hack when chrome already applies --force-device-scale-factor=2 on 4K!
sed -i 's/body.hidpi-4k { zoom: 1.85; }/body.hidpi-4k { zoom: 1.0; }/' /usr/local/bin/ce-ops-dashboard
systemctl restart ce-ops-dashboard.service 2>/dev/null || (pkill -f ce-ops-dashboard 2>/dev/null || true; nohup python3 /usr/local/bin/ce-ops-dashboard >/var/log/ce-ops-dashboard.log 2>&1 &)

su - defab -c "
  export DISPLAY=:0 $DBUS GDK_SCALE=1 GDK_DPI_SCALE=1 QT_SCALE_FACTOR=1 GTK_THEME=Adwaita:light
  /usr/local/bin/ce-hidpi-converge
  xfce4-panel -r >/dev/null 2>&1 &
  # Close old dark ce-ops and ce-browser chrome windows
  pkill -u defab -x ce-ops 2>/dev/null || true
  pkill -u defab -x ce-browser 2>/dev/null || true
  pkill -u defab -f '[c]e-app-ce-win-' 2>/dev/null || true
  sleep 1.2
  # Launch IDENTICAL zero-chrome Windows-11 Light-Theme native windows across workspaces:
  # 0=Ops, 3=Mesh/AppStore, 4=AI OpenClaw
  nohup /usr/local/bin/ce-app-window ce-win-ops 'ce-os Ops & Earnings' 'http://127.0.0.1:19690/' >/dev/null 2>&1 &
  nohup /usr/local/bin/ce-app-window ce-win-store 'Launchpad & App Store' 'http://127.0.0.1:19690/store' >/dev/null 2>&1 &
  nohup /usr/local/bin/ce-app-window ce-win-ai 'AI · OpenClaw' 'http://127.0.0.1:19690/ai' >/dev/null 2>&1 &
  sleep 4.5
  for wid in \$(wmctrl -lx | awk '/Ops & Earnings/{print \$1}'); do wmctrl -i -r \"\$wid\" -t 0; wmctrl -i -r \"\$wid\" -b add,maximized_vert,maximized_horz; done
  for wid in \$(wmctrl -lx | awk '/Launchpad & App Store/{print \$1}'); do wmctrl -i -r \"\$wid\" -t 3; wmctrl -i -r \"\$wid\" -b add,maximized_vert,maximized_horz; done
  for wid in \$(wmctrl -lx | awk '/AI · OpenClaw|OpenClaw/{print \$1}'); do wmctrl -i -r \"\$wid\" -t 4; wmctrl -i -r \"\$wid\" -b add,maximized_vert,maximized_horz; done
  for wid in \$(wmctrl -lx | awk '/VSCode|vscode|code\.Code|xfce4-terminal/{print \$1}'); do wmctrl -i -r \"\$wid\" -t 1; done
  for wid in \$(wmctrl -lx | awk '/ce-chat/{print \$1}'); do wmctrl -i -r \"\$wid\" -t 2; done
  # Capture Workspace 0 (Ops) AND Workspace 4 (AI OpenClaw)
  wmctrl -s 0; sleep 1.0
  xfce4-screenshooter -f -s /tmp/final-ops.png 2>/dev/null || scrot -o /tmp/final-ops.png 2>/dev/null || true
  wmctrl -s 4; sleep 1.0
  xfce4-screenshooter -f -s /tmp/final-ai.png 2>/dev/null || scrot -o /tmp/final-ai.png 2>/dev/null || true
  wmctrl -s 0
  wmctrl -lx
" 2>&1 || true
