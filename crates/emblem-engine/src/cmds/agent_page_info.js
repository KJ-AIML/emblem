// Isolated-world page metadata collector for `agent.pageInfo` (Phase 2f, test worlds only).
// Read-only: inspects frames, frameworks/versions, bundler hints, script list, source-map hints,
// and Web Vitals without mutating the DOM or touching the page's main JS world.

(() => {
  const MAX_FRAMES = 32;
  const MAX_SCRIPTS = 100;

  // 1. Frames
  const frames = [];
  const iframes = document.querySelectorAll("iframe, frame");
  for (let i = 0; i < iframes.length && frames.length < MAX_FRAMES; i++) {
    const f = iframes[i];
    const src = String(f.getAttribute("src") || "");
    let sameOrigin = false;
    try {
      sameOrigin = Boolean(f.contentDocument);
    } catch (_) {
      sameOrigin = false;
    }
    frames.push({
      index: i,
      src,
      name: String(f.getAttribute("name") || ""),
      title: String(f.getAttribute("title") || ""),
      same_origin: sameOrigin,
    });
  }

  // 2. Scripts & source-map hints
  const scripts = [];
  const sourceMaps = [];
  let inlineHints = 0;
  const scriptEls = document.querySelectorAll("script");
  for (let i = 0; i < scriptEls.length && scripts.length < MAX_SCRIPTS; i++) {
    const s = scriptEls[i];
    const src = s.src ? String(s.src) : null;
    const inline = !src;
    let hasMapHint = false;
    if (inline) {
      const txt = s.textContent || "";
      const m = txt.match(/\/\/[#@]\s*sourceMappingURL=(\S+)/);
      if (m && m[1]) {
        hasMapHint = true;
        inlineHints += 1;
        if (sourceMaps.length < 32) sourceMaps.push(m[1].slice(0, 512));
      }
    }
    scripts.push({
      src,
      inline,
      module: (s.type || "").toLowerCase() === "module",
      async_attr: Boolean(s.async),
      defer: Boolean(s.defer),
      has_source_map_hint: hasMapHint,
    });
  }

  // 3. Frameworks & bundler (DOM/attribute/script signals — safe in isolated world)
  const frameworks = [];
  const seenFw = new Set();
  const addFw = (name, version, signal) => {
    if (seenFw.has(name)) return;
    seenFw.add(name);
    frameworks.push({ name, version: version || null, signal });
  };

  if (document.getElementById("__next") || document.getElementById("__NEXT_DATA__")) {
    addFw("Next.js", null, "#__next / #__NEXT_DATA__");
    addFw("React", null, "Next.js root");
  }
  if (document.querySelector("[data-reactroot], [data-reactid]")) {
    addFw("React", null, "[data-reactroot]");
  }
  const ngEl = document.querySelector("[ng-version]");
  if (ngEl) {
    addFw("Angular", ngEl.getAttribute("ng-version"), "[ng-version]");
  }
  if (document.getElementById("__nuxt") || document.querySelector("[data-v-app]")) {
    if (document.getElementById("__nuxt")) addFw("Nuxt", null, "#__nuxt");
    addFw("Vue", null, "[data-v-app] / #__nuxt");
  }
  if (document.querySelector("[data-svelte-h], [class*='svelte-']")) {
    addFw("Svelte", null, "svelte class/attr");
  }
  const astroEl = document.querySelector("astro-island, meta[name='generator'][content*='Astro']");
  if (astroEl) {
    const ver =
      astroEl.tagName === "META"
        ? (astroEl.getAttribute("content") || "").replace(/^Astro\s*/i, "") || null
        : null;
    addFw("Astro", ver, "astro-island / generator");
  }
  const gen = document.querySelector("meta[name='generator']");
  if (gen) {
    const content = (gen.getAttribute("content") || "").trim();
    if (content) addFw(content.split(/\s+/)[0], content, "meta[name=generator]");
  }
  for (const s of scripts) {
    if (!s.src) continue;
    const low = s.src.toLowerCase();
    if (low.includes("react")) addFw("React", null, "script src");
    if (low.includes("vue")) addFw("Vue", null, "script src");
    if (low.includes("jquery")) {
      const m = s.src.match(/jquery[.-](\d+\.\d+(?:\.\d+)?)/i);
      addFw("jQuery", m ? m[1] : null, "script src");
    }
  }

  let bundler = null;
  for (const s of scripts) {
    if (!s.src) continue;
    const low = s.src.toLowerCase();
    if (low.includes("/@vite/client") || low.includes("/@react-refresh")) {
      bundler = "vite";
      break;
    }
    if (low.includes("webpack")) {
      bundler = "webpack";
      break;
    }
    if (low.includes("/_next/static/")) {
      bundler = "next/webpack-or-turbopack";
      break;
    }
  }
  if (!bundler && document.querySelector("link[rel='modulepreload']")) {
    bundler = "esm-bundler";
  }

  // 4. Web Vitals (Navigation Timing + Paint + LCP + CLS if buffered)
  const vitals = {
    ttfb_ms: null,
    fcp_ms: null,
    lcp_ms: null,
    cls: null,
    dom_content_loaded_ms: null,
    load_ms: null,
  };
  if (window.performance && typeof performance.getEntriesByType === "function") {
    const navs = performance.getEntriesByType("navigation");
    if (navs && navs.length > 0) {
      const n = navs[0];
      if (Number.isFinite(n.responseStart) && n.responseStart >= 0) {
        vitals.ttfb_ms = Math.round(n.responseStart);
      }
      if (Number.isFinite(n.domContentLoadedEventEnd) && n.domContentLoadedEventEnd > 0) {
        vitals.dom_content_loaded_ms = Math.round(n.domContentLoadedEventEnd);
      }
      if (Number.isFinite(n.loadEventEnd) && n.loadEventEnd > 0) {
        vitals.load_ms = Math.round(n.loadEventEnd);
      }
    }
    const paints = performance.getEntriesByType("paint") || [];
    for (const p of paints) {
      if (p.name === "first-contentful-paint" && Number.isFinite(p.startTime)) {
        vitals.fcp_ms = Math.round(p.startTime);
      }
    }
    try {
      const lcps = performance.getEntriesByType("largest-contentful-paint") || [];
      if (lcps.length > 0) {
        const last = lcps[lcps.length - 1];
        if (Number.isFinite(last.startTime)) vitals.lcp_ms = Math.round(last.startTime);
      }
    } catch (_) {}
    try {
      const shifts = performance.getEntriesByType("layout-shift") || [];
      if (shifts.length > 0) {
        let totalCls = 0;
        for (const sh of shifts) {
          if (!sh.hadRecentInput && Number.isFinite(sh.value)) totalCls += sh.value;
        }
        vitals.cls = Math.round(totalCls * 10000) / 10000;
      }
    } catch (_) {}
  }

  return JSON.stringify({
    url: String(document.URL || ""),
    title: String(document.title || ""),
    ready_state: String(document.readyState || ""),
    frames,
    frameworks,
    bundler,
    scripts,
    source_maps: {
      inline_hints: inlineHints,
      scripts_scanned: scripts.length,
      detected: sourceMaps,
    },
    web_vitals: vitals,
  });
})()
