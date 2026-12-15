/**
 * Isolated-world async wait body for `agent.waitFor` (ADR-009 Slice 1e).
 *
 * Designed to be executed with `callAsyncJavaScript` in `WKContentWorld` "Emblem"
 * (macOS) or CDP `Runtime.evaluate { awaitPromise: true }`.
 * Expects arguments `condition`, `value`, `timeoutMs`.
 */
const started = Date.now();
const cond = typeof condition === "string" ? condition : "";
const targetVal = typeof value === "string" ? value : "";
const limitMs = typeof timeoutMs === "number" && timeoutMs > 0 ? timeoutMs : 5000;

function isRefVisible(refId) {
  const state = globalThis.__emblemAgent;
  if (!state || state.doc !== document || !state.refToEl) return false;
  const el = state.refToEl.get(refId);
  if (!el || !el.isConnected) return false;
  try {
    const cs = window.getComputedStyle(el);
    if (cs && (cs.display === "none" || cs.visibility === "hidden")) return false;
  } catch (_) {}
  const rect = el.getBoundingClientRect ? el.getBoundingClientRect() : null;
  return Boolean(rect && rect.width > 0 && rect.height > 0);
}

let lastResourceCount =
  typeof performance !== "undefined" && typeof performance.getEntriesByType === "function"
    ? performance.getEntriesByType("resource").length
    : 0;
let quietSince = Date.now();

function checkNow() {
  if (cond === "load") {
    return document.readyState === "complete";
  }
  if (cond === "text") {
    const body = document.body;
    if (!body) return false;
    const text = String(body.innerText || body.textContent || "");
    return text.indexOf(targetVal) !== -1;
  }
  if (cond === "ref_visible") {
    return isRefVisible(targetVal);
  }
  if (cond === "ref_gone") {
    return !isRefVisible(targetVal);
  }
  if (cond === "network_idle") {
    if (document.readyState !== "complete") {
      quietSince = Date.now();
      return false;
    }
    const count =
      typeof performance !== "undefined" && typeof performance.getEntriesByType === "function"
        ? performance.getEntriesByType("resource").length
        : lastResourceCount;
    if (count !== lastResourceCount) {
      lastResourceCount = count;
      quietSince = Date.now();
      return false;
    }
    return Date.now() - quietSince >= 500;
  }
  return false;
}

if (checkNow()) {
  return JSON.stringify({ met: true, timed_out: false, elapsed_ms: Date.now() - started });
}

return await new Promise((resolve) => {
  const step = () => {
    const elapsed = Date.now() - started;
    if (checkNow()) {
      resolve(JSON.stringify({ met: true, timed_out: false, elapsed_ms: elapsed }));
      return;
    }
    if (elapsed >= limitMs) {
      resolve(JSON.stringify({ met: false, timed_out: true, elapsed_ms: elapsed }));
      return;
    }
    setTimeout(step, 50);
  };
  setTimeout(step, 50);
});
