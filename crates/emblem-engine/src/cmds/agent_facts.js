/**
 * Isolated-world element facts for consequential-action confirmation (ADR-010 decision 5, MCP 3e-i).
 *
 * Runs in `WKContentWorld` "Emblem" (macOS) or the CDP isolated world "Emblem" (WebView2), in the
 * frame that holds the refs. For each ref it reads what the element is, never what it holds: the
 * tag, the `type` and `autocomplete` attributes, the address of the form it belongs to, its
 * accessible name or visible text (trimmed, at most 80 characters), whether a person can edit its
 * text in place, its `role`, the origin of the page it is in, and for a link its address and whether it has `download`. It never reads a field's value. It changes nothing in the page.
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

  /** The element around `node` as the page draws it: through slots and shadow roots. */
  function outside(node) {
    return node.assignedSlot || node.parentNode || node.host || null;
  }

  /** The nearest element from `el` outwards that `selector` matches, as the page draws it. */
  function closestDrawn(el, selector) {
    for (let node = el; node; node = outside(node)) {
      if (node.matches && node.matches(selector)) return node;
    }
    return null;
  }

  /** The web component whose shadow tree `el` is in, or null. */
  function hostOf(el) {
    const root = el.getRootNode ? el.getRootNode() : null;
    return (root && root.host) || null;
  }

  /**
   * `nameOf`, and for a control in a web component also the words the page puts in its slots, or
   * else the component's own name: `<x-button>Delete</x-button>` draws a button with no text.
   */
  function drawnName(el) {
    const host = hostOf(el);
    if (!host) return nameOf(el);
    const slots = el.querySelectorAll ? Array.from(el.querySelectorAll("slot")) : [];
    const slotted = slots
      .flatMap((s) => s.assignedNodes({ flatten: true }))
      .map((n) => (n.nodeType === 3 ? fold(n.data) : textOf(n)));
    const words = [nameOf(el)].concat(slotted).filter(Boolean);
    return words.length ? fold(Array.from(new Set(words)).join(" ")) : nameOf(host);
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
    const outer = closestDrawn(el, "a[href], area[href], button, input, label");
    if (outer) target = outer;
    if (target.tagName === "LABEL") {
      const ownText = el.isContentEditable || el.tagName === "TEXTAREA" || el.tagName === "SELECT";
      target = ownText ? el : target.control || el;
    }
    return target;
  }

  /**
   * The address of the form `el` belongs to, or null. A button in a web component's shadow tree has
   * no `form` of its own, but the component submits the form around it: that one counts.
   */
  function formOf(el) {
    if (el.form) return String(el.form.action || "");
    for (let node = el, depth = 0; depth < 16; depth += 1) {
      const root = node.getRootNode ? node.getRootNode() : null;
      node = root && root.host;
      if (!node) return null;
      const form = node.closest("form");
      if (form) return String(form.action || "");
    }
    return null;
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
    // A form-associated custom element (`<x-button type=submit>`) has its form around it.
    const custom = tag.includes("-") && !el.form ? el.closest("form") : null;
    const form = custom ? String(custom.action || "") : formOf(el);
    // `<x-button type=submit>` draws a plain button and submits by itself.
    const host = hostOf(el);
    const hostSubmits = tag === "button" && host && attr(host, "type").toLowerCase() === "submit";
    facts.push({
      ref: String(refId),
      tag: tag,
      type: hostSubmits ? "submit" : attr(el, "type").toLowerCase(),
      autocomplete: attr(el, "autocomplete").toLowerCase(),
      form: form === null ? null : cut(form, MAX_ADDRESS),
      name: cut(drawnName(el), MAX_NAME),
      href: isLink ? cut(String(el.href || ""), MAX_ADDRESS) : null,
      download: isLink && el.hasAttribute("download"),
      editable: Boolean(el.isContentEditable),
      role: attr(el, "role").trim().toLowerCase(),
      origin: String(globalThis.origin || ""),
    });
  }
  return JSON.stringify({ facts: facts });
})
