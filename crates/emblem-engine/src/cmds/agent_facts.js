/**
 * Isolated-world element facts for consequential-action confirmation (ADR-010 decision 5, MCP 3e-i).
 *
 * Runs in `WKContentWorld` "Emblem" (macOS) or the CDP isolated world "Emblem" (WebView2), in the
 * frame that holds the refs. For each ref it reads what the element is, never what it holds: the
 * tag, the `type` and `autocomplete` attributes, the address of the form it belongs to, its
 * accessible name or visible text (trimmed, at most 80 characters), whether a person can edit its
 * text in place, and for a link its address and whether it has `download`. It never reads a field's value. It changes nothing in the page.
 *
 * The element a click lands on decides: a ref to something inside a button or a link is read as
 * that button or link, and a label as the control it labels. A text box inside a label is itself.
 */
(function (opts) {
  "use strict";

  const MAX_NAME = 80;
  const MAX_ADDRESS = 4096;
  const refs = Array.isArray(opts && opts.refs) ? opts.refs : [];
  const state = globalThis.__emblemAgent;
  if (!state || state.doc !== document || !state.refToEl) {
    return JSON.stringify({ error: "stale-ref: take a new snapshot" });
  }

  function fold(s) {
    return String(s == null ? "" : s).replace(/\s+/g, " ").trim();
  }

  function cut(s, n) {
    return Array.from(String(s)).slice(0, n).join("");
  }

  function textOf(node) {
    try {
      return fold(node.innerText !== undefined ? node.innerText : node.textContent);
    } catch (_) {
      return "";
    }
  }

  function attr(node, name) {
    return node.getAttribute ? node.getAttribute(name) || "" : "";
  }

  function nameOf(el) {
    const tag = el.tagName;
    const type = attr(el, "type").toLowerCase();
    const by = attr(el, "aria-labelledby");
    if (by) {
      const root = el.getRootNode ? el.getRootNode() : document;
      const find = (id) =>
        root && typeof root.getElementById === "function"
          ? root.getElementById(id)
          : document.getElementById(id);
      const s = fold(by.split(/\s+/).map(find).filter(Boolean).map(textOf).join(" "));
      if (s) return s;
    }
    const aria = fold(attr(el, "aria-label"));
    if (aria) return aria;
    if (tag === "INPUT") {
      if (type === "submit" || type === "button" || type === "reset") {
        const v = fold(attr(el, "value"));
        if (v) return v;
        return type === "submit" ? "Submit" : type === "reset" ? "Reset" : "";
      }
      if (type === "image") {
        return fold(attr(el, "alt")) || "Submit";
      }
    }
    if (el.labels && el.labels.length) {
      const s = fold(Array.from(el.labels).map(textOf).join(" "));
      if (s) return s;
    }
    if (tag !== "INPUT" && tag !== "TEXTAREA" && tag !== "SELECT") {
      const t = textOf(el);
      if (t) return t;
    }
    if (tag === "IMG" || tag === "AREA") {
      const alt = fold(attr(el, "alt"));
      if (alt) return alt;
    }
    return fold(attr(el, "title")) || fold(attr(el, "placeholder"));
  }

  /** The element a click on `el` acts on. */
  function effective(el) {
    let target = el;
    if (typeof el.closest === "function") {
      const outer = el.closest("a[href], area[href], button, input, label");
      if (outer) target = outer;
    }
    if (target.tagName === "LABEL") {
      const ownText = el.isContentEditable || el.tagName === "TEXTAREA" || el.tagName === "SELECT";
      target = ownText ? el : target.control || el;
    }
    return target;
  }

  const facts = [];
  for (const refId of refs) {
    const found = state.refToEl.get(String(refId));
    if (!found || !found.isConnected) {
      return JSON.stringify({ error: "stale-ref: take a new snapshot" });
    }
    const el = effective(found);
    const tag = String(el.tagName || "").toLowerCase();
    const isLink = (tag === "a" || tag === "area") && el.hasAttribute("href");
    let form = null;
    if (el.form) {
      form = cut(String(el.form.action || ""), MAX_ADDRESS);
    }
    facts.push({
      ref: String(refId),
      tag: tag,
      type: attr(el, "type").toLowerCase(),
      autocomplete: attr(el, "autocomplete").toLowerCase(),
      form: form,
      name: cut(nameOf(el), MAX_NAME),
      href: isLink ? cut(String(el.href || ""), MAX_ADDRESS) : null,
      download: isLink && el.hasAttribute("download"),
      editable: Boolean(el.isContentEditable),
    });
  }
  return JSON.stringify({ facts: facts });
})
