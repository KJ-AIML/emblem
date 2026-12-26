/**
 * Isolated-world multi-field form filler for `agent.fillForm` (ADR-009 Slice 1e).
 *
 * Runs in `WKContentWorld` "Emblem" (macOS) or CDP isolated world. Never echoes
 * secret field values (password, one-time-code, cc-number, cc-csc, cc-exp*) in
 * per-field summaries.
 */
(function (opts) {
  "use strict";

  const fields = Array.isArray(opts && opts.fields) ? opts.fields : [];
  const state = globalThis.__emblemAgent;
  if (!state || state.doc !== document || !state.refToEl) {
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

  function describeEl(refId, node) {
    const cached = state.elToRef && state.elToRef.get(node);
    const role = cached ? cached.role : String(node.tagName || "element").toLowerCase();
    const name = cached && cached.name ? ' "' + cached.name + '"' : "";
    return role + name + " [ref=" + refId + "]";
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

  function parseBool(v) {
    const s = String(v).trim().toLowerCase();
    if (s === "true" || s === "1" || s === "yes" || s === "on" || s === "checked") return true;
    if (s === "false" || s === "0" || s === "no" || s === "off" || s === "unchecked") return false;
    return null;
  }

  const results = [];

  for (let i = 0; i < fields.length; i++) {
    const entry = fields[i];
    const refId = entry && typeof entry.ref_id === "string" ? entry.ref_id : "";
    const value = entry && typeof entry.value === "string" ? entry.value : "";
    const el = state.refToEl.get(refId);
    if (!el || !el.isConnected) {
      state.refToEl.delete(refId);
      results.push({
        ref_id: refId,
        ok: false,
        summary: "",
        error: "stale-ref: take a new snapshot",
      });
      continue;
    }

    try {
      const tag = el.tagName;
      const role = (el.getAttribute && (el.getAttribute("role") || "")).toLowerCase();
      const inputType = tag === "INPUT" ? (el.getAttribute("type") || "text").toLowerCase() : "";

      if (tag === "SELECT") {
        let matched = -1;
        for (let j = 0; j < el.options.length; j++) {
          const opt = el.options[j];
          if (opt.value === value || (opt.textContent || "").trim() === value) {
            matched = j;
            break;
          }
        }
        if (matched < 0) {
          results.push({
            ref_id: refId,
            ok: false,
            summary: "",
            error: 'invalid-action: option "' + value + '" not found',
          });
          continue;
        }
        el.selectedIndex = matched;
        el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
        el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
        results.push({
          ref_id: refId,
          ok: true,
          summary: 'selected "' + value + '" in ' + describeEl(refId, el),
          error: null,
        });
      } else if (role === "combobox") {
        const listboxId = el.getAttribute("aria-controls");
        const scope = (listboxId && document.getElementById(listboxId)) || el.parentElement || document;
        const optsList = scope.querySelectorAll('[role="option"]');
        let picked = null;
        for (let j = 0; j < optsList.length; j++) {
          if ((optsList[j].textContent || "").trim() === value) {
            picked = optsList[j];
            break;
          }
        }
        if (!picked) {
          results.push({
            ref_id: refId,
            ok: false,
            summary: "",
            error: 'invalid-action: option "' + value + '" not found',
          });
          continue;
        }
        // Emblem judged the field, not its options: one that is a link, a button or a field is
        // clicked by its own ref, and judged then (`agent_act.js`, `pressedOption`).
        const real = "a[href],area[href],button";
        if (picked.closest(real) || picked.querySelector(real + ",input[type=submit i],input[type=image i]")) {
          results.push({
            ref_id: refId,
            ok: false,
            summary: "",
            error: "invalid-action: that option is a button or a link: click it by its own ref",
          });
          continue;
        }
        for (let j = 0; j < optsList.length; j++) {
          optsList[j].setAttribute("aria-selected", optsList[j] === picked ? "true" : "false");
        }
        if (typeof picked.click === "function") picked.click();
        if ("value" in el && (tag === "INPUT" || tag === "TEXTAREA")) {
          setNativeValue(el, value);
        }
        el.setAttribute("aria-expanded", "false");
        el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
        results.push({
          ref_id: refId,
          ok: true,
          summary: 'selected "' + value + '" in ' + describeEl(refId, el),
          error: null,
        });
      } else if (
        (tag === "INPUT" && (inputType === "checkbox" || inputType === "radio")) ||
        role === "checkbox" ||
        role === "radio" ||
        role === "switch"
      ) {
        const want = parseBool(value);
        if (want === null) {
          results.push({
            ref_id: refId,
            ok: false,
            summary: "",
            error: "invalid-action: boolean value expected for checkbox/radio",
          });
          continue;
        }
        if (tag === "INPUT") {
          if (Boolean(el.checked) !== want) {
            el.checked = want;
            el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
            el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
          }
        } else {
          const cur = el.getAttribute("aria-checked") === "true";
          if (cur !== want && typeof el.click === "function") {
            el.click();
          }
          el.setAttribute("aria-checked", want ? "true" : "false");
        }
        results.push({
          ref_id: refId,
          ok: true,
          summary: (want ? "checked " : "unchecked ") + describeEl(refId, el),
          error: null,
        });
      } else if (tag === "INPUT" || tag === "TEXTAREA") {
        if (typeof el.focus === "function") el.focus();
        setNativeValue(el, value);
        el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
        el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
        const shown = isSecretField(el) ? "•••" : value;
        results.push({
          ref_id: refId,
          ok: true,
          summary: 'filled ' + describeEl(refId, el) + ' with "' + shown + '"',
          error: null,
        });
      } else if (el.isContentEditable) {
        if (typeof el.focus === "function") el.focus();
        el.textContent = value;
        el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
        results.push({
          ref_id: refId,
          ok: true,
          summary: 'filled ' + describeEl(refId, el) + ' with "' + value + '"',
          error: null,
        });
      } else {
        results.push({
          ref_id: refId,
          ok: false,
          summary: "",
          error: "invalid-action: target is not a fillable form control",
        });
      }
    } catch (e) {
      results.push({
        ref_id: refId,
        ok: false,
        summary: "",
        error: "fill-failed: " + String(e && e.message ? e.message : e),
      });
    }
  }

  return JSON.stringify({ results: results });
})
