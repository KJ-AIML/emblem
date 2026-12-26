/**
 * Copyright (c) Microsoft Corporation.
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 * http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 *
 * Adapted from Playwright's injected ARIA snapshot and role/accessible-name
 * utilities (`packages/injected/src/ariaSnapshot.ts`, `roleUtils.ts`) for
 * Emblem's isolated script world (ADR-009).
 */
(function (opts) {
  "use strict";

  const mode = opts && opts.mode === "full" ? "full" : "interactive";
  const refFilter = opts && typeof opts.refId === "string" && opts.refId.length > 0 ? opts.refId : null;
  const maxChars = opts && typeof opts.maxChars === "number" && opts.maxChars > 0 ? opts.maxChars : 20000;
  const refPrefix = opts && typeof opts.refPrefix === "string" ? opts.refPrefix : "";

  // Per-document isolated-world state. Invisible to the page's main world.
  let state = globalThis.__emblemAgent;
  if (!state || state.doc !== document) {
    state = {
      doc: document,
      // `agent.findRefs` starts a page nobody has seen a snapshot of at a number of its own: its
      // answer names a few elements only, so a ref kept from the page before must stay stale.
      nextRef: opts && opts.farRefs === true ? 1001 + Math.floor(Math.random() * 8000) : 1,
      snapSeq: 0,
      elToRef: new WeakMap(),
      refToEl: new Map(),
    };
    globalThis.__emblemAgent = state;
  }
  // The refs this pass gives: `refToEl` also keeps those of elements that are hidden now, and the
  // ones an element had under another name.
  state.current = new Set();

  // Prune disconnected elements from refToEl so stale refs are caught immediately.
  for (const [refKey, el] of state.refToEl.entries()) {
    if (!el || !el.isConnected) {
      state.refToEl.delete(refKey);
    }
  }

  const VALID_ROLES = new Set([
    "alert", "alertdialog", "application", "article", "banner", "blockquote", "button",
    "caption", "cell", "checkbox", "code", "columnheader", "combobox", "complementary",
    "contentinfo", "definition", "deletion", "dialog", "directory", "document", "emphasis",
    "feed", "figure", "form", "generic", "grid", "gridcell", "group", "heading", "img",
    "insertion", "link", "list", "listbox", "listitem", "log", "main", "mark", "marquee",
    "math", "menu", "menubar", "menuitem", "menuitemcheckbox", "menuitemradio", "meter",
    "navigation", "none", "note", "option", "paragraph", "presentation", "progressbar",
    "radio", "radiogroup", "region", "row", "rowgroup", "rowheader", "scrollbar", "search",
    "searchbox", "separator", "slider", "spinbutton", "status", "strong", "subscript",
    "superscript", "switch", "tab", "table", "tablist", "tabpanel", "term", "textbox",
    "time", "timer", "toolbar", "tooltip", "tree", "treegrid", "treeitem"
  ]);

  const INTERACTIVE_ROLES = new Set([
    "button", "checkbox", "combobox", "gridcell", "link", "listbox", "menuitem",
    "menuitemcheckbox", "menuitemradio", "option", "radio", "searchbox", "slider",
    "spinbutton", "switch", "tab", "textbox", "treeitem"
  ]);

  const NAME_FROM_CONTENT_ROLES = new Set([
    "button", "cell", "checkbox", "columnheader", "gridcell", "heading", "link",
    "menuitem", "menuitemcheckbox", "menuitemradio", "option", "radio", "row",
    "rowheader", "switch", "tab", "tooltip", "treeitem"
  ]);

  const LANDMARK_OR_STRUCTURAL_ROLES = new Set([
    "alert", "alertdialog", "article", "banner", "complementary", "contentinfo",
    "dialog", "form", "group", "heading", "iframe", "img", "list", "listitem",
    "main", "menu", "menubar", "navigation", "radiogroup", "region", "row",
    "rowgroup", "search", "status", "table", "tablist", "tabpanel", "toolbar",
    "tree", "treegrid"
  ]);

  const SKIP_TAGS = new Set([
    "SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "HEAD", "META", "LINK", "TITLE"
  ]);

  function normalizeSpace(s) {
    if (!s) return "";
    return String(s).replace(/\s+/g, " ").trim();
  }

  function isElementVisible(el) {
    if (!el || el.nodeType !== 1) return false;
    if (SKIP_TAGS.has(el.tagName)) return false;
    if (el.hidden) return false;
    if (el.hasAttribute("inert")) return false;
    const ariaHidden = el.getAttribute("aria-hidden");
    if (ariaHidden && ariaHidden.toLowerCase() === "true") return false;
    let style;
    try {
      style = window.getComputedStyle(el);
    } catch (_) {
      style = null;
    }
    if (style) {
      if (style.display === "none") return false;
      if (style.visibility === "hidden" || style.visibility === "collapse") return false;
    }
    return true;
  }

  function isFocusable(el) {
    if (!el || el.nodeType !== 1) return false;
    if (el.disabled) return false;
    const tabIndexAttr = el.getAttribute("tabindex");
    if (tabIndexAttr !== null) {
      const n = parseInt(tabIndexAttr, 10);
      if (!Number.isNaN(n) && n >= 0) return true;
    }
    if (el.isContentEditable) return true;
    const tag = el.tagName;
    if (tag === "BUTTON" || tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return true;
    if ((tag === "A" || tag === "AREA") && el.hasAttribute("href")) return true;
    if (tag === "SUMMARY") return true;
    return false;
  }

  function getExplicitRole(el) {
    const raw = el.getAttribute("role");
    if (!raw) return null;
    const tokens = raw.trim().toLowerCase().split(/\s+/);
    for (const tok of tokens) {
      if (VALID_ROLES.has(tok)) {
        if ((tok === "presentation" || tok === "none") && (isFocusable(el) || el.hasAttribute("aria-label") || el.hasAttribute("aria-labelledby"))) {
          return null;
        }
        return tok;
      }
    }
    return null;
  }

  function hasSectioningAncestor(el) {
    let p = el.parentElement;
    while (p) {
      const t = p.tagName;
      if (t === "ARTICLE" || t === "ASIDE" || t === "MAIN" || t === "NAV" || t === "SECTION") {
        return true;
      }
      p = p.parentElement;
    }
    return false;
  }

  function getImplicitRole(el) {
    const tag = el.tagName;
    switch (tag) {
      case "A":
      case "AREA":
        return el.hasAttribute("href") ? "link" : null;
      case "ARTICLE":
        return "article";
      case "ASIDE":
        return "complementary";
      case "BUTTON":
      case "SUMMARY":
        return "button";
      case "DIALOG":
        return "dialog";
      case "FORM":
        return (el.hasAttribute("aria-label") || el.hasAttribute("aria-labelledby") || el.hasAttribute("name")) ? "form" : null;
      case "FOOTER":
        return hasSectioningAncestor(el) ? null : "contentinfo";
      case "H1":
      case "H2":
      case "H3":
      case "H4":
      case "H5":
      case "H6":
        return "heading";
      case "HEADER":
        return hasSectioningAncestor(el) ? null : "banner";
      case "HR":
        return "separator";
      case "IFRAME":
        return "iframe";
      case "IMG": {
        const alt = el.getAttribute("alt");
        if (alt === "" && !el.hasAttribute("aria-label") && !el.hasAttribute("aria-labelledby")) {
          return "none";
        }
        return "img";
      }
      case "INPUT": {
        const type = (el.getAttribute("type") || "text").toLowerCase();
        if (type === "hidden") return "none";
        if (type === "button" || type === "image" || type === "reset" || type === "submit") return "button";
        if (type === "checkbox") return "checkbox";
        if (type === "radio") return "radio";
        if (type === "range") return "slider";
        if (type === "number") return "spinbutton";
        if (el.hasAttribute("list")) return "combobox";
        if (type === "search") return "searchbox";
        return "textbox";
      }
      case "LI":
        return "listitem";
      case "MAIN":
        return "main";
      case "MENU":
      case "OL":
      case "UL":
        return "list";
      case "METER":
        return "meter";
      case "NAV":
        return "navigation";
      case "OPTGROUP":
        return "group";
      case "OPTION":
        return "option";
      case "PROGRESS":
        return "progressbar";
      case "SECTION":
        return (el.hasAttribute("aria-label") || el.hasAttribute("aria-labelledby")) ? "region" : null;
      case "SELECT":
        return (el.multiple || (el.size && el.size > 1)) ? "listbox" : "combobox";
      case "TABLE":
        return "table";
      case "TBODY":
      case "TFOOT":
      case "THEAD":
        return "rowgroup";
      case "TD":
        return "cell";
      case "TEXTAREA":
        return "textbox";
      case "TH": {
        const scope = (el.getAttribute("scope") || "").toLowerCase();
        return scope === "row" ? "rowheader" : "columnheader";
      }
      case "TR":
        return "row";
      case "FIELDSET":
        return "group";
      default:
        return null;
    }
  }

  function getRole(el) {
    const explicit = getExplicitRole(el);
    if (explicit) return explicit;
    return getImplicitRole(el);
  }

  function textFromNode(node, visited, allowHidden) {
    if (!node) return "";
    if (node.nodeType === 3) {
      return node.nodeValue || "";
    }
    if (node.nodeType !== 1) return "";
    if (visited.has(node)) return "";
    if (!allowHidden && !isElementVisible(node)) return "";
    visited.add(node);

    const ariaLabel = node.getAttribute("aria-label");
    if (ariaLabel && ariaLabel.trim()) return ariaLabel;

    if (node.tagName === "IMG" || (node.tagName === "INPUT" && (node.getAttribute("type") || "").toLowerCase() === "image")) {
      const alt = node.getAttribute("alt");
      if (alt) return alt;
    }

    const parts = [];
    if (node.shadowRoot) {
      for (const child of node.shadowRoot.childNodes) {
        const t = textFromNode(child, visited, allowHidden);
        if (t) parts.push(t);
      }
    }
    for (const child of node.childNodes) {
      const t = textFromNode(child, visited, allowHidden);
      if (t) parts.push(t);
    }
    return parts.join(" ");
  }

  function getAccessibleName(el, role, visited) {
    const seen = visited || new Set();
    if (seen.has(el)) return "";
    seen.add(el);

    // 1. aria-labelledby
    const labelledBy = el.getAttribute("aria-labelledby");
    if (labelledBy) {
      const root = el.getRootNode ? el.getRootNode() : document;
      const parts = [];
      for (const id of labelledBy.trim().split(/\s+/)) {
        if (!id) continue;
        const target = (root && typeof root.getElementById === "function")
          ? root.getElementById(id)
          : document.getElementById(id);
        if (target) {
          const t = normalizeSpace(textFromNode(target, new Set(seen), true));
          if (t) parts.push(t);
        }
      }
      if (parts.length > 0) return normalizeSpace(parts.join(" "));
    }

    // 2. aria-label
    const ariaLabel = el.getAttribute("aria-label");
    if (ariaLabel && ariaLabel.trim()) {
      return normalizeSpace(ariaLabel);
    }

    // 3. Native host-language labelling
    const tag = el.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || tag === "METER" || tag === "PROGRESS") {
      if (el.labels && el.labels.length > 0) {
        const parts = [];
        for (const lbl of el.labels) {
          // Exclude the control itself when wrapped inside <label>.
          const cloneSeen = new Set(seen);
          cloneSeen.add(el);
          const t = normalizeSpace(textFromNode(lbl, cloneSeen, false));
          if (t) parts.push(t);
        }
        if (parts.length > 0) return normalizeSpace(parts.join(" "));
      }
    }

    if (tag === "INPUT") {
      const type = (el.getAttribute("type") || "text").toLowerCase();
      if (type === "button" || type === "submit" || type === "reset") {
        const val = el.getAttribute("value");
        if (val && val.trim()) return normalizeSpace(val);
        if (type === "submit") return "Submit";
        if (type === "reset") return "Reset";
      }
      if (type === "image") {
        const alt = el.getAttribute("alt");
        if (alt && alt.trim()) return normalizeSpace(alt);
        return "Submit";
      }
    }

    if (tag === "IMG" || tag === "AREA") {
      const alt = el.getAttribute("alt");
      if (alt && alt.trim()) return normalizeSpace(alt);
    }

    if (tag === "FIELDSET") {
      const legend = el.querySelector(":scope > legend");
      if (legend) {
        const t = normalizeSpace(textFromNode(legend, new Set(seen), false));
        if (t) return t;
      }
    }

    if (tag === "TABLE") {
      const cap = el.querySelector(":scope > caption");
      if (cap) {
        const t = normalizeSpace(textFromNode(cap, new Set(seen), false));
        if (t) return t;
      }
    }

    if (tag === "IFRAME") {
      const title = el.getAttribute("title");
      if (title && title.trim()) return normalizeSpace(title);
    }

    // 4. Name from content for roles that allow it
    if (role && NAME_FROM_CONTENT_ROLES.has(role)) {
      const t = normalizeSpace(textFromNode(el, new Set(), false));
      if (t) return t;
    }

    // 5. Placeholder / title fallback
    if (tag === "INPUT" || tag === "TEXTAREA") {
      const ph = el.getAttribute("placeholder");
      if (ph && ph.trim()) return normalizeSpace(ph);
    }

    const title = el.getAttribute("title");
    if (title && title.trim()) return normalizeSpace(title);

    return "";
  }

  function isSecretField(el) {
    if (!el || el.tagName !== "INPUT") return false;
    const type = (el.getAttribute("type") || "").toLowerCase();
    if (type === "password") return true;
    const ac = (el.getAttribute("autocomplete") || "").toLowerCase();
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

  function assignRef(el, role, name) {
    const cached = state.elToRef.get(el);
    if (cached && cached.role === role && cached.name === name) {
      state.refToEl.set(cached.ref, el);
      state.current.add(cached.ref);
      return cached.ref;
    }
    const ref = refPrefix + "e" + state.nextRef++;
    state.elToRef.set(el, { ref, role, name });
    state.refToEl.set(ref, el);
    state.current.add(ref);
    return ref;
  }

  function getProps(el, role) {
    const props = [];
    if (role === "heading") {
      const ariaLevel = el.getAttribute("aria-level");
      let level = ariaLevel ? parseInt(ariaLevel, 10) : NaN;
      if (Number.isNaN(level) && /^H[1-6]$/.test(el.tagName)) {
        level = parseInt(el.tagName.charAt(1), 10);
      }
      if (!Number.isNaN(level) && level >= 1 && level <= 6) {
        props.push("level=" + level);
      }
    }
    if (role === "checkbox" || role === "radio" || role === "switch" || role === "menuitemcheckbox" || role === "menuitemradio") {
      const ariaChecked = el.getAttribute("aria-checked");
      if (ariaChecked === "mixed") {
        props.push("checked=mixed");
      } else if (ariaChecked === "true" || el.checked === true) {
        props.push("checked");
      }
    }
    if (role === "option" || role === "tab" || role === "treeitem") {
      if (el.selected === true || el.getAttribute("aria-selected") === "true") {
        props.push("selected");
      }
    }
    const ariaExpanded = el.getAttribute("aria-expanded");
    if (ariaExpanded === "true" || ariaExpanded === "false") {
      props.push("expanded=" + ariaExpanded);
    } else if (el.tagName === "DETAILS") {
      props.push("expanded=" + (el.open ? "true" : "false"));
    }
    const ariaPressed = el.getAttribute("aria-pressed");
    if (ariaPressed === "true" || ariaPressed === "mixed") {
      props.push("pressed=" + ariaPressed);
    }
    if (el.disabled === true || el.getAttribute("aria-disabled") === "true") {
      props.push("disabled");
    }
    if (el.required === true || el.getAttribute("aria-required") === "true") {
      props.push("required");
    }
    return props;
  }

  function getValue(el, role) {
    if (isSecretField(el)) {
      return el.value && el.value.length > 0 ? "•••" : "";
    }
    if (el.tagName === "SELECT") {
      if (el.multiple) {
        const selected = Array.from(el.selectedOptions || []).map((o) => normalizeSpace(o.textContent || o.value));
        return selected.filter(Boolean).join(", ");
      }
      const opt = el.selectedOptions && el.selectedOptions[0];
      return opt ? normalizeSpace(opt.textContent || opt.value) : "";
    }
    if (el.tagName === "INPUT" || el.tagName === "TEXTAREA") {
      if (role === "textbox" || role === "searchbox" || role === "combobox" || role === "spinbutton" || role === "slider") {
        return typeof el.value === "string" ? el.value : "";
      }
    }
    if (role === "combobox" || role === "slider" || role === "spinbutton" || role === "progressbar" || role === "meter") {
      const vt = el.getAttribute("aria-valuetext") || el.getAttribute("aria-valuenow");
      if (vt !== null) return normalizeSpace(vt);
    }
    return "";
  }

  function quote(s) {
    return JSON.stringify(String(s));
  }

  let refCount = 0;

  function buildNode(el) {
    if (!isElementVisible(el)) return null;
    const role = getRole(el);
    if (role === "none" || role === "presentation") {
      // Children may still be meaningful.
      return buildChildren(el);
    }

    const interactive = (role !== null && INTERACTIVE_ROLES.has(role)) || (role === null && isFocusable(el));
    const effectiveRole = role || (interactive ? "generic" : null);
    const name = effectiveRole ? getAccessibleName(el, effectiveRole) : "";
    const props = effectiveRole ? getProps(el, effectiveRole) : [];
    const value = effectiveRole ? getValue(el, effectiveRole) : "";

    let ref = null;
    if (interactive) {
      ref = assignRef(el, effectiveRole, name);
      refCount++;
    }

    // For leaf-like name-from-content controls (button, link, option, checkbox, radio),
    // avoid duplicating their inner text as child text nodes.
    const skipTextChildren =
      effectiveRole === "button" ||
      effectiveRole === "link" ||
      effectiveRole === "heading" ||
      effectiveRole === "option" ||
      effectiveRole === "checkbox" ||
      effectiveRole === "radio" ||
      effectiveRole === "switch" ||
      effectiveRole === "tab";

    const children = [];
    const collectFrom = (parent) => {
      for (const child of parent.childNodes) {
        if (child.nodeType === 1) {
          const built = buildNode(child);
          if (Array.isArray(built)) {
            for (const item of built) children.push(item);
          } else if (built) {
            children.push(built);
          }
        } else if (child.nodeType === 3 && !skipTextChildren && mode === "full") {
          const txt = normalizeSpace(child.nodeValue || "");
          if (txt.length > 0) {
            children.push({ kind: "text", text: txt });
          }
        }
      }
    };

    if (el.shadowRoot) collectFrom(el.shadowRoot);
    collectFrom(el);

    if (effectiveRole && (interactive || LANDMARK_OR_STRUCTURAL_ROLES.has(effectiveRole) || mode === "full")) {
      const hasInteractiveDescendant = interactive || children.some((c) => c.hasInteractive);
      if (mode === "interactive" && !interactive && !hasInteractiveDescendant && effectiveRole !== "heading" && effectiveRole !== "alert" && effectiveRole !== "status") {
        return null;
      }
      return {
        kind: "element",
        role: effectiveRole,
        name,
        ref,
        props,
        value,
        hasInteractive: hasInteractiveDescendant,
        children,
      };
    }

    // Transparent container: lift children.
    return children.length > 0 ? children : null;
  }

  function buildChildren(el) {
    const out = [];
    const walk = (parent) => {
      for (const child of parent.childNodes) {
        if (child.nodeType === 1) {
          const built = buildNode(child);
          if (Array.isArray(built)) {
            for (const item of built) out.push(item);
          } else if (built) {
            out.push(built);
          }
        } else if (child.nodeType === 3 && mode === "full") {
          const txt = normalizeSpace(child.nodeValue || "");
          if (txt.length > 0) {
            out.push({ kind: "text", text: txt });
          }
        }
      }
    };
    if (el.shadowRoot) walk(el.shadowRoot);
    walk(el);
    return out;
  }

  let rootEl = document.body || document.documentElement;
  if (refFilter !== null) {
    const found = state.refToEl.get(refFilter);
    if (!found || !found.isConnected) {
      return JSON.stringify({ error: "stale-ref: take a new snapshot" });
    }
    rootEl = found;
  }

  let roots = [];
  if (rootEl) {
    if (refFilter !== null) {
      const built = buildNode(rootEl);
      if (Array.isArray(built)) roots = built;
      else if (built) roots = [built];
    } else {
      roots = buildChildren(rootEl);
    }
  }

  // Render to compact YAML-like lines with maxChars cap.
  const lines = [];
  let charCount = 0;
  let truncated = false;

  function pushLine(line) {
    if (truncated) return;
    const extra = (lines.length > 0 ? 1 : 0) + line.length;
    if (charCount + extra > maxChars) {
      truncated = true;
      return;
    }
    lines.push(line);
    charCount += extra;
  }

  function render(node, depth) {
    if (truncated) return;
    const indent = "  ".repeat(depth);
    if (node.kind === "text") {
      pushLine(indent + "- text: " + quote(node.text));
      return;
    }
    let line = indent + "- " + node.role;
    if (node.name) {
      line += " " + quote(node.name);
    }
    if (node.ref) {
      line += " [ref=" + node.ref + "]";
    }
    for (const p of node.props) {
      line += " [" + p + "]";
    }
    if (node.value) {
      line += " [value=" + quote(node.value) + "]";
    }
    if (node.children && node.children.length > 0) {
      line += ":";
    }
    pushLine(line);
    if (node.children) {
      for (const child of node.children) {
        render(child, depth + 1);
        if (truncated) return;
      }
    }
  }

  for (const r of roots) {
    render(r, 0);
    if (truncated) break;
  }

  if (truncated) {
    lines.push("... [truncated at " + maxChars + " chars; pass ref_id or a higher max_chars to inspect more]");
  }

  state.snapSeq++;
  return JSON.stringify({
    snapshot_id: "s" + state.snapSeq,
    url: String(location.href || ""),
    title: String(document.title || ""),
    mode,
    tree: lines.join("\n"),
    ref_count: refCount,
    truncated,
  });
})
