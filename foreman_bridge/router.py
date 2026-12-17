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
    example = '<p class="tag">Example business. Nobody runs it and nothing is for sale.</p>' if req.get("sample") else ""
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>{biz}</title>
<style>
  * {{ box-sizing:border-box; }}
  body {{ margin:0; background:#070807; color:#f2f3ef; font:16px/1.6 Geist,system-ui,sans-serif; overflow-wrap:anywhere; }}
  main {{ max-width:820px; margin:0 auto; padding:56px 20px 64px; }}
  h1 {{ font:400 clamp(26px,5vw,42px)/1.2 Michroma,system-ui,sans-serif; margin:10px 0 14px; }}
  .crumb, dt, footer {{ font:12px/1.5 "JetBrains Mono",ui-monospace,monospace; color:#8a8f87; }}
  .tag {{ display:inline-block; border:1px dashed #8a8f87; border-radius:3px; padding:4px 10px; font-size:13px; }}
  dl {{ margin:32px 0; border:1px solid #2c312c; border-radius:3px; background:#0d0f0d; }}
  dl div {{ padding:14px 18px; border-top:1px solid #2c312c; }} dl div:first-child {{ border-top:0; }}
  dd {{ margin:2px 0 0; }} .price {{ color:#f5a524; font-size:24px; }}
  a {{ color:#f5a524; }}
</style>
</head>
<body>
<main>
  <div class="crumb">{loc}</div>
  <h1>{biz}</h1>
  {example}
  <p>{idea}</p>
  <dl>
    <div><dt>Suggested starting price</dt><dd class="price">KES {offer:,}</dd></div>
    <div><dt>Run by</dt><dd>{founder}</dd></div>
    <div><dt>To order, write to</dt><dd>{contact}</dd></div>
  </dl>
  <footer>First draft, made from what the founder typed on <a href="../">ce-os</a>. ce-os has not checked this business and takes no payment here.</footer>
</main>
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
