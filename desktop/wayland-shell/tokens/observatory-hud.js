/* [neon] author: neon
   CE-Net Dark Observatory Reusable HUD Renderer
   Consumes the canonical `ce.observatory.hud/v1` JSON schema emitted by:
   - `ce-os-shell hud snapshot` (wayland-shell)
   - `/api/observatory/hud` (launchpad / ce-orch-craft / work-show)
   ZERO hardcoded endpoints, ZERO inline event handlers, canonical `ce://` only. */
(function (root) {
  "use strict";

  function esc(str) {
    return String(str == null ? "" : str)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function normCeUri(uri) {
    const s = String(uri || "").trim();
    if (s.startsWith("cell://")) return "ce://" + s.slice(7);
    if (s.startsWith("ce://")) return s;
    return s ? "ce://" + s.replace(/^\/+/, "") : "ce://observatory";
  }

  function renderObservatoryHud(container, snap, opts) {
    if (!container || !snap) return;
    const options = opts || {};
    const specs = snap.specs || {};
    const cpu = specs.cpu || {};
    const gpus = Array.isArray(specs.gpus) ? specs.gpus : [];
    const gpu0 = gpus[0] || {
      vendor: "cpu",
      model: "Probing ce-gpu-fabric...",
      vram_used_mb: 0,
      vram_total_mb: 0,
      source: "unavailable",
    };
    const pt = specs.power_thermal || {};
    const gg = specs.gameguard || { label: "ARMED", compute_allowed: true };
    const market = snap.market || {};
    const catalog = Array.isArray(market.market_catalog) ? market.market_catalog : [];
    const work = snap.work || {};
    const forYou = Array.isArray(work.work_for_you) ? work.work_for_you : [];
    const onMachines = Array.isArray(work.work_on_your_machines) ? work.work_on_your_machines : [];
    const drain = work.drain_state || { mode: "active", accepting_external_tenants: true };

    const ramPct = specs.ram_total_mb
      ? Math.min(100, Math.round((specs.ram_used_mb / specs.ram_total_mb) * 100))
      : 0;
    const vramPct = gpu0.vram_total_mb
      ? Math.min(100, Math.round((gpu0.vram_used_mb / gpu0.vram_total_mb) * 100))
      : 0;
    const diskPct = Math.min(100, Math.round(specs.disk_used_pct || 0));
    const meshNodes = Array.isArray(specs.mesh_nodes) ? specs.mesh_nodes : [];
    const onlinePeers = meshNodes.filter(function (n) { return n.online; }).length;

    const ggClass = gg.compute_allowed ? "live" : "bad";
    const drainMode = String(drain.mode || "active").toUpperCase();

    container.innerHTML =
      '<div class="ce-obs-hud">' +
        '<div class="ce-obs-topbar">' +
          '<div class="ce-obs-title">CE-NET / <span class="acc">FOREMAN OBSERVATORY.</span></div>' +
          '<div class="ce-obs-strip">' +
            '<span class="ce-obs-pill live"><i class="ce-obs-dot live"></i>' + esc(specs.hostname || "local") + '</span>' +
            '<span class="ce-obs-pill ' + ggClass + '">GAMEGUARD: ' + esc(gg.label || "ARMED") + '</span>' +
            '<span class="ce-obs-pill acc">MESH PEERS: ' + esc(onlinePeers + "/" + meshNodes.length) + '</span>' +
            '<span class="ce-obs-pill">TOKENS: DARK OBSERVATORY (3PX)</span>' +
          '</div>' +
        '</div>' +
        '<div class="ce-obs-grid">' +
          '<section class="ce-obs-card featured ce-obs-specs">' +
            '<div class="ce-obs-hdr">' +
              '<span>LOCAL + MESH COMPUTER SPECS // CE-GPU-FABRIC</span>' +
              '<span>' + esc((specs.os || "") + "/" + (specs.arch || "") + " · " + (specs.gpu_fabric_source || "")) + '</span>' +
            '</div>' +
            '<div class="ce-obs-specs-row">' +
              '<div class="ce-obs-well">' +
                '<div class="ce-obs-k">CPU</div>' +
                '<div class="ce-obs-v acc">' + esc((cpu.cores || 0) + " CORES · LOAD " + Number(cpu.load_1m || 0).toFixed(2)) + '</div>' +
                '<div class="ce-obs-sub">' + esc(cpu.model || "unknown") + '</div>' +
                '<div class="ce-obs-bar"><span style="width:' + Math.min(100, Math.round(cpu.load_pct || 0)) + '%"></span></div>' +
              '</div>' +
              '<div class="ce-obs-well">' +
                '<div class="ce-obs-k">GPU FABRIC (' + esc(gpu0.vendor || "cpu") + ')</div>' +
                '<div class="ce-obs-v live">' + esc(gpu0.vram_used_mb + " / " + gpu0.vram_total_mb + " MiB") + '</div>' +
                '<div class="ce-obs-sub">' + esc(gpu0.model || "none") + '</div>' +
                '<div class="ce-obs-bar live"><span style="width:' + vramPct + '%"></span></div>' +
              '</div>' +
              '<div class="ce-obs-well">' +
                '<div class="ce-obs-k">MEMORY</div>' +
                '<div class="ce-obs-v">' + esc((specs.ram_used_mb || 0) + " / " + (specs.ram_total_mb || 0) + " MiB") + '</div>' +
                '<div class="ce-obs-sub">AVAIL ' + esc(specs.ram_available_mb || 0) + ' MiB</div>' +
                '<div class="ce-obs-bar"><span style="width:' + ramPct + '%"></span></div>' +
              '</div>' +
              '<div class="ce-obs-well">' +
                '<div class="ce-obs-k">DISK / THERMAL / POWER</div>' +
                '<div class="ce-obs-v">' + esc(Number(specs.disk_free_gb || 0).toFixed(1) + " GB FREE") + '</div>' +
                '<div class="ce-obs-sub">' +
                  esc((pt.cpu_temp_c != null ? Math.round(pt.cpu_temp_c) + "C" : "VM/N-A") +
                  " / MAX " + (pt.max_temp_c || 72) + "C · " + (pt.on_battery ? "BATTERY" : "AC POWER")) +
                '</div>' +
                '<div class="ce-obs-bar"><span style="width:' + diskPct + '%"></span></div>' +
              '</div>' +
            '</div>' +
          '</section>' +

          '<section class="ce-obs-card ce-obs-market">' +
            '<div class="ce-obs-hdr">' +
              '<span>INSTALLED APPS &amp; EMERGENT CE://MARKET</span>' +
              '<span>' + esc(catalog.length + " CELLS") + '</span>' +
            '</div>' +
            '<div class="ce-obs-list">' +
              (catalog.slice(0, 5).map(function (m) {
                const uri = normCeUri(m.ce_uri);
                const caps = (m.capabilities || []).slice(0, 2).join(", ");
                const ghLink = m.github_url
                  ? ' · <a class="ce-obs-gh" href="' + esc(m.github_url) + '" target="_blank" rel="noopener">GITHUB</a>'
                  : "";
                return (
                  '<div class="ce-obs-row">' +
                    '<div class="ce-obs-row-top">' +
                      '<span class="ce-obs-uri">' + esc(uri) + '</span>' +
                      '<button type="button" class="ce-obs-btn" data-ce-install="' + esc(uri) + '">' +
                        (m.installed ? "INSTALLED" : "1-CLICK .CELL") +
                      '</button>' +
                    '</div>' +
                    '<div class="ce-obs-sub">' +
                      esc((m.title || m.slug) + " · " + (m.work_progress_pct || 0) + "% " + (m.work_stage || "")) +
                      (caps ? " · " + esc(caps) : "") +
                      ghLink +
                    '</div>' +
                  '</div>'
                );
              }).join("") || '<div class="ce-obs-sub">No ce://market manifests discovered yet.</div>') +
            '</div>' +
          '</section>' +

          '<section class="ce-obs-card ce-obs-work">' +
            '<div class="ce-obs-hdr">' +
              '<span>SPLIT LIVE TELEMETRY // FOR YOU vs ON YOUR MACHINES</span>' +
              '<span>' +
                '<button type="button" class="ce-obs-btn" data-ce-drain="toggle">' +
                  esc(drainMode === "ACTIVE" ? "1-CLICK PAUSE / DRAIN" : "STATE: " + drainMode) +
                '</button>' +
              '</span>' +
            '</div>' +
            '<div class="ce-obs-split">' +
              '<div>' +
                '<div class="ce-obs-k" style="margin-bottom:5px">WORK RUNNING FOR YOU (' + esc(work.total_for_you || forYou.length) + ')</div>' +
                '<div class="ce-obs-list">' +
                  (forYou.slice(0, 4).map(function (w) {
                    return (
                      '<div class="ce-obs-row">' +
                        '<div class="ce-obs-row-top">' +
                          '<span>' + esc(w.job_id) + ' · ' + esc(w.kind || "job") + '</span>' +
                          '<span class="ce-obs-uri">' + esc(w.target_node || "mesh") + '</span>' +
                        '</div>' +
                        '<div class="ce-obs-sub">' + esc(w.title || "") + ' · ' + esc(w.status || "") + '</div>' +
                      '</div>'
                    );
                  }).join("") || '<div class="ce-obs-sub">No remote mesh jobs active.</div>') +
                '</div>' +
              '</div>' +
              '<div>' +
                '<div class="ce-obs-k" style="margin-bottom:5px">WORK ON YOUR MACHINES (YOU ' +
                  esc(work.total_on_machines_by_you || 0) + ' · TENANTS ' + esc(work.total_on_machines_by_others || 0) + ')</div>' +
                '<div class="ce-obs-list">' +
                  (onMachines.slice(0, 4).map(function (w) {
                    const tag = w.origin === "by-other-tenant" ? "TENANT" : "YOU";
                    const rate = w.tokens_per_sec != null
                      ? Number(w.tokens_per_sec).toFixed(1) + " tok/s"
                      : Number(w.gpu_sec_earned || 0).toFixed(1) + " GPU-s";
                    return (
                      '<div class="ce-obs-row">' +
                        '<div class="ce-obs-row-top">' +
                          '<span>[' + tag + '] ' + esc(w.title || w.job_id) + '</span>' +
                          '<span style="color:var(--live,#9bd16b)">' + esc(rate) + '</span>' +
                        '</div>' +
                        '<div class="ce-obs-sub">' + esc(w.ce_cap_tenant_id || "") + ' · ' + esc(w.sandbox_status || "") + '</div>' +
                      '</div>'
                    );
                  }).join("") || '<div class="ce-obs-sub">No local tenant jobs running.</div>') +
                '</div>' +
              '</div>' +
            '</div>' +
          '</section>' +
        '</div>' +
      '</div>';

    if (typeof options.onInstall === "function") {
      container.querySelectorAll("[data-ce-install]").forEach(function (btn) {
        btn.addEventListener("click", function () {
          options.onInstall(btn.getAttribute("data-ce-install"));
        });
      });
    }
    if (typeof options.onDrain === "function") {
      const drainBtn = container.querySelector("[data-ce-drain]");
      if (drainBtn) {
        drainBtn.addEventListener("click", function () {
          options.onDrain(drainMode);
        });
      }
    }
  }

  root.CeObservatoryHud = { render: renderObservatoryHud, normCeUri: normCeUri };
})(typeof window !== "undefined" ? window : globalThis);
