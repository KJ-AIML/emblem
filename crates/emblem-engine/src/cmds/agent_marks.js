/**
 * Isolated-world bounding-rect collector for host-drawn screenshot marks
 * (`page.screenshot { marks, ref_id }`, ADR-009 Slice 1f).
 *
 * Runs in `WKContentWorld` "Emblem" (macOS) or CDP isolated world.
 * READ-ONLY: never mutates the DOM or styles; returns viewport coordinates so
 * Rust renders boxes and ref labels directly onto the PNG image bytes.
 */
(function (opts) {
  "use strict";

  const wantMarks = Boolean(opts && opts.marks);
  const refId = opts && typeof opts.refId === "string" && opts.refId.length > 0 ? opts.refId : null;
  const maxMarks = 200;

  const vw = window.innerWidth || document.documentElement.clientWidth || 0;
  const vh = window.innerHeight || document.documentElement.clientHeight || 0;

  const state = globalThis.__emblemAgent;
  if (!state || state.doc !== document || !state.refToEl) {
    if (refId) {
      return JSON.stringify({ error: "stale-ref: take a new snapshot" });
    }
    return JSON.stringify({
      viewport_width: vw,
      viewport_height: vh,
      marks: [],
      target: null,
    });
  }

  function visibleRect(el) {
    if (!el || !el.isConnected || typeof el.getBoundingClientRect !== "function") return null;
    try {
      const cs = window.getComputedStyle(el);
      if (cs && (cs.display === "none" || cs.visibility === "hidden")) return null;
    } catch (_) {}
    const r = el.getBoundingClientRect();
    if (!r || r.width <= 0 || r.height <= 0) return null;
    if (r.right <= 0 || r.bottom <= 0 || r.left >= vw || r.top >= vh) return null;
    return { x: r.left, y: r.top, width: r.width, height: r.height };
  }

  let target = null;
  if (refId) {
    const el = state.refToEl.get(refId);
    if (!el || !el.isConnected) {
      state.refToEl.delete(refId);
      return JSON.stringify({ error: "stale-ref: take a new snapshot" });
    }
    try {
      if (typeof el.scrollIntoView === "function") {
        el.scrollIntoView({ block: "nearest", inline: "nearest", behavior: "instant" });
      }
    } catch (_) {}
    const r = visibleRect(el);
    if (!r) {
      return JSON.stringify({ error: "target-not-visible: element has no visible area" });
    }
    target = { ref_id: refId, x: r.x, y: r.y, width: r.width, height: r.height };
  }

  const marks = [];
  if (wantMarks) {
    for (const [id, el] of state.refToEl.entries()) {
      if (marks.length >= maxMarks) break;
      const r = visibleRect(el);
      if (!r) continue;
      marks.push({ ref_id: id, x: r.x, y: r.y, width: r.width, height: r.height });
    }
  }

  return JSON.stringify({
    viewport_width: vw,
    viewport_height: vh,
    marks: marks,
    target: target,
  });
})
