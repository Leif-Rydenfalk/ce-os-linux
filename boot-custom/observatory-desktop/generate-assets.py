#!/usr/bin/env python3
"""[neon] author: neon — Deterministic Dark Observatory Xfwm4 XPM + Icon Theme Generator.

Generates:
  - theme/xfwm4/*.xpm        (flat #0d0f0d/#070807 window chrome, 1px #f5a524 active frame, corner ticks, crisp controls)
  - icons/ce-obs-*.svg       (9 high-contrast Dark Observatory 64x64 app SVG icons)
  - icon-theme/CE-Observatory/ (full Dark Observatory icon theme inheriting Adwaita, replacing stock blue folders/devices)
"""
from pathlib import Path

BASE = Path(__file__).resolve().parent
XFWM = BASE / "theme" / "xfwm4"
ICONS = BASE / "icons"
ICON_THEME = BASE / "icon-theme" / "CE-Observatory"
XFWM.mkdir(parents=True, exist_ok=True)
ICONS.mkdir(parents=True, exist_ok=True)


def write_xpm(name: str, grid: list[str], palette: dict[str, str]) -> None:
    h = len(grid)
    w = len(grid[0])
    lines = [
        "/* XPM */",
        f'static char * {name.replace("-", "_")}[] = {{',
        f'"{w} {h} {len(palette)} 1",',
    ]
    for ch, col in palette.items():
        lines.append(f'"{ch}\tc {col}",')
    for idx, row in enumerate(grid):
        suffix = "," if idx < h - 1 else "};"
        lines.append(f'"{row}"{suffix}')
    (XFWM / f"{name}.xpm").write_text("\n".join(lines) + "\n", encoding="utf-8")


def gen_xfwm4() -> None:
    # Titlebar height = 30px; top 1px hairline in amber (active) or dark hairline (inactive)
    # Bottom 1px subtle separator, crisp 3px side/bottom resize edges (1px outer accent + 2px dark body)
    for state, bg, top_c, sep_c, corner_c in [
        ("active", "#0d0f0d", "#f5a524", "#1f231f", "#ffc35a"),
        ("inactive", "#070807", "#1e221e", "#141614", "#2a2f2a"),
    ]:
        # Title segments 1..5 (4x30)
        title_grid = ["T" * 4] + ["B" * 4] * 28 + ["S" * 4]
        pal = {"T": top_c, "B": bg, "S": sep_c, "C": corner_c}
        for i in range(1, 6):
            write_xpm(f"title-{i}-{state}", title_grid, pal)

        # Top-left & top-right corners (8x30) with signature Observatory corner tick
        tl_grid = (
            ["C" * 8]
            + ["CT" + "B" * 6] * 5
            + ["T" + "B" * 7] * 23
            + ["T" + "S" * 7]
        )
        tr_grid = (
            ["C" * 8]
            + ["B" * 6 + "TC"] * 5
            + ["B" * 7 + "T"] * 23
            + ["S" * 7 + "T"]
        )
        write_xpm(f"top-left-{state}", tl_grid, pal)
        write_xpm(f"top-right-{state}", tr_grid, pal)

        # Side & bottom 3px borders (1px crisp outer hairline + 2px dark grab zone)
        write_xpm(f"left-{state}", ["TBB"] * 8, {"T": top_c, "B": bg})
        write_xpm(f"right-{state}", ["BBT"] * 8, {"T": top_c, "B": bg})
        write_xpm(f"bottom-{state}", ["B" * 8, "B" * 8, "T" * 8], {"T": top_c, "B": bg})
        write_xpm(f"bottom-left-{state}", ["TBB", "TBB", "TTT"], {"T": top_c, "B": bg})
        write_xpm(f"bottom-right-{state}", ["BBT", "BBT", "TTT"], {"T": top_c, "B": bg})

    # Window buttons (26x30) — crisp flat geometric glyphs
    def make_button(kind: str, state: str, bg: str, top_c: str, fg: str, pill: str | None = None) -> None:
        w, h = 26, 30
        rows = [list("B" * w) for _ in range(h)]
        rows[0] = list("T" * w)
        rows[h - 1] = list("S" * w)
        if pill:
            for y in range(5, 25):
                for x in range(2, 24):
                    rows[y][x] = "P"
        cx, cy = 13, 15
        if kind == "close":
            for d in range(-4, 5):
                rows[cy + d][cx + d] = "F"
                rows[cy + d][cx - d] = "F"
                if abs(d) < 4:
                    rows[cy + d][cx + d + 1] = "F"
                    rows[cy + d][cx - d - 1] = "F"
        elif kind == "maximize":
            for x in range(9, 18):
                rows[11][x] = "F"
                rows[12][x] = "F"
                rows[19][x] = "F"
            for y in range(11, 20):
                rows[y][9] = "F"
                rows[y][17] = "F"
        elif kind == "maximize-toggled":
            for x in range(11, 18):
                rows[10][x] = "F"
            for y in range(10, 17):
                rows[y][17] = "F"
            for x in range(9, 16):
                rows[13][x] = "F"
                rows[19][x] = "F"
            for y in range(13, 20):
                rows[y][9] = "F"
                rows[y][15] = "F"
        elif kind == "hide":
            for x in range(9, 18):
                rows[17][x] = "F"
                rows[18][x] = "F"
        elif kind == "menu":
            # Crisp Observatory square bracket beacon (8x8 hollow square with center live dot)
            for x in range(9, 17):
                rows[11][x] = "F"
                rows[18][x] = "F"
            for y in range(11, 19):
                rows[y][9] = "F"
                rows[y][16] = "F"
            for y in range(14, 16):
                for x in range(12, 14):
                    rows[y][x] = "F"
        elif kind in ("shade", "shade-toggled", "stick", "stick-toggled"):
            for x in range(10, 17):
                rows[15][x] = "F"

        pal = {"T": top_c, "B": bg, "S": "#1f231f", "F": fg}
        if pill:
            pal["P"] = pill
        write_xpm(f"{kind}-{state}", ["".join(r) for r in rows], pal)

    button_kinds = [
        "close", "maximize", "maximize-toggled", "hide", "menu",
        "shade", "shade-toggled", "stick", "stick-toggled",
    ]
    for k in button_kinds:
        close_hover = "#ef4444" if k == "close" else "#1c1f1c"
        hover_fg = "#070807" if k == "close" else "#f5a524"
        act_fg = "#f5a524" if k == "menu" else "#c4c7c0"
        make_button(k, "active", "#0d0f0d", "#f5a524", act_fg)
        make_button(k, "inactive", "#070807", "#1e221e", "#5d625b")
        make_button(k, "prelight", "#0d0f0d", "#f5a524", hover_fg, pill=close_hover)
        make_button(k, "pressed", "#0d0f0d", "#f5a524", "#070807", pill="#f5a524" if k != "close" else "#dc2626")


def svg_wrap(body: str, accent: str = "#f5a524", tick: bool = True) -> str:
    ticks = ""
    if tick:
        ticks = (
            f'<path d="M5 13 V5 H13" fill="none" stroke="{accent}" stroke-width="1.8" stroke-linecap="square"/>'
            f'<path d="M59 51 V59 H51" fill="none" stroke="{accent}" stroke-width="1.8" stroke-linecap="square"/>'
        )
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">
  <rect x="2" y="2" width="60" height="60" rx="5" fill="#0d0f0d" stroke="#2c312c" stroke-width="1.5"/>
  <rect x="4" y="4" width="56" height="56" rx="3" fill="#070807" stroke="rgba(255,255,255,0.06)" stroke-width="1"/>
  {ticks}
  {body}
</svg>
'''


def folder_svg(glyph: str = "", accent: str = "#f5a524") -> str:
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">
  <path d="M6 15 H24 L29 21 H58 V51 H6 Z" fill="#141614" stroke="#2e332e" stroke-width="1.8" stroke-linejoin="miter"/>
  <path d="M6 21 H58 V51 H6 Z" fill="#0d0f0d" stroke="{accent}" stroke-width="1.6" stroke-linejoin="miter"/>
  <rect x="10" y="17.5" width="12" height="2" fill="{accent}"/>
  <path d="M9 28 V24 H13" fill="none" stroke="{accent}" stroke-width="1.5"/>
  <path d="M55 44 V48 H51" fill="none" stroke="{accent}" stroke-width="1.5"/>
  {glyph}
</svg>
'''


def gen_icons() -> None:
    app_icons = {
        # 1. Browser (ce-net Orbital Browser)
        "ce-obs-browser": svg_wrap('''
  <circle cx="32" cy="32" r="17" fill="none" stroke="#f2f3ef" stroke-width="2.2"/>
  <ellipse cx="32" cy="32" rx="9" ry="17" fill="none" stroke="#f5a524" stroke-width="1.8"/>
  <line x1="15" y1="32" x2="49" y2="32" stroke="#8a8f87" stroke-width="1.5"/>
  <path d="M18 24 Q32 28 46 24" fill="none" stroke="#8a8f87" stroke-width="1.3"/>
  <path d="M18 40 Q32 36 46 40" fill="none" stroke="#8a8f87" stroke-width="1.3"/>
  <circle cx="44" cy="20" r="3.5" fill="#9bd16b" stroke="#070807" stroke-width="1.5"/>
'''),
        # 2. Google Chrome (Dark Observatory technical chrome aperture)
        "ce-obs-chrome": svg_wrap('''
  <circle cx="32" cy="32" r="18" fill="none" stroke="#f5a524" stroke-width="3.2"/>
  <path d="M32 14 A18 18 0 0 1 48 41" fill="none" stroke="#9bd16b" stroke-width="3.2"/>
  <path d="M48 41 A18 18 0 0 1 16 41" fill="none" stroke="#f2f3ef" stroke-width="3.2"/>
  <line x1="32" y1="24" x2="48" y2="24" stroke="#f5a524" stroke-width="2.2"/>
  <line x1="25" y1="36" x2="17" y2="22" stroke="#f2f3ef" stroke-width="2.2"/>
  <line x1="39" y1="36" x2="31" y2="50" stroke="#9bd16b" stroke-width="2.2"/>
  <circle cx="32" cy="32" r="7.5" fill="#0d0f0d" stroke="#f5a524" stroke-width="2.4"/>
  <circle cx="32" cy="32" r="3.2" fill="#f5a524"/>
'''),
        # 3. Terminal
        "ce-obs-terminal": svg_wrap('''
  <rect x="12" y="15" width="40" height="34" rx="2" fill="#0d0f0d" stroke="#2c312c" stroke-width="1.5"/>
  <rect x="12" y="15" width="40" height="6" fill="#141614"/>
  <circle cx="16" cy="18" r="1.4" fill="#ef4444"/>
  <circle cx="20.5" cy="18" r="1.4" fill="#f5a524"/>
  <circle cx="25" cy="18" r="1.4" fill="#9bd16b"/>
  <polyline points="18,28 26,34 18,40" fill="none" stroke="#f5a524" stroke-width="3" stroke-linecap="square" stroke-linejoin="miter"/>
  <rect x="30" y="37" width="14" height="3.2" fill="#9bd16b"/>
'''),
        # 4. VS Code
        "ce-obs-vscode": svg_wrap('''
  <polygon points="44,14 50,17 50,47 44,50 44,14" fill="#f5a524"/>
  <polyline points="16,24 44,45" fill="none" stroke="#f2f3ef" stroke-width="3.8" stroke-linecap="square"/>
  <polyline points="16,40 44,19" fill="none" stroke="#f5a524" stroke-width="3.8" stroke-linecap="square"/>
  <line x1="16" y1="24" x2="16" y2="40" stroke="#9bd16b" stroke-width="3" stroke-linecap="square"/>
'''),
        # 5. ce.comms
        "ce-obs-comms": svg_wrap('''
  <rect x="13" y="16" width="38" height="26" rx="3" fill="#141614" stroke="#f5a524" stroke-width="2.2"/>
  <polygon points="22,42 22,50 32,42" fill="#141614" stroke="#f5a524" stroke-width="2.2" stroke-linejoin="miter"/>
  <line x1="20" y1="25" x2="44" y2="25" stroke="#f2f3ef" stroke-width="2.2"/>
  <line x1="20" y1="32" x2="36" y2="32" stroke="#8a8f87" stroke-width="2.2"/>
  <circle cx="49" cy="17" r="4.5" fill="#9bd16b" stroke="#070807" stroke-width="1.8"/>
'''),
        # 6. Qwen 4 AI Chat
        "ce-obs-qwen4": svg_wrap('''
  <polygon points="32,12 49,22 49,42 32,52 15,42 15,22" fill="#141614" stroke="#f5a524" stroke-width="2.2"/>
  <circle cx="32" cy="32" r="9" fill="none" stroke="#9bd16b" stroke-width="2"/>
  <line x1="32" y1="16" x2="32" y2="23" stroke="#f5a524" stroke-width="2"/>
  <line x1="32" y1="41" x2="32" y2="48" stroke="#f5a524" stroke-width="2"/>
  <line x1="19" y1="24" x2="24" y2="27" stroke="#f5a524" stroke-width="2"/>
  <line x1="45" y1="40" x2="40" y2="37" stroke="#f5a524" stroke-width="2"/>
  <text x="32" y="36" text-anchor="middle" fill="#f2f3ef" font-family="monospace" font-size="11" font-weight="bold">Q4</text>
'''),
        # 7. Market (ce://market)
        "ce-obs-market": svg_wrap('''
  <rect x="14" y="14" width="14" height="14" rx="2" fill="#f5a524"/>
  <rect x="36" y="14" width="14" height="14" rx="2" fill="#141614" stroke="#f5a524" stroke-width="2"/>
  <rect x="14" y="36" width="14" height="14" rx="2" fill="#141614" stroke="#9bd16b" stroke-width="2"/>
  <rect x="36" y="36" width="14" height="14" rx="2" fill="#141614" stroke="#f2f3ef" stroke-width="2"/>
  <line x1="28" y1="21" x2="36" y2="21" stroke="#f5a524" stroke-width="2"/>
  <line x1="21" y1="28" x2="21" y2="36" stroke="#9bd16b" stroke-width="2"/>
  <line x1="43" y1="28" x2="43" y2="36" stroke="#8a8f87" stroke-width="2"/>
  <line x1="28" y1="43" x2="36" y2="43" stroke="#8a8f87" stroke-width="2"/>
'''),
        # 8. Emberwild & ce-net Open-Source Games Launcher
        "ce-obs-games": svg_wrap('''
  <path d="M32 11 C38 20 45 24 45 35 C45 43 39 50 32 50 C25 50 19 43 19 35 C19 26 24 22 27 17 C27 22 29 24 30 24 C29 19 30 14 32 11 Z"
        fill="#f5a524" stroke="#ffd27d" stroke-width="1.2"/>
  <path d="M32 27 C35 32 38 35 38 40 C38 44 35 47 32 47 C29 47 26 44 26 40 C26 35 29 32 32 27 Z"
        fill="#070807"/>
  <circle cx="32" cy="40" r="2.8" fill="#9bd16b"/>
  <rect x="14" y="52" width="36" height="3" rx="1" fill="#9bd16b"/>
'''),
        # 9. ce-os Top-Left Application Menu Monogram (lowercase ce mark)
        "ce-obs-menu": '''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">
  <rect x="3" y="3" width="58" height="58" rx="4" fill="#f5a524"/>
  <rect x="7" y="7" width="50" height="50" rx="2" fill="#070807"/>
  <text x="30" y="40" text-anchor="middle" fill="#f5a524" font-family="monospace" font-size="25" font-weight="bold">ce</text>
  <rect x="46" y="11" width="7" height="7" rx="1" fill="#9bd16b"/>
</svg>
''',
    }

    for name, content in app_icons.items():
        (ICONS / f"{name}.svg").write_text(content.strip() + "\n", encoding="utf-8")

    # Build complete Dark Observatory icon theme so Thunar & GTK never show stock blue Adwaita folders!
    apps_dir = ICON_THEME / "scalable" / "apps"
    places_dir = ICON_THEME / "scalable" / "places"
    devices_dir = ICON_THEME / "scalable" / "devices"
    for d in (apps_dir, places_dir, devices_dir):
        d.mkdir(parents=True, exist_ok=True)

    (ICON_THEME / "index.theme").write_text(
        """[Icon Theme]
Name=CE-Observatory
Comment=ce-net Dark Observatory Technical Icon Theme
Inherits=Adwaita,hicolor
Directories=scalable/apps,scalable/places,scalable/devices

[scalable/apps]
Size=64
MinSize=16
MaxSize=256
Context=Applications
Type=Scalable

[scalable/places]
Size=64
MinSize=16
MaxSize=256
Context=Places
Type=Scalable

[scalable/devices]
Size=64
MinSize=16
MaxSize=256
Context=Devices
Type=Scalable
""",
        encoding="utf-8",
    )

    for name, content in app_icons.items():
        (apps_dir / f"{name}.svg").write_text(content.strip() + "\n", encoding="utf-8")

    # Map standard freedesktop & XFCE menu app names to Observatory SVGs (zero stock blue/yellow menu icons!)
    for alias, src_key in [
        ("utilities-terminal", "ce-obs-terminal"),
        ("org.xfce.terminal", "ce-obs-terminal"),
        ("org.xfce.terminalemulator", "ce-obs-terminal"),
        ("web-browser", "ce-obs-browser"),
        ("org.xfce.webbrowser", "ce-obs-browser"),
        ("org.xfce.mailreader", "ce-obs-comms"),
        ("internet-mail", "ce-obs-comms"),
        ("applications-games", "ce-obs-games"),
        ("applications-internet", "ce-obs-browser"),
        ("applications-development", "ce-obs-vscode"),
        ("applications-system", "ce-obs-market"),
        ("org.xfce.appfinder", "ce-obs-menu"),
        ("system-run", "ce-obs-menu"),
    ]:
        (apps_dir / f"{alias}.svg").write_text(app_icons[src_key].strip() + "\n", encoding="utf-8")

    file_mgr_svg = folder_svg(
        '<rect x="23" y="31" width="18" height="10" fill="none" stroke="#f2f3ef" stroke-width="1.8"/>'
        '<line x1="27" y1="36" x2="37" y2="36" stroke="#9bd16b" stroke-width="2"/>'
    )
    for fm_alias in ("system-file-manager", "org.xfce.thunar", "org.xfce.filemanager"):
        (apps_dir / f"{fm_alias}.svg").write_text(file_mgr_svg, encoding="utf-8")

    # Clean Dark Observatory system action icons (logout/restart/shutdown/settings)
    (apps_dir / "system-shutdown.svg").write_text(
        svg_wrap('<path d="M23 22 A13 13 0 1 0 41 22" fill="none" stroke="#f5a524" stroke-width="3.2" stroke-linecap="square"/><line x1="32" y1="15" x2="32" y2="31" stroke="#f2f3ef" stroke-width="3.2" stroke-linecap="square"/>', tick=False),
        encoding="utf-8",
    )
    (apps_dir / "system-reboot.svg").write_text(
        svg_wrap('<path d="M44 32 A12 12 0 1 1 39 22" fill="none" stroke="#9bd16b" stroke-width="3.2" stroke-linecap="square"/><polyline points="36,16 42,22 35,25" fill="none" stroke="#9bd16b" stroke-width="2.6"/>', tick=False),
        encoding="utf-8",
    )
    (apps_dir / "system-log-out.svg").write_text(
        svg_wrap('<path d="M29 18 H18 V46 H29" fill="none" stroke="#8a8f87" stroke-width="3"/><line x1="26" y1="32" x2="46" y2="32" stroke="#f5a524" stroke-width="3"/><polyline points="39,25 46,32 39,39" fill="none" stroke="#f5a524" stroke-width="3"/>', tick=False),
        encoding="utf-8",
    )
    (apps_dir / "preferences-system.svg").write_text(
        svg_wrap('<circle cx="32" cy="32" r="10" fill="none" stroke="#f5a524" stroke-width="3"/><circle cx="32" cy="32" r="3.5" fill="#9bd16b"/><line x1="32" y1="14" x2="32" y2="20" stroke="#f2f3ef" stroke-width="3"/><line x1="32" y1="44" x2="32" y2="50" stroke="#f2f3ef" stroke-width="3"/><line x1="14" y1="32" x2="20" y2="32" stroke="#f2f3ef" stroke-width="3"/><line x1="44" y1="32" x2="50" y2="32" stroke="#f2f3ef" stroke-width="3"/>', tick=False),
        encoding="utf-8",
    )

    # Places (replaces bright blue Adwaita folders!)
    plain_folder = folder_svg()
    for fname in ("folder", "folder-open", "inode-directory", "folder-visiting", "folder-remote"):
        (places_dir / f"{fname}.svg").write_text(plain_folder, encoding="utf-8")

    (places_dir / "user-home.svg").write_text(
        folder_svg('<polyline points="24,38 32,30 40,38" fill="none" stroke="#f2f3ef" stroke-width="2"/><rect x="27" y="37" width="10" height="7" fill="none" stroke="#f2f3ef" stroke-width="1.8"/>'),
        encoding="utf-8",
    )
    (places_dir / "user-desktop.svg").write_text(
        folder_svg('<rect x="22" y="30" width="20" height="13" fill="none" stroke="#f2f3ef" stroke-width="1.8"/><line x1="26" y1="45" x2="38" y2="45" stroke="#9bd16b" stroke-width="2"/>'),
        encoding="utf-8",
    )
    (places_dir / "folder-download.svg").write_text(
        folder_svg('<line x1="32" y1="29" x2="32" y2="42" stroke="#9bd16b" stroke-width="2.2"/><polyline points="26,37 32,43 38,37" fill="none" stroke="#9bd16b" stroke-width="2.2"/>'),
        encoding="utf-8",
    )
    (places_dir / "folder-documents.svg").write_text(
        folder_svg('<line x1="24" y1="32" x2="40" y2="32" stroke="#f2f3ef" stroke-width="2"/><line x1="24" y1="37" x2="40" y2="37" stroke="#8a8f87" stroke-width="2"/><line x1="24" y1="42" x2="34" y2="42" stroke="#8a8f87" stroke-width="2"/>'),
        encoding="utf-8",
    )
    for alias in ("user-documents", "folder-templates", "folder-publicshare", "folder-pictures", "folder-music", "folder-videos"):
        (places_dir / f"{alias}.svg").write_text((places_dir / "folder-documents.svg").read_text(), encoding="utf-8")
    (places_dir / "user-downloads.svg").write_text((places_dir / "folder-download.svg").read_text(), encoding="utf-8")

    # Devices (dark technical drive icons)
    drive_svg = '''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">
  <rect x="10" y="16" width="44" height="32" rx="3" fill="#0d0f0d" stroke="#8a8f87" stroke-width="2"/>
  <rect x="14" y="36" width="36" height="8" fill="#141614" stroke="#2c312c" stroke-width="1"/>
  <circle cx="44" cy="40" r="2.5" fill="#9bd16b"/>
  <rect x="18" y="39" width="14" height="2" fill="#f5a524"/>
</svg>
'''
    for dname in ("drive-harddisk", "drive-removable-media", "drive-optical", "computer"):
        (devices_dir / f"{dname}.svg").write_text(drive_svg, encoding="utf-8")


if __name__ == "__main__":
    gen_xfwm4()
    gen_icons()
    print(
        f"Generated {len(list(XFWM.glob('*.xpm')))} xfwm4 XPMs, "
        f"{len(list(ICONS.glob('*.svg')))} Observatory SVGs, and "
        f"{len(list(ICON_THEME.rglob('*.svg')))} CE-Observatory icon theme SVGs."
    )
