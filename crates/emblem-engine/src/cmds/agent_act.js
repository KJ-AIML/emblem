/**
 * Isolated-world JS action dispatcher for `agent.act` (ADR-009 Slice 1c).
 *
 * Runs in `WKContentWorld` "Emblem" (macOS) or CDP isolated world. Always sets
 * `is_trusted: false` because synthetic DOM events are untrusted; trusted native
 * input is investigated in Slice 1d. Never echoes secret field values (password,
 * one-time-code, cc-number, cc-csc, cc-exp*) in the summary line.
 */
(function (opts) {
  "use strict";

  const refId = opts && typeof opts.refId === "string" ? opts.refId : "";
  const action = opts && typeof opts.action === "string" ? opts.action : "";
  const value = opts && typeof opts.value === "string" ? opts.value : null;
  const keys = opts && typeof opts.keys === "string" ? opts.keys : null;
  const wantChecked = opts && typeof opts.checked === "boolean" ? opts.checked : null;
  const locateOnly = Boolean(opts && opts.locateOnly);

  const state = globalThis.__emblemAgent;
  if (!state || state.doc !== document || !state.refToEl) {
    return JSON.stringify({ error: "stale-ref: take a new snapshot" });
  }
  const el = state.refToEl.get(refId);
  if (!el || !el.isConnected) {
    state.refToEl.delete(refId);
    return JSON.stringify({ error: "stale-ref: take a new snapshot" });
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

  function describeEl(node) {
    const cached = state.elToRef && state.elToRef.get(node);
    const role = cached ? cached.role : node.tagName.toLowerCase();
    const name = cached && cached.name ? ' "' + cached.name + '"' : "";
    return role + name + " [ref=" + refId + "]";
  }

  try {
    if (typeof el.scrollIntoView === "function") {
      el.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
  } catch (_) {}

  const urlBefore = String(location.href || "");

  if (locateOnly) {
    if (action === "press" && (!keys || keys.length === 0)) {
      return JSON.stringify({ error: "invalid-action: press requires keys" });
    }
    try {
      if (typeof el.scrollIntoView === "function") {
        el.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
      }
    } catch (_) {}
    const rect = el.getBoundingClientRect ? el.getBoundingClientRect() : null;
    if (!rect || rect.width <= 0 || rect.height <= 0) {
      return JSON.stringify({ fallback: true });
    }
    const cx = rect.left + rect.width / 2;
    const cy = rect.top + rect.height / 2;
    if (action === "click" || action === "dblclick" || action === "hover") {
      let hit = typeof document.elementFromPoint === "function" ? document.elementFromPoint(cx, cy) : null;
      let depth = 0;
      while (hit && hit.shadowRoot && typeof hit.shadowRoot.elementFromPoint === "function" && depth < 16) {
        const inner = hit.shadowRoot.elementFromPoint(cx, cy);
        if (!inner || inner === hit) break;
        hit = inner;
        depth += 1;
      }
      if (!hit) {
        return JSON.stringify({ fallback: true });
      }
      const isLabelForTarget = hit.tagName === "LABEL" && hit.control === el;
      if (hit !== el && !el.contains(hit) && !isLabelForTarget) {
        const cached = state.elToRef && state.elToRef.get(hit);
        let desc = "";
        if (cached) {
          desc = cached.role + (cached.name ? ' "' + cached.name + '"' : "");
        } else {
          const tag = String(hit.tagName || "element").toLowerCase();
          const id = hit.id ? "#" + hit.id : "";
          const role = hit.getAttribute ? (hit.getAttribute("role") || "") : "";
          const ariaLabel = hit.getAttribute ? (hit.getAttribute("aria-label") || "") : "";
          if (role && ariaLabel) desc = role + ' "' + ariaLabel + '"';
          else if (role) desc = role + " (" + tag + id + ")";
          else desc = tag + id;
        }
        return JSON.stringify({ error: "obscured: " + desc });
      }
    }
    let locateSummary = "";
    if (action === "click") {
      locateSummary = "clicked " + describeEl(el);
    } else if (action === "dblclick") {
      locateSummary = "double-clicked " + describeEl(el);
    } else if (action === "hover") {
      locateSummary = "hovered " + describeEl(el);
    } else if (action === "press") {
      try {
        if (typeof el.focus === "function") el.focus({ preventScroll: true });
      } catch (_) {}
      locateSummary = "pressed " + keys + " on " + describeEl(el);
    } else {
      return JSON.stringify({ fallback: true });
    }
    return JSON.stringify({
      ok: true,
      x: cx,
      y: cy,
      summary: locateSummary,
      url_before: urlBefore,
    });
  }

  function mouseOpts() {
    const rect = el.getBoundingClientRect ? el.getBoundingClientRect() : { left: 0, top: 0, width: 0, height: 0 };
    return {
      bubbles: true,
      cancelable: true,
      composed: true,
      view: window,
      clientX: rect.left + rect.width / 2,
      clientY: rect.top + rect.height / 2,
      button: 0,
      buttons: 1,
    };
  }

  function fireClick() {
    if (typeof el.focus === "function") el.focus();
    const mo = mouseOpts();
    try { el.dispatchEvent(new PointerEvent("pointerdown", mo)); } catch (_) {}
    el.dispatchEvent(new MouseEvent("mousedown", mo));
    try { el.dispatchEvent(new PointerEvent("pointerup", mo)); } catch (_) {}
    el.dispatchEvent(new MouseEvent("mouseup", mo));
    if (typeof el.click === "function") {
      el.click();
    } else {
      el.dispatchEvent(new MouseEvent("click", mo));
    }
  }

  function setNativeValue(node, text) {
    const proto =
      node.tagName === "TEXTAREA"
        ? window.HTMLTextAreaElement && window.HTMLTextAreaElement.prototype
        : window.HTMLInputElement && window.HTMLInputElement.prototype;
    const desc = proto ? Object.getOwnPropertyDescriptor(proto, "value") : null;
    if (desc && typeof desc.set === "function") {
      desc.set.call(node, text);
    } else {
      node.value = text;
    }
  }

  function parseChord(spec) {
    const parts = String(spec || "").split("+").filter(Boolean);
    const mods = { altKey: false, ctrlKey: false, metaKey: false, shiftKey: false };
    let key = parts.length > 0 ? parts[parts.length - 1] : "";
    for (let i = 0; i < parts.length - 1; i++) {
      const m = parts[i].toLowerCase();
      if (m === "alt" || m === "option") mods.altKey = true;
      else if (m === "control" || m === "ctrl") mods.ctrlKey = true;
      else if (m === "meta" || m === "cmd" || m === "command") mods.metaKey = true;
      else if (m === "shift") mods.shiftKey = true;
    }
    return { key, mods };
  }

  let summary = "";

  try {
    switch (action) {
      case "click": {
        fireClick();
        summary = "clicked " + describeEl(el);
        break;
      }
      case "dblclick": {
        fireClick();
        fireClick();
        el.dispatchEvent(new MouseEvent("dblclick", mouseOpts()));
        summary = "double-clicked " + describeEl(el);
        break;
      }
      case "hover": {
        const mo = mouseOpts();
        try { el.dispatchEvent(new PointerEvent("pointerover", mo)); } catch (_) {}
        el.dispatchEvent(new MouseEvent("mouseover", mo));
        try { el.dispatchEvent(new PointerEvent("pointerenter", Object.assign({}, mo, { bubbles: false }))); } catch (_) {}
        el.dispatchEvent(new MouseEvent("mouseenter", Object.assign({}, mo, { bubbles: false })));
        el.dispatchEvent(new MouseEvent("mousemove", mo));
        summary = "hovered " + describeEl(el);
        break;
      }
      case "focus": {
        if (typeof el.focus === "function") el.focus();
        summary = "focused " + describeEl(el);
        break;
      }
      case "fill": {
        if (value === null) {
          return JSON.stringify({ error: "fill requires value" });
        }
        if (typeof el.focus === "function") el.focus();
        if (el.tagName === "INPUT" || el.tagName === "TEXTAREA") {
          setNativeValue(el, value);
        } else if (el.isContentEditable) {
          el.textContent = value;
        } else {
          return JSON.stringify({ error: "element is not fillable" });
        }
        try {
          el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, data: value, inputType: "insertText" }));
        } catch (_) {
          el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
        }
        el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
        const shown = isSecretField(el) ? "•••" : value;
        summary = "filled " + describeEl(el) + " with " + JSON.stringify(shown);
        break;
      }
      case "select": {
        if (value === null) {
          return JSON.stringify({ error: "select requires value" });
        }
        if (el.tagName === "SELECT") {
          const want = value.trim();
          let matched = null;
          for (const opt of el.options) {
            if (opt.value === want || (opt.textContent || "").trim() === want) {
              matched = opt;
              break;
            }
          }
          if (!matched) {
            return JSON.stringify({ error: "option not found: " + want });
          }
          matched.selected = true;
          el.value = matched.value;
          el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
          el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
          summary = "selected " + JSON.stringify((matched.textContent || matched.value).trim()) + " in " + describeEl(el);
        } else {
          // ARIA combobox / listbox: match role=option inside controls or subtree.
          const root = el.getRootNode ? el.getRootNode() : document;
          const listId = el.getAttribute("aria-controls") || el.getAttribute("aria-owns");
          const container = listId && root && typeof root.getElementById === "function"
            ? root.getElementById(listId)
            : el;
          const opts = container ? Array.from(container.querySelectorAll('[role="option"]')) : [];
          const want = value.trim();
          const matched = opts.find(
            (o) => (o.textContent || "").trim() === want || o.getAttribute("data-value") === want
          );
          if (matched) {
            matched.click();
            summary = "selected " + JSON.stringify(want) + " in " + describeEl(el);
          } else {
            return JSON.stringify({ error: "option not found: " + want });
          }
        }
        break;
      }
      case "check": {
        const target = wantChecked === null ? true : wantChecked;
        const isNative =
          el.tagName === "INPUT" &&
          ((el.getAttribute("type") || "").toLowerCase() === "checkbox" ||
            (el.getAttribute("type") || "").toLowerCase() === "radio");
        if (isNative) {
          if (el.checked !== target) {
            fireClick();
          }
          summary = (el.checked ? "checked " : "unchecked ") + describeEl(el);
        } else {
          const cur = el.getAttribute("aria-checked") === "true";
          if (cur !== target) {
            fireClick();
          }
          summary = (target ? "checked " : "unchecked ") + describeEl(el);
        }
        break;
      }
      case "press": {
        if (!keys) {
          return JSON.stringify({ error: "press requires keys" });
        }
        if (typeof el.focus === "function") el.focus();
        const { key, mods } = parseChord(keys);
        const evOpts = Object.assign(
          { key, bubbles: true, cancelable: true, composed: true },
          mods
        );
        el.dispatchEvent(new KeyboardEvent("keydown", evOpts));
        if (key.length === 1 || key === "Enter") {
          el.dispatchEvent(new KeyboardEvent("keypress", evOpts));
        }
        el.dispatchEvent(new KeyboardEvent("keyup", evOpts));
        summary = "pressed " + JSON.stringify(keys) + " on " + describeEl(el);
        break;
      }
      case "scroll": {
        const dir = (value || "down").trim().toLowerCase();
        const scrollable = el.scrollHeight > el.clientHeight || el.scrollWidth > el.clientWidth;
        const target = scrollable ? el : window;
        if (dir === "top") {
          if (target === window) window.scrollTo(0, 0);
          else el.scrollTop = 0;
        } else if (dir === "bottom") {
          if (target === window) window.scrollTo(0, document.documentElement.scrollHeight);
          else el.scrollTop = el.scrollHeight;
        } else if (dir === "up") {
          target.scrollBy(0, -400);
        } else if (dir === "down") {
          target.scrollBy(0, 400);
        } else if (dir.includes(",")) {
          const [dxStr, dyStr] = dir.split(",");
          const dx = parseInt(dxStr, 10) || 0;
          const dy = parseInt(dyStr, 10) || 0;
          target.scrollBy(dx, dy);
        } else {
          return JSON.stringify({ error: "invalid scroll direction: " + dir });
        }
        summary = "scrolled " + dir + " on " + describeEl(el);
        break;
      }
      default:
        return JSON.stringify({ error: "unknown action: " + action });
    }
  } catch (e) {
    return JSON.stringify({ error: String(e && e.message ? e.message : e) });
  }

  return JSON.stringify({
    summary,
    is_trusted: false,
    navigated: String(location.href || "") !== urlBefore,
  });
})
