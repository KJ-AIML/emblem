/**
 * Isolated-world ref search for `agent.findRefs` (ADR-009 Slice 1e).
 *
 * Searches the refs of the map just made of the page (`agent_snapshot.js`, `state.current`)
 * by case-insensitive substring over role, accessible name, or non-secret text/value.
 * Never matches against or echoes secret field plaintext (password, one-time-code,
 * cc-number, cc-csc, cc-exp*).
 */
(function (opts) {
  "use strict";

  const query = opts && typeof opts.query === "string" ? opts.query.trim().toLowerCase() : "";
  const maxResults =
    opts && typeof opts.maxResults === "number" && opts.maxResults > 0
      ? Math.min(opts.maxResults, 100)
      : 20;

  const state = globalThis.__emblemAgent;
  if (!state || state.doc !== document || !state.refToEl || !state.current) {
    return JSON.stringify({ matches: [], count: 0, truncated: false });
  }

  function isSecretField(node) {
    if (!node || node.tagName !== "INPUT") return false;
    const type = (node.getAttribute("type") || "").toLowerCase();
    if (type === "password") return true;
    const ac = (node.getAttribute("autocomplete") || "").toLowerCase();
    if (ac) {
      for (const tok of ac.trim().split(/\s+/)) {
        if (
          tok === "one-time-code" ||
          tok === "cc-number" ||
          tok === "cc-csc" ||
          tok.startsWith("cc-exp")
        ) {
          return true;
        }
      }
    }
    return false;
  }

  const matches = [];
  let count = 0;

  for (const refId of state.current) {
    const el = state.refToEl.get(refId);
    if (!el || !el.isConnected) continue;
    const cached = state.elToRef && state.elToRef.get(el);
    const role = cached ? String(cached.role || "") : String(el.tagName || "").toLowerCase();
    const name = cached ? String(cached.name || "") : "";
    const secret = isSecretField(el);
    let val = null;
    if (el.tagName === "INPUT" || el.tagName === "TEXTAREA") {
      if (secret) {
        val = "•••";
      } else if (typeof el.value === "string" && el.value.length > 0) {
        val = el.value.slice(0, 120);
      }
    } else if (el.tagName === "SELECT" && el.selectedIndex >= 0 && el.options[el.selectedIndex]) {
      val = (el.options[el.selectedIndex].textContent || "").trim().slice(0, 120);
    }

    const hayRole = role.toLowerCase();
    const hayName = name.toLowerCase();
    const hayVal = !secret && val ? val.toLowerCase() : "";
    const hayText =
      !secret && el.tagName !== "INPUT" && el.tagName !== "TEXTAREA"
        ? String(el.textContent || "").trim().slice(0, 200).toLowerCase()
        : "";

    if (
      hayRole.indexOf(query) !== -1 ||
      hayName.indexOf(query) !== -1 ||
      hayVal.indexOf(query) !== -1 ||
      hayText.indexOf(query) !== -1
    ) {
      count += 1;
      if (matches.length < maxResults) {
        matches.push({
          ref_id: refId,
          role: role,
          name: name,
          value: val,
        });
      }
    }
  }

  return JSON.stringify({
    matches: matches,
    count: count,
    truncated: count > matches.length,
  });
})
