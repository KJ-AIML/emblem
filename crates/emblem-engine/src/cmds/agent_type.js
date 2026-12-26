/**
 * Puts text into a field the way its page accepts, and reads the field back. Shared by
 * `agent_act.js` and `agent_fill_form.js`, which get what this returns as `typer`.
 *
 * A step that has to wait for the page is a generator that yields milliseconds. `run(steps, true)`
 * waits them out and answers a promise. `run(steps, false)` never waits and answers at once: for an
 * engine that takes no promise from these scripts (WebKit's `evaluateJavaScript`).
 */
(function (call) {
  "use strict";

  /** The call's number when the engine awaits this script, else null. */
  const settle = call !== null;

  const CHANGED =
    "not filled: the field does not hold the text (the page refused it, changed it or added to it): take a new snapshot to see what it holds";
  const REPLACED =
    "not filled: the page put another field in its place, so the text was not checked: take a new snapshot";
  const MOVED = "not filled: the page moved the keyboard away from the field";
  const LOCKED = "not filled: the field is switched off or read-only";
  const TURNED = "not filled: the page made the field something else meanwhile: take a new snapshot";
  const LATE = "not filled: out of time: fill this field in a call of its own";

  const UNTICKED = "not filled: the box or choice did not change, or not yet: take a new snapshot to see it";

  /** The caller stops waiting after 10 seconds (`ACT_TIMEOUT_MS`), snapshot included. */
  const deadline = performance.now() + 4500;
  /** The session ended, before this script ran or while it waited (`agent_cancel_script`). */
  const stopped = () => Boolean(globalThis.__emblemAgentStopped && globalThis.__emblemAgentStopped.has(call));
  const STOPPED = JSON.stringify({ error: "stopped: the agent session ended" });
  /** An editor may take 100 ms to notice where the selection is (Slate does). */
  const NOTICE = 150;
  /** How long a page gets to take back what was filled. */
  const SETTLE = 60;

  const hop = () =>
    new Promise((resolve) => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => {
        channel.port1.close();
        resolve();
      };
      channel.port2.postMessage(0);
    });

  /**
   * Lets the page work for `ms`; 0 is one turn. With a timer like the page's own: a hidden tab runs
   * them late (a second and more), the page's and this one alike, so this one still comes after.
   * The turn at the end keeps it from counting as a chain of timers, which waits even longer.
   */
  async function pause(ms) {
    if (ms > 0) await new Promise((resolve) => setTimeout(resolve, ms));
    await hop();
  }

  function run(steps, wait) {
    if (!wait) {
      let step = steps.next();
      while (!step.done) step = steps.next();
      return step.value;
    }
    return (async () => {
      if (stopped()) return STOPPED;
      let step = steps.next();
      while (!step.done) {
        await pause(step.value);
        if (stopped()) return STOPPED;
        step = steps.next();
      }
      return step.value;
    })();
  }

  /** Waits until `good()`, for `ms` at most. Without waiting, it asks once. */
  function* until(good, ms) {
    const end = Math.min(performance.now() + ms, deadline);
    for (let turn = 0; !good(); turn += 1) {
      if (!settle || performance.now() >= end) return false;
      yield turn < 5 ? 0 : 50;
    }
    return true;
  }

  const isField = (el) => el.tagName === "INPUT" || el.tagName === "TEXTAREA";
  const unseen = (text) => text.replace(/[\u200b\ufeff]/g, "").replace(/\r\n?/g, "\n");
  /** Its lines without the blank ones: an editor draws those its own way. */
  const lines = (text) =>
    unseen(text)
      .split("\n")
      .map((line) => line.replace(/\s+/g, " ").trim())
      .filter(Boolean);
  /** One line as an editor may write it: a list's mark drawn, quotes curled, letters in capitals. */
  const plain = (line) =>
    line
      .replace(/^([-*•–]|\d+[.)])\s+/, "")
      .replace(/[“”„]/g, '"')
      .replace(/[‘’]/g, "'")
      .toLowerCase();
  const has = (el, token) => (el.getAttribute("autocomplete") || "").toLowerCase().split(/\s+/).includes(token);

  /**
   * Did the page only write the one-line value `want` its own way, as `now`? It may put marks
   * between, or take them out of a phone or card number; nothing else may be missing or moved.
   */
  function ownWay(el, now, want) {
    const type = el.type;
    // Nobody can look at these to check.
    if (type === "password" || has(el, "one-time-code")) return false;
    if (type === "color") return now === want.toLowerCase();
    if (type === "email") {
      const tidy = (text) => text.replace(/\s*,\s*/g, ",").toLowerCase();
      return tidy(now) === tidy(want);
    }
    if (type === "datetime-local" || type === "time") {
      // `10:00:00` is held as `10:00`, and a space between day and time as `T`.
      return now === want.replace(/(:\d\d):00(\.0+)?$/, "$1").replace(" ", "T");
    }
    if (now === want.toUpperCase()) return true;
    const grouped = /^-?\d{1,3}(,\d{3})+(\.\d+)?$/;
    if ((grouped.test(want) || grouped.test(now)) && now.replace(/,/g, "") === want.replace(/,/g, "")) {
      return true;
    }
    const marks = /[\s()/:_-]+/g;
    const bare = (text) => text.replace(marks, "");
    if (bare(want) === want && bare(now) === want) return true;
    if (type === "tel" || has(el, "tel") || has(el, "cc-number")) return bare(now) === bare(want);
    // The same pieces, other marks: `2026-12-26` as `2026/12/26`.
    const pieces = (text) => text.split(marks).filter(Boolean);
    const [a, b] = [pieces(now), pieces(want)];
    return b.length > 1 && a.length === b.length && a.every((piece, i) => piece === b[i]);
  }

  /** What a page draws in an editor that the text is not: it was there before the text was taken out. */
  const drawn = new WeakMap();
  const islands = (el) => new Set(el.querySelectorAll("[contenteditable=false]"));

  function heldText(el, value) {
    if (value !== "") return el.innerText;
    // Of an emptied editor, only the words that ask to be written over may be left: new ones.
    const before = drawn.get(el) || new Set();
    const asks = [...islands(el)].filter((node) => !before.has(node));
    const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    let text = "";
    while (walk.nextNode()) {
      if (!asks.some((node) => node.contains(walk.currentNode))) text += walk.currentNode.data;
    }
    return text;
  }

  /**
   * How the field holds `value`: "same", "own way" (the page wrote it as it writes such values), or
   * "" for not. The field's text never leaves here: it may be a secret.
   */
  function holds(el, value) {
    if (isField(el) && el.tagName !== "TEXTAREA") {
      const now = unseen(el.value).trim();
      const want = unseen(value).trim();
      if (now === want) return "same";
      return now && want && ownWay(el, now, want) ? "own way" : "";
    }
    const area = isField(el);
    if (area && unseen(el.value).trim() === unseen(value).trim()) return "same";
    const now = lines(area ? el.value : heldText(el, value));
    const want = lines(value);
    if (now.length !== want.length) return "";
    if (now.every((line, i) => line === want[i])) return area ? "own way" : "same";
    return !area && now.every((line, i) => plain(line) === plain(want[i])) ? "own way" : "";
  }

  /** Why the field does not hold `value`, or null when it does. */
  function wrong(el, value) {
    if (!el.isConnected) return REPLACED;
    return holds(el, value) ? null : CHANGED;
  }

  /** What to add to "filled …": nothing, or that the page wrote it its own way. */
  const note = (el, value) =>
    holds(el, value) === "own way" ? " (the page wrote it in its own way: check it)" : "";

  /** What the field is, as far as Emblem judged it before the script ran. */
  const kind = (el) =>
    [el.tagName, el.type, el.getAttribute("autocomplete"), el.getAttribute("role")].join("|");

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

  function sayInput(el, value) {
    let event = null;
    try {
      event = new InputEvent("input", { bubbles: true, composed: true, data: value, inputType: "insertText" });
    } catch (_) {
      event = new Event("input", { bubbles: true, composed: true });
    }
    el.dispatchEvent(event);
  }

  /**
   * Replaces the text of a rich text field as a paste of plain text. An editor that keeps its own
   * copy of the text takes it from the event; for a plain editable element, which does nothing with
   * it, the browser types it. No key is pressed: in many chat boxes Enter sends the message.
   */
  function* typeInto(el, value) {
    let host = el;
    while (host.parentElement && host.parentElement.isContentEditable) host = host.parentElement;
    const focused = () => {
      const now = el.getRootNode().activeElement;
      return document.designMode === "on" || (Boolean(now) && (now === host || host.contains(now)));
    };
    host.focus();
    if (focused() && !document.hasFocus()) {
      // A tab behind another one gets no focus events, and an editor waits for them.
      host.dispatchEvent(new FocusEvent("focus", { composed: true }));
      host.dispatchEvent(new FocusEvent("focusin", { bubbles: true, composed: true }));
    }
    // An editor puts its own selection back when it gets the focus: select after that, and again
    // when it did it once more.
    yield 30;
    const selection = window.getSelection();
    for (let tries = 0; tries < 3; tries += 1) {
      selection.selectAllChildren(el);
      yield NOTICE;
      if (performance.now() >= deadline) break;
      if (lines(selection.toString()).join() === lines(el.innerText).join()) break;
    }
    if (!el.isConnected) return REPLACED;
    if (!focused()) return MOVED;
    const before = el.innerText;
    if (value !== "") {
      const data = new DataTransfer();
      data.setData("text/plain", value);
      const paste = new ClipboardEvent("paste", {
        clipboardData: data,
        bubbles: true,
        cancelable: true,
        composed: true,
      });
      const taken = !el.dispatchEvent(paste);
      if (taken || el.innerText !== before) return null;
      // The page ran its own code for the paste: the browser types where the keyboard is now.
      if (!focused()) return MOVED;
      document.execCommand("insertText", false, value);
    } else {
      drawn.set(el, islands(el));
      const event = { inputType: "deleteContentBackward", bubbles: true, cancelable: true, composed: true };
      if (!el.dispatchEvent(new InputEvent("beforeinput", event)) || !focused()) return null;
      document.execCommand("delete");
    }
    return null;
  }

  /**
   * Fills an input, a text area or a rich text field. Answers null, or why it is not filled. A page
   * may still change it back a little later: `SETTLE`, then `wrong`, is the last word.
   */
  function* fill(el, value) {
    if (isField(el)) {
      if (el.readOnly || el.matches(":disabled")) return LOCKED;
      if (typeof el.focus === "function") el.focus();
      setNativeValue(el, value);
      sayInput(el, value);
      el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
    } else if (settle) {
      // Only rich text is slow; an input takes no time, whenever its turn comes.
      if (performance.now() >= deadline) return LATE;
      const why = yield* typeInto(el, value);
      if (why) return why;
    } else {
      if (typeof el.focus === "function") el.focus();
      el.textContent = value;
      sayInput(el, value);
      el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
    }
    // Time for the page to draw the field again from what it keeps.
    yield 0;
    yield* until(() => !el.isConnected || holds(el, value), 1000);
    return wrong(el, value);
  }

  return { run, until, fill, wrong, note, kind, setNativeValue, settle, SETTLE, CHANGED, REPLACED, TURNED, UNTICKED };
})
