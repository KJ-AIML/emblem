/**
 * Isolated-world JS action dispatcher for `agent.act` (ADR-009 Slice 1c).
 *
 * Runs in `WKContentWorld` "Emblem" (macOS) or CDP isolated world. Always sets
 * `is_trusted: false` because synthetic DOM events are untrusted; trusted native
 * input is investigated in Slice 1d. Never echoes secret field values (password,
 * one-time-code, cc-number, cc-csc, cc-exp*) in the summary line.
 */
(function (opts, typer) {
  "use strict";

  const refId = opts && typeof opts.refId === "string" ? opts.refId : "";
  const action = opts && typeof opts.action === "string" ? opts.action : "";
  const value = opts && typeof opts.value === "string" ? opts.value : null;
  const keys = opts && typeof opts.keys === "string" ? opts.keys : null;
  const wantChecked = opts && typeof opts.checked === "boolean" ? opts.checked : null;
  const locateOnly = Boolean(opts && opts.locateOnly);

  const state = globalThis.__emblemAgent;
  if (opts && opts.around) return checkAround(opts.around);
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

  /**
   * Where this frame is: its place among its parent's frames, the parent's among its own, up to the
   * page. `[]` is the page itself. -1 is a frame its parent does not list (one in a shadow tree).
   * Only `parent`, `length`, an index and `===` are used: they work across origins.
   */
  function framePath() {
    const path = [];
    for (let w = window; w !== w.parent && path.length < 16; w = w.parent) {
      let at = -1;
      for (let i = 0; i < w.parent.length && at < 0; i += 1) {
        if (w.parent[i] === w) at = i;
      }
      path.unshift(at);
    }
    return path;
  }

  /** Every `iframe`, `frame` and `object` in `root` and its open shadow trees. */
  function frameElements(root) {
    const found = Array.from(root.querySelectorAll("iframe,frame,object"));
    for (const node of root.querySelectorAll("*")) {
      if (node.shadowRoot) found.push(...frameElements(node.shadowRoot));
    }
    return found;
  }

  /**
   * Run in the page around a frame (#156): is the frame on top where a click at `x`, `y` inside it
   * lands? `{other: true}` when this is not that page (`want.page` is its `framePath`);
   * `{ok, x, y, width, height}` with the point in this page's own view, and its size; else a refusal.
   */
  function checkAround(want) {
    if (JSON.stringify(framePath()) !== JSON.stringify(want.page)) {
      return JSON.stringify({ other: true });
    }
    const all = frameElements(document);
    // A frame in a shadow tree cannot be told from another there but by its size: each that fits
    // has to be clear.
    const fits = (f) =>
      f.getRootNode() !== document &&
      Math.abs(f.clientWidth - want.width) <= 2 &&
      Math.abs(f.clientHeight - want.height) <= 2;
    const frames =
      want.index >= 0 ? all.filter((f) => f.contentWindow === window[want.index]) : all.filter(fits);
    const hidden = JSON.stringify({ error: "not visible: the frame it is in is not in the view" });
    let first = null;
    for (const frame of frames) {
      const place = () => {
        const rect = frame.getBoundingClientRect();
        const style = getComputedStyle(frame);
        const scale = (drawn, laid) => (laid > 0 ? drawn / laid : 1);
        return {
          x:
            rect.left +
            (frame.clientLeft + (parseFloat(style.paddingLeft) || 0) + want.x) *
              scale(rect.width, frame.offsetWidth),
          y:
            rect.top +
            (frame.clientTop + (parseFloat(style.paddingTop) || 0) + want.y) *
              scale(rect.height, frame.offsetHeight),
        };
      };
      const inView = (at) => at.x >= 0 && at.y >= 0 && at.x < innerWidth && at.y < innerHeight;
      let at = place();
      if (!inView(at)) {
        frame.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
        at = place();
      }
      if (!inView(at)) {
        // A frame taller than the view: its middle is in view and the point is not.
        window.scrollBy({ left: at.x - innerWidth / 2, top: at.y - innerHeight / 2, behavior: "instant" });
        at = place();
      }
      const hit = hitAt(at.x, at.y);
      if (!hit) return hidden;
      if (hit !== frame) return JSON.stringify({ error: "obscured: " + describeHit(hit) });
      first = first || at;
    }
    return first
      ? JSON.stringify({ ok: true, x: first.x, y: first.y, width: innerWidth, height: innerHeight })
      : hidden;
  }

  /** What a refusal calls the element that is in the way. */
  function describeHit(hit) {
    const cached = state && state.elToRef && state.elToRef.get(hit);
    if (cached) return cached.role + (cached.name ? ' "' + cached.name + '"' : "");
    const tag = String(hit.tagName || "element").toLowerCase();
    const id = hit.id ? "#" + hit.id : "";
    const role = hit.getAttribute ? hit.getAttribute("role") || "" : "";
    const ariaLabel = hit.getAttribute ? hit.getAttribute("aria-label") || "" : "";
    if (role && ariaLabel) return role + ' "' + ariaLabel + '"';
    if (role) return role + " (" + tag + id + ")";
    return tag + id;
  }

  /**
   * Is there a control that a click at `x`, `y` presses in the shadow tree `root`? The text of
   * `<x-button>Next</x-button>` is the component's own, so the page names the component there and
   * not the button that is drawn round it.
   */
  function pressedIn(root, x, y) {
    const at = (node) => {
      const r = node.getBoundingClientRect();
      return x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    };
    return Array.from(root.querySelectorAll("*")).some(
      (node) => at(node) && (node.matches(PRESSED) || (node.shadowRoot && pressedIn(node.shadowRoot, x, y)))
    );
  }

  /** The innermost element drawn at a viewport point, through open shadow roots. */
  function hitAt(x, y) {
    let hit = document.elementFromPoint(x, y);
    for (let depth = 0; hit && hit.shadowRoot && depth < 16; depth += 1) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    return hit;
  }

  /** What a click presses for itself, wherever it sits; not a text field or a checkbox. */
  const PRESSED =
    "a[href],area[href],button,iframe,frame,object,embed,input[type=submit i],input[type=image i]," +
    "input[type=button i],input[type=reset i],input[type=file i]," +
    "[role=button],[role=link],[role=menuitem],[role=switch]";

  /** A page inside the page: what is pressed in it is not `el`. */
  function isFrame(node) {
    return /^(IFRAME|FRAME|OBJECT|EMBED)$/.test(node.tagName);
  }

  /**
   * Does a click that lands on `hit` go to `el`? It does on `el`, on anything inside it (its
   * shadow tree included), and on a label of `el`, but not on another control in either: a link in
   * "I accept the terms" opens the terms, and a button inside a table cell or a web component is
   * the one that is pressed, while Emblem judged `el` (`agent_facts.js`). `"inner"` for such a
   * control inside `el`.
   */
  function reachesEl(hit, x, y) {
    // The text the page puts in a component is drawn inside `el`, a part of that component.
    if (hit.shadowRoot && el.getRootNode() === hit.shadowRoot) {
      const r = el.getBoundingClientRect();
      if (x >= r.left && x < r.right && y >= r.top && y < r.bottom) return true;
    }
    let ownControl = false;
    let pressed = isFrame(el);
    for (let node = hit; node; node = node.assignedSlot || node.parentNode || node.host) {
      if (node.shadowRoot && pressedIn(node.shadowRoot, x, y)) pressed = true;
      if (node === el) return pressed ? "inner" : true;
      if (node.tagName === "LABEL" && node.control === el) return !ownControl;
      if (!node.matches) continue;
      if (node.matches("a[href],button,input,select,textarea")) ownControl = true;
      // What the label `el` is for is what was judged.
      if (node.matches(PRESSED) && node !== el.control) pressed = true;
    }
    return false;
  }

  /**
   * Where a person would click `el`: `{x, y}`, or `{covered: <what is over it>}`, or
   * `{hidden: true}` when there is nothing of it in the view, or `{x, y, inner: <the control>}` when
   * every such place is on another control inside `el`. Every click is aimed here first,
   * native or scripted, so none lands on what a person could not have clicked (#153).
   */
  function aim() {
    const hasSize = (r) => r.width > 0 && r.height > 0;
    const places = [el].concat(Array.from(el.labels || []));
    if (!hasSize(el.getBoundingClientRect())) {
      // No box of its own (`display: contents`, a link round a float): what is in it has one.
      places.push(...Array.from(el.querySelectorAll("*")).slice(0, 32));
    }
    let covered = null;
    let inner = null;
    for (const place of places) {
      if (!hasSize(place.getBoundingClientRect())) continue;
      place.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
      // The middle, then the middle of each line (the middle of a wrapped link can be beside it);
      // on each, its start too: the middle of "I accept the terms" can be the link to the terms.
      const rects = [place.getBoundingClientRect()].concat(
        Array.from(place.getClientRects()).slice(0, 8)
      );
      for (const rect of rects) {
        if (!hasSize(rect)) continue;
        const y = rect.top + rect.height / 2;
        for (const inset of [rect.width / 2, Math.min(6, rect.width / 4)]) {
          const x = rect.left + inset;
          const hit = hitAt(x, y);
          if (!hit) continue;
          const reached = reachesEl(hit, x, y);
          if (reached === true) return { x, y };
          if (reached) {
            inner = inner || { x, y, inner: describeHit(hit) };
            continue;
          }
          covered = covered || describeHit(hit);
        }
      }
    }
    return inner || (covered ? { covered } : { hidden: true });
  }

  /** A real checkbox or radio: `check` sets it, so it is not aimed. */
  function isTickBox() {
    return el.tagName === "INPUT" && (el.type === "checkbox" || el.type === "radio");
  }

  /** The refusal for a click aimed at `at`, or null when it can be made. */
  function refusal(at) {
    if (at.inner) return JSON.stringify({ error: "another control inside: " + at.inner });
    if (at.covered) return JSON.stringify({ error: "obscured: " + at.covered });
    if (at.hidden) {
      return JSON.stringify({ error: "not visible: " + describeEl(el) + " has nothing to click in the view" });
    }
    return null;
  }

  /**
   * The element a key goes to when it is not `el`, or null. A native key goes to whatever has the
   * focus, and an element that cannot take it leaves it where it was: on a submit button, or in a
   * password field. One that hands the focus to a field or button of its own shadow tree counts:
   * that one takes the key, and it has a ref of its own. Nothing focused (the page itself) is not
   * "something else".
   */
  function focusElsewhere() {
    if (isFrame(el)) return el;
    let node = document.activeElement;
    for (let depth = 0; node && depth < 16; depth += 1) {
      const inner = node.shadowRoot && node.shadowRoot.activeElement;
      if (!inner) break;
      node = inner;
    }
    if (!node || node === el) return null;
    if (node === document.body || node === document.documentElement) return null;
    return node;
  }

  /** Keys that only move or close: they are let through wherever the focus is. */
  const MOVING_KEYS = /^(tab|escape|esc|pageup|pagedown)$/i;

  if (locateOnly) {
    if (action === "press" && (!keys || keys.length === 0)) {
      return JSON.stringify({ error: "invalid-action: press requires keys" });
    }
    let at;
    if (action === "press") {
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) {
        return JSON.stringify({ fallback: true });
      }
      at = { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
    } else {
      if (action === "check" && isTickBox()) {
        return JSON.stringify({ fallback: true });
      }
      at = aim();
      if (at.hidden && action === "hover") {
        return JSON.stringify({ fallback: true });
      }
      // A pointer over a cell is over the button in it too: a hover presses nothing.
      const refused = action === "hover" && at.inner ? null : refusal(at);
      if (refused) return refused;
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
      const other = MOVING_KEYS.test(parseChord(keys).key) ? null : focusElsewhere();
      if (other) return JSON.stringify({ error: "not focused: " + describeHit(other) });
      locateSummary = "pressed " + keys + " on " + describeEl(el);
    } else if (action !== "check") {
      return JSON.stringify({ fallback: true });
    }
    return JSON.stringify({
      ok: true,
      x: at.x,
      y: at.y,
      summary: locateSummary,
      url_before: urlBefore,
      path: framePath(),
      width: innerWidth,
      height: innerHeight,
    });
  }

  // Where the scripted click is said to be: where it was aimed, else the middle of `el`.
  let aimed = null;

  function mouseOpts() {
    const rect = el.getBoundingClientRect();
    return {
      bubbles: true,
      cancelable: true,
      composed: true,
      view: window,
      clientX: aimed ? aimed.x : rect.left + rect.width / 2,
      clientY: aimed ? aimed.y : rect.top + rect.height / 2,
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

  /**
   * The link, button or field that choosing the option `option` would press, or null. Emblem judged
   * the list, not its options: one that is a control is clicked by its own ref, and judged then.
   */
  function pressedOption(option) {
    return option.closest("a[href],area[href],button") || option.querySelector(PRESSED);
  }

  let summary = "";

  /** The action itself. It yields where it has to let the page work (`agent_type.js`). */
  function* act() {
    try {
      switch (action) {
        case "click": {
          aimed = aim();
          const refused = refusal(aimed);
          if (refused) return refused;
          fireClick();
          summary = "clicked " + describeEl(el);
          break;
        }
        case "dblclick": {
          aimed = aim();
          const refused = refusal(aimed);
          if (refused) return refused;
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
          if (el.tagName !== "INPUT" && el.tagName !== "TEXTAREA" && !el.isContentEditable) {
            return JSON.stringify({ error: "element is not fillable" });
          }
          let why = yield* typer.fill(el, value);
          if (!why) {
            yield typer.SETTLE;
            why = typer.wrong(el, value);
          }
          if (why) return JSON.stringify({ error: why });
          const shown = isSecretField(el) ? "•••" : value;
          summary = "filled " + describeEl(el) + " with " + JSON.stringify(shown) + typer.note(el, value);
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
            if (matched && (matched.textContent || "").trim() !== want) {
              // Emblem judged the words the agent gave: they have to be the ones the page shows.
              return JSON.stringify({ error: "option not found: name it by the text it shows" });
            }
            if (matched) {
              const other = pressedOption(matched);
              if (other) return JSON.stringify({ error: "another control inside: " + describeHit(other) });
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
          if (isTickBox()) {
            if (el.checked !== target) {
              fireClick();
            }
            if (!(yield* typer.until(() => el.checked === target, 500)) && typer.settle) {
              return JSON.stringify({ error: typer.UNTICKED });
            }
            summary = (el.checked ? "checked " : "unchecked ") + describeEl(el);
          } else {
            const cur = el.getAttribute("aria-checked") === "true";
            if (cur !== target) {
              // Any element can be named here, a button too: aimed like a click.
              aimed = aim();
              const refused = refusal(aimed);
              if (refused) return refused;
              fireClick();
              // Something that says whether it is checked has to say so now.
              const says = () =>
                !el.hasAttribute("aria-checked") || (el.getAttribute("aria-checked") === "true") === target;
              if (!(yield* typer.until(says, 500)) && typer.settle) {
                return JSON.stringify({ error: typer.UNTICKED });
              }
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
      // A frame's address is not the tab's.
      navigated: !refId.includes(":") && String(location.href || "") !== urlBefore,
      url_before: refId.includes(":") ? null : urlBefore,
    });
  }

  return typer.run(act(), typer.settle);
})
