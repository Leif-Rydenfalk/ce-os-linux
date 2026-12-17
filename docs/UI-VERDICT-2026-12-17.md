# ce-os UI and cell architecture: verdict, 2026-12-17

**FAIL, 38/100.** Score by a separate agy session that saw only the output and code (first round 34). Round-two fixes below came after it and are not rescored.

## Fixed
| What | Where |
|---|---|
| Stored script injection on public storefronts; mini-apps ran as the site; founders' contacts listed publicly | ce-os-linux 551ef56, live |
| Chat API answered as "DeepSeek 671B" with a canned ring test; now 503, no model attached | a7cf765, live |
| Invented orders, checks, peers, escrow and settlement; seed rows now say Example | ee11f03, 551ef56, live |
| Installer checked each layer against a hash made from that same layer; now against `<layer>.sha256`, else says NOT CHECKED | a7cf765, next bake |
| Boot menu, splash, installer drawings in the ce-net look; splash no longer invents steps | 918d3d1, 9f35b34, a7cf765, next bake |
| Any web page could call cells with the device's grant through `cap.invoke` | browser-native main 0863995, needs a new build |

The bake script does write `.sha256` for the custom layer; the a7cf765 message says otherwise and is wrong.

## Open, worst first
1. Public POST routes on play.ce-net.com/play-api/os have no sign-in or rate limit, including the proxied `/v1/pod/*` ones.
2. Mac `ce-os/Sources/Ctl.swift:715`: `CapGate.isSelf` accepts an empty requester.
3. Browser portal: unsigned UDP opens tabs. Web pages can still load `ce://` pages (not call cells).
4. The provider proof log has about 71% of calls without a serve proof, while the gate only warns.
5. Debian's browser tree has the new home, icons and proof badge, but is not in git: main refuses its hard-coded addresses. Port piece by piece.
6. Browser `warm_cache()` marks an old registry list as fresh, so it stays a day old (debian tree; check main).
7. ce-os page: cards cut their content at 1440; small grey text is under 4.5:1; truncated test posts lead the market.
8. Done 2026-12-17: the two false previews (`01-grub-qemu-verified.png`, `06-qemu-blank-slate-desktop.png`, a BIOS screen) are moved aside. Still true: the graphical installer in the drawings does not exist; the real one is a text prompt.

## Not checked
The browser fix in a running window; the splash on a real boot; anything on the Mac; the native apps on ops-1.
