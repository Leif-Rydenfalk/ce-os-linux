"""What a heard sentence means. Plain rules, no model: the same words always do the same thing."""
import re

# what speech recognition writes for the two agent names
CLAW = r"(?:open ?claw|open ?clau?w?d?|claw|clause)"
PI = r"(?:pi|pie|pai)"
RISKY = re.compile(r"\b(send|sends|email|mail|message|reply|delete|remove|erase|wipe|rm|pay|buy|order|publish|post|"
                   r"install|uninstall|sudo|format|shut ?down|reboot|restart|kill|push|deploy)\b", re.I)
KEYS = {"enter": "Return", "return": "Return", "escape": "Escape", "tab": "Tab", "space": "space",
        "backspace": "BackSpace", "copy": "ctrl+c", "paste": "ctrl+v", "undo": "ctrl+z", "save": "ctrl+s"}


def route(text, default_agent="pi"):
    """-> {kind, arg, risky}. kind: none, cancel, openclaw, pi, open, type, key, scroll, close."""
    raw = " ".join(str(text).split()).strip()
    said = raw.rstrip(".!?").strip()
    low = said.lower()

    def out(kind, arg="", risky=False):
        return {"kind": kind, "arg": arg, "risky": risky, "heard": raw}

    if not low:
        return out("none")
    if re.fullmatch(r"(stop|cancel|never ?mind|forget it)", low):
        return out("cancel")
    for kind, name in (("openclaw", CLAW), ("pi", PI)):
        m = re.match(rf"(?:hey |ok |okay )?(?:ask |tell )?{name}\b[,:.]?\s*(?:to )?(.+)", said, re.I)
        if m:
            return out(kind, m[1].strip(), bool(RISKY.search(m[1])))
    m = re.fullmatch(r"(?:please )?(?:open|launch|start)(?: up)?(?: the)? (.{1,40}?)(?: app)?", low)
    if m and len(m[1].split()) <= 3:
        return out("open", m[1])
    m = re.match(r"(?:type|write down|dictate)[,:]? (.+)", raw, re.I)
    if m:
        return out("type", m[1])
    m = re.fullmatch(r"(?:press |hit )?(enter|return|escape|tab|space|backspace)|(copy|paste|undo|save)(?: that| this| it)?", low)
    if m:
        return out("key", KEYS[m[1] or m[2]])
    m = re.fullmatch(r"(?:scroll|page) (up|down)", low)
    if m:
        return out("scroll", m[1])
    if re.fullmatch(r"close (?:the |this )?(?:window|tab)", low):
        return out("close", "ctrl+w" if low.endswith("tab") else "alt+F4")
    return out(default_agent, said, bool(RISKY.search(said)))
