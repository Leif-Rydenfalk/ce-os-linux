#!/usr/bin/env python3
"""[neon] author: neon — Deterministic Dark Observatory Xfwm4 XPM + SVG Icon Generator.

Generates:
  - theme/xfwm4/*.xpm  (flat #0d0f0d/#070807 window chrome, 1px #f5a524 active frame, crisp minimal controls)
  - icons/ce-obs-*.svg (9 high-contrast Dark Observatory 64x64 SVG icons with #f5a524 & #9bd16b accents)
"""
from pathlib import Path

BASE = Path(__file__).resolve().parent
XFWM = BASE / "theme" / "xfwm4"
ICONS = BASE / "icons"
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
    # Titlebar height = 28px; top 1px hairline in amber (active) or dark hairline (inactive)
    # Bottom 1px subtle separator
    for state, bg, top_c, sep_c in [
        ("active", "#0d0f0d", "#f5a524", "#1c1f1c"),
        ("inactive", "#070807", "#1c1f1c", "#141614"),
    ]:
        # Title segments 1..5 (4x28)
        title_grid = ["T" * 4] + ["B" * 4] * 26 + ["S" * 4]
        pal = {"T": top_c, "B": bg, "S": sep_c}
        for i in range(1, 6):
            write_xpm(f"title-{i}-{state}", title_grid, pal)

        # Top-left & top-right corners (6x28) with 1px amber outer edge
        tl_grid = ["T" * 6] + ["T" + "B" * 5] * 26 + ["T" + "S" * 5]
        tr_grid = ["T" * 6] + ["B" * 5 + "T"] * 26 + ["S" * 5 + "T"]
        write_xpm(f"top-left-{state}", tl_grid, pal)
        write_xpm(f"top-right-{state}", tr_grid, pal)

        # Side & bottom 2px crisp borders
        write_xpm(f"left-{state}", ["TB"] * 8, {"T": top_c, "B": bg})
        write_xpm(f"right-{state}", ["BT"] * 8, {"T": top_c, "B": bg})
        write_xpm(f"bottom-{state}", ["B" * 8, "T" * 8], {"T": top_c, "B": bg})
        write_xpm(f"bottom-left-{state}", ["TB", "TT"], {"T": top_c, "B": bg})
        write_xpm(f"bottom-right-{state}", ["BT", "TT"], {"T": top_c, "B": bg})

    # Window buttons (24x28) — flat modern geometric glyphs
    def make_button(kind: str, state: str, bg: str, top_c: str, fg: str, pill: str | None = None) -> None:
        w, h = 24, 28
        rows = [list("B" * w) for _ in range(h)]
        rows[0] = list("T" * w)
        rows[h - 1] = list("S" * w)
        if pill:
            for y in range(5, 23):
                for x in range(2, 22):
                    rows[y][x] = "P"
        # Draw geometric glyph centered at (12, 14)
        if kind == "close":
            for d in range(-4, 5):
                rows[14 + d][12 + d] = "F"
                rows[14 + d][12 - d] = "F"
                if abs(d) < 4:
                    rows[14 + d][13 + d] = "F"
                    rows[14 + d][11 - d] = "F"
        elif kind == "maximize":
            for x in range(8, 17):
                rows[10][x] = "F"
                rows[11][x] = "F"
                rows[18][x] = "F"
            for y in range(10, 19):
                rows[y][8] = "F"
                rows[y][16] = "F"
        elif kind == "maximize-toggled":
            for x in range(10, 17):
                rows[9][x] = "F"
            for y in range(9, 16):
                rows[y][16] = "F"
            for x in range(8, 15):
                rows[12][x] = "F"
                rows[18][x] = "F"
            for y in range(12, 19):
                rows[y][8] = "F"
                rows[y][14] = "F"
        elif kind == "hide":
            for x in range(8, 17):
                rows[16][x] = "F"
                rows[17][x] = "F"
        elif kind == "menu":
            # Tiny 4x4 Observatory amber square dot
            for y in range(12, 16):
                for x in range(10, 14):
                    rows[y][x] = "F"
        elif kind in ("shade", "shade-toggled", "stick", "stick-toggled"):
            for x in range(9, 16):
                rows[14][x] = "F"

        pal = {"T": top_c, "B": bg, "S": "#1c1f1c", "F": fg}
        if pill:
            pal["P"] = pill
        write_xpm(f"{kind}-{state}", ["".join(r) for r in rows], pal)

    button_kinds = ["close", "maximize", "maximize-toggled", "hide", "menu", "shade", "shade-toggled", "stick", "stick-toggled"]
    for k in button_kinds:
        close_hover = "#ef4444" if k == "close" else "#1c1f1c"
        hover_fg = "#070807" if k == "close" else "#f5a524"
        act_fg = "#f5a524" if k == "menu" else "#c4c7c0"
        make_button(k, "active", "#0d0f0d", "#f5a524", act_fg)
        make_button(k, "inactive", "#070807", "#1c1f1c", "#626760")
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


def gen_icons() -> None:
    icons = {
        # 1. Browser (CE-Net Orbital Browser)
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
        # 9. CE Top-Left Whisker Menu Monogram
        "ce-obs-menu": '''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">
  <rect x="4" y="4" width="56" height="56" rx="4" fill="#f5a524"/>
  <rect x="8" y="8" width="48" height="48" rx="2" fill="#070807"/>
  <text x="32" y="40" text-anchor="middle" fill="#f5a524" font-family="monospace" font-size="24" font-weight="bold">CE</text>
  <rect x="46" y="12" width="6" height="6" rx="1" fill="#9bd16b"/>
</svg>
''',
    }
    for name, content in icons.items():
        (ICONS / f"{name}.svg").write_text(content.strip() + "\n", encoding="utf-8")


if __name__ == "__main__":
    gen_xfwm4()
    gen_icons()
    print(f"Generated {len(list(XFWM.glob('*.xpm')))} xfwm4 XPMs and {len(list(ICONS.glob('*.svg')))} Observatory SVGs.")
