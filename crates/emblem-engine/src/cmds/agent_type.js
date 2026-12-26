/**
 * Puts text into a field the way its page accepts, and reads the field back. Shared by
 * `agent_act.js` and `agent_fill_form.js`, which get what this returns as `typer`.
 *
 * A step that has to wait for the page is a generator that yields milliseconds. `run(steps, true)`
 * waits them out and answers a promise. `run(steps, false)` never waits and answers at once: for an
 * engine that takes no promise from these scripts (WebKit's `evaluateJavaScript`).
 */
(function (settle) {
  "use strict";

  const CHANGED =
    "not filled: the field does not hold the text (the page refused it, changed it or added to it): take a new snapshot to see what it holds";
  const REPLACED =
    "not filled: the page put another field in its place, so the text was not checked: take a new snapshot";
  const MOVED = "not filled: the page moved the keyboard away from the field";
  const LATE = "not filled: out of time: fill this field in a call of its own";

  const UNTICKED = "not filled: the box or choice did not change: take a new snapshot to see it";

  /** The caller stops waiting after 10 seconds (`ACT_TIMEOUT_MS`), snapshot included. */
  const deadline = performance.now() + 6000;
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
      let step = steps.next();
      while (!step.done) {
        await pause(step.value);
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
  // An editor draws blank lines its own way, so only where words and lines part is compared.
  const words = (text) => text.replace(/[\s\u200b\ufeff]+/g, " ").trim();

  /** Does the field hold `value`? Its text never leaves here: it may be a secret. */
  function holds(el, value) {
    if (isField(el)) return el.value.replace(/\r\n?/g, "\n").trim() === value.replace(/\r\n?/g, "\n").trim();
    return words(el.innerText) === words(value);
  }

  /** Why the field does not hold `value`, or null when it does. */
  function wrong(el, value) {
    if (!el.isConnected) return REPLACED;
    return holds(el, value) ? null : CHANGED;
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
      if (words(selection.toString()) === words(el.innerText)) break;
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
      document.execCommand("delete");
    }
    return null;
  }

  /**
   * Fills an input, a text area or a rich text field. Answers null, or why it is not filled. A page
   * may still change it back a little later: `SETTLE`, then `wrong`, is the last word.
   */
  function* fill(el, value) {
    if (settle && performance.now() >= deadline) return LATE;
    if (isField(el)) {
      if (typeof el.focus === "function") el.focus();
      setNativeValue(el, value);
      sayInput(el, value);
      el.dispatchEvent(new Event("change", { bubbles: true, composed: true }));
    } else if (settle) {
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

  return { run, until, fill, wrong, setNativeValue, settle, SETTLE, CHANGED, UNTICKED };
})
