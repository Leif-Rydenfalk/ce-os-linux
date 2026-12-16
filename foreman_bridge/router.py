#!/usr/bin/env python3
"""
foreman_bridge/router.py — Universal Foreman & ce-net Business Intake, Site Builder & Deal-Closing Router.

Core rule:
  - ALL AI systems inside ce-os route business-building, customer-closing, website creation,
    engineering, hardware supply, and partnership requests straight to Foreman + ce-net.
  - We ALWAYS say YES to every opportunity.
  - Every entrepreneur who submits a business idea gets:
      1. Immediate classification & deal-closing playbook (KES/USD pricing, outreach script, 99/1% M-Pesa escrow)
      2. An INSTANT live, responsive HTML storefront/landing page hosted directly by ce-os (/sites/<slug>)
      3. A persistent Foreman ticket queued for our live Foreman business agents (plus optional webhook/spool relay)!
"""
import hashlib
import html
import json
import os
import re
import time
import urllib.request

BUSINESS_KEYWORDS = (
    "start a business", "start business", "startup", "company", "customers", "clients",
    "close deal", "sales", "sell", "website", "landing page", "storefront", "shop",
    "agency", "freelance", "factory", "manufactur", "import", "export", "container",
    "school lab", "bounty", "partner", "franchise", "mpesa", "m-pesa", "earn money",
    "make money", "business", "quote", "pricing", "hire", "build for me", "launch",
)


def is_business_intent(text: str) -> bool:
    low = (text or "").lower()
    return any(k in low for k in BUSINESS_KEYWORDS)


def classify_request(idea: str, need: str = "") -> dict:
    low = f"{idea} {need}".lower()
    if any(k in low for k in ("website", "landing", "site", "store", "shop", "fashion", "tailor", "clothes")):
        lane = "foreman/business-web"
        kind = "website_and_storefront"
        price_kes = 15000
    elif any(k in low for k in ("school", "university", "lab", "students", "education", "tutor")):
        lane = "foreman/business-schools"
        kind = "school_ai_lab_deal"
        price_kes = 460000
    elif any(k in low for k in ("laptop", "hardware", "pcb", "factory", "robot", "container", "pod", "solar")):
        lane = "foreman/business-hardware"
        kind = "hardware_and_pod_supply"
        price_kes = 185000
    elif any(k in low for k in ("ride", "boda", "delivery", "logistics", "truck", "parcel", "sgr")):
        lane = "foreman/business-logistics"
        kind = "logistics_coop_launch"
        price_kes = 25000
    elif any(k in low for k in ("app", "software", "saas", "agent", "ai", "music", "game")):
        lane = "foreman/business-software"
        kind = "software_and_agent_build"
        price_kes = 45000
    else:
        lane = "foreman/business"
        kind = "general_business_launch"
        price_kes = 20000

    return {
        "foreman_lane": lane,
        "opportunity_kind": kind,
        "suggested_starter_offer_kes": price_kes,
        "decision": "YES_ACCEPTED",
        "playbook": [
            f"1. Live storefront generated immediately & published on ce-net open marketplace (99% payout to founder).",
            f"2. Foreman lane `{lane}` assigned to help refine offer (starter KES {price_kes:,}), qualify first 10 local customers, and close via M-Pesa milestone escrow.",
            f"3. Technical/fulfillment agents on ce-net stand ready to build custom pages, automations, hardware quotes, and onboarding.",
        ],
    }


def make_slug(name: str, now: int) -> str:
    s = re.sub(r"[^a-z0-9]+", "-", (name or "nairobi-venture").lower()).strip("-")[:28] or "venture"
    return f"{s}-{now % 10000}"


def generate_business_site_html(req: dict) -> str:
    biz = html.escape(req.get("business_name") or "Nairobi Venture")
    founder = html.escape(req.get("founder_name") or "Local Builder")
    loc = html.escape(req.get("location") or "Nairobi, Kenya")
    idea = html.escape(req.get("idea") or "Open-source powered local business")
    contact = html.escape(req.get("contact") or "M-Pesa / ce-os Mesh")
    offer = int(req.get("suggested_starter_offer_kes") or 15000)
    lane = html.escape(req.get("foreman_lane") or "foreman/business")
    slug = html.escape(req.get("site_slug") or "venture")
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>{biz} — Powered by ce-os &amp; Foreman Open Ecosystem</title>
<style>
  :root {{ --bg:#070b14; --card:#0f172a; --line:#1e293b; --text:#f8fafc; --muted:#94a3b8; --gold:#fbbf24; --emerald:#34d399; --cyan:#38bdf8; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; font-family:Inter,system-ui,-apple-system,sans-serif; background:radial-gradient(circle at top,#111c33,var(--bg)); color:var(--text); line-height:1.55; }}
  .wrap {{ max-width:880px; margin:0 auto; padding:32px 20px 64px; }}
  .pill {{ display:inline-block; padding:4px 10px; border-radius:999px; border:1px solid rgba(52,211,153,.4); color:var(--emerald); font-size:12px; font-weight:700; }}
  h1 {{ font-size:clamp(30px,5vw,46px); margin:14px 0 8px; line-height:1.1; }}
  .sub {{ color:var(--muted); font-size:17px; max-width:680px; }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(240px,1fr)); gap:16px; margin:28px 0; }}
  .card {{ background:var(--card); border:1px solid var(--line); border-radius:14px; padding:18px; }}
  .price {{ font-size:28px; font-weight:800; color:var(--gold); margin:6px 0; }}
  .cta {{ display:inline-block; background:linear-gradient(135deg,#10b981,#059669); color:#04110b; font-weight:800; padding:12px 20px; border-radius:10px; text-decoration:none; border:none; cursor:pointer; font-size:15px; }}
  .cta2 {{ display:inline-block; background:rgba(56,189,248,.14); color:var(--cyan); border:1px solid rgba(56,189,248,.4); font-weight:700; padding:12px 18px; border-radius:10px; text-decoration:none; margin-left:8px; }}
  .foot {{ margin-top:42px; padding-top:16px; border-top:1px solid var(--line); font-size:12px; color:var(--muted); display:flex; justify-content:space-between; flex-wrap:wrap; gap:8px; }}
</style>
</head>
<body>
<div class="wrap">
  <span class="pill">VERIFIED CE-OS OPEN ECOSYSTEM BUSINESS · {loc}</span>
  <h1>{biz}</h1>
  <p class="sub">{idea}</p>
  <div style="margin-top:20px">
    <button class="cta" onclick="alert('M-Pesa Escrow Order initiated for {biz} (99% direct to {founder}, 1% open ce-net maintenance)! Contact: {contact}')">Order / Book via M-Pesa (99% Direct)</button>
    <a class="cta2" href="../">Open ce-os Cell Mesh</a>
  </div>
  <div class="grid">
    <div class="card">
      <div style="font-size:12px;color:var(--cyan);font-weight:700">STARTER PACKAGE</div>
      <div class="price">KES {offer:,}</div>
      <p style="color:var(--muted);font-size:14px">Protected by ce-os milestone escrow. Payment releases directly to {founder} upon verified delivery.</p>
    </div>
    <div class="card">
      <div style="font-size:12px;color:var(--emerald);font-weight:700">FOUNDER &amp; LOCATION</div>
      <h3 style="margin:6px 0">{founder}</h3>
      <p style="color:var(--muted);font-size:14px">Operating from {loc}. Contact: {contact}</p>
    </div>
    <div class="card">
      <div style="font-size:12px;color:var(--gold);font-weight:700">BACKED BY FOREMAN &amp; CE-NET</div>
      <h3 style="margin:6px 0">{lane}</h3>
      <p style="color:var(--muted);font-size:14px">This storefront was auto-generated in 1 second on open-source ce-os. Foreman agents assist with closing deals, fulfillment, and scaling.</p>
    </div>
  </div>
  <div class="foot">
    <span>Site Cell: cell://nairobi/site.{slug}</span>
    <span>Built free on Open-Source ce-os · Keep 99% of every sale</span>
  </div>
</div>
</body>
</html>"""


def relay_to_foreman_spool(ticket: dict, spool_dir: str) -> dict:
    """Writes structured JSON ticket into local Foreman spool and optionally forwards to upstream Foreman webhook."""
    os.makedirs(spool_dir, exist_ok=True)
    spool_file = os.path.join(spool_dir, f"{ticket['id']}.json")
    with open(spool_file, "w", encoding="utf-8") as f:
        json.dump(ticket, f, indent=2)

    upstream = os.environ.get("CE_FOREMAN_WEBHOOK", "").strip()
    relayed = False
    if upstream:
        try:
            req = urllib.request.Request(
                upstream,
                data=json.dumps(ticket).encode("utf-8"),
                headers={"Content-Type": "application/json", "User-Agent": "ce-os-foreman-bridge/1.0"},
                method="POST",
            )
            with urllib.request.urlopen(req, timeout=3.0) as resp:
                relayed = resp.status < 300
        except Exception:
            relayed = False
    return {"spool_file": spool_file, "upstream_relayed": relayed}
