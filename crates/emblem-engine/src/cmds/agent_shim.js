// Opt-in page-world diagnostic shim for macOS WebKit (`agent.enableShim`, Phase 2d).
//
// IMPORTANT:
// - Test worlds ONLY; OFF by default on every tab.
// - Pages CAN detect this shim (for example via `Function.prototype.toString()`,
//   stack traces, property descriptors, or timing). Do NOT enable on bot-sensitive
//   sites; it exists strictly for opt-in debugging on macOS where public WKWebView
//   API cannot capture console messages or fetch/XHR bodies natively.
// - Tamper detection verifies that none of the wrapped globals were overwritten
//   after installation and reports `tampered: true` with `tampered_apis` if so.

((paramsJson) => {
  const params = JSON.parse(paramsJson);
  const enable = Boolean(params.enabled);
  const MAX_ITEMS = 200;
  const MAX_BODY = 65536;
  const KEY = "__emblemAgentShimV1";

  const cap = (v) => {
    const s = typeof v === "string" ? v : String(v == null ? "" : v);
    return s.length > MAX_BODY ? s.slice(0, MAX_BODY) : s;
  };

  const formatArgs = (args) => {
    const parts = [];
    for (let i = 0; i < args.length; i++) {
      const a = args[i];
      if (typeof a === "string") parts.push(a);
      else if (a instanceof Error) parts.push(a.stack || a.message || String(a));
      else {
        try {
          parts.push(JSON.stringify(a));
        } catch (_) {
          parts.push(String(a));
        }
      }
    }
    return cap(parts.join(" "));
  };

  const checkTamper = (st) => {
    const tampered = [];
    if (!st || !st.active) return tampered;
    if (window.fetch !== st.wrapped.fetch) tampered.push("window.fetch");
    if (XMLHttpRequest.prototype.open !== st.wrapped.xhrOpen) {
      tampered.push("XMLHttpRequest.prototype.open");
    }
    if (XMLHttpRequest.prototype.send !== st.wrapped.xhrSend) {
      tampered.push("XMLHttpRequest.prototype.send");
    }
    for (const lvl of Object.keys(st.wrapped.console)) {
      if (console[lvl] !== st.wrapped.console[lvl]) {
        tampered.push("console." + lvl);
      }
    }
    return tampered;
  };

  const existing = Object.prototype.hasOwnProperty.call(window, KEY) ? window[KEY] : null;

  if (!enable) {
    if (existing && existing.active) {
      const tamperedApis = checkTamper(existing);
      try {
        if (window.fetch === existing.wrapped.fetch) window.fetch = existing.orig.fetch;
        if (XMLHttpRequest.prototype.open === existing.wrapped.xhrOpen) {
          XMLHttpRequest.prototype.open = existing.orig.xhrOpen;
        }
        if (XMLHttpRequest.prototype.send === existing.wrapped.xhrSend) {
          XMLHttpRequest.prototype.send = existing.orig.xhrSend;
        }
        for (const lvl of Object.keys(existing.orig.console)) {
          if (console[lvl] === existing.wrapped.console[lvl]) {
            console[lvl] = existing.orig.console[lvl];
          }
        }
        window.removeEventListener("error", existing.onError);
        window.removeEventListener("unhandledrejection", existing.onReject);
      } catch (_) {}
      existing.active = false;
      const drainedConsole = existing.consoleBuf.splice(0);
      const drainedNetwork = existing.networkBuf.splice(0);
      return JSON.stringify({
        enabled: false,
        active: false,
        tampered: tamperedApis.length > 0,
        tampered_apis: tamperedApis,
        console: drainedConsole,
        network: drainedNetwork,
      });
    }
    return JSON.stringify({
      enabled: false,
      active: false,
      tampered: false,
      tampered_apis: [],
      console: [],
      network: [],
    });
  }

  // Already installed: check tamper and drain buffered events.
  if (existing && existing.active) {
    const tamperedApis = checkTamper(existing);
    return JSON.stringify({
      enabled: true,
      active: true,
      tampered: tamperedApis.length > 0,
      tampered_apis: tamperedApis,
      console: existing.consoleBuf.splice(0),
      network: existing.networkBuf.splice(0),
    });
  }

  // Fresh install.
  const state = {
    active: true,
    seq: 0,
    consoleBuf: [],
    networkBuf: [],
    orig: {
      fetch: window.fetch,
      xhrOpen: XMLHttpRequest.prototype.open,
      xhrSend: XMLHttpRequest.prototype.send,
      console: {},
    },
    wrapped: {
      fetch: null,
      xhrOpen: null,
      xhrSend: null,
      console: {},
    },
    onError: null,
    onReject: null,
  };

  const pushConsole = (level, text, url, line, column, stack) => {
    if (!state.active) return;
    if (state.consoleBuf.length >= MAX_ITEMS) state.consoleBuf.shift();
    state.consoleBuf.push({
      level: level,
      text: cap(text),
      source: "shim",
      url: url || null,
      line: typeof line === "number" && line > 0 ? line : null,
      column: typeof column === "number" && column > 0 ? column : null,
      stack: stack ? cap(stack) : null,
      timestamp_ms: Date.now(),
    });
  };

  const pushNetwork = (rec) => {
    if (!state.active) return;
    if (state.networkBuf.length >= MAX_ITEMS) state.networkBuf.shift();
    state.networkBuf.push(rec);
  };

  for (const lvl of ["log", "info", "warn", "error", "debug", "trace"]) {
    const origFn = typeof console[lvl] === "function" ? console[lvl] : null;
    if (!origFn) continue;
    state.orig.console[lvl] = origFn;
    const mapped = lvl === "warn" ? "warning" : lvl;
    const w = function (...args) {
      try {
        pushConsole(mapped, formatArgs(args), document.URL, null, null, null);
      } catch (_) {}
      return origFn.apply(this, args);
    };
    state.wrapped.console[lvl] = w;
    console[lvl] = w;
  }

  state.onError = (ev) => {
    pushConsole(
      "error",
      ev.message || "Uncaught error",
      ev.filename || document.URL,
      ev.lineno || null,
      ev.colno || null,
      ev.error && ev.error.stack ? String(ev.error.stack) : null
    );
  };
  state.onReject = (ev) => {
    const r = ev.reason;
    pushConsole(
      "error",
      "Unhandled rejection: " + (r && r.message ? r.message : String(r)),
      document.URL,
      null,
      null,
      r && r.stack ? String(r.stack) : null
    );
  };
  window.addEventListener("error", state.onError);
  window.addEventListener("unhandledrejection", state.onReject);

  if (typeof state.orig.fetch === "function") {
    const origFetch = state.orig.fetch;
    const wrappedFetch = function (input, init) {
      const id = "wk-shim-" + ++state.seq;
      const started = Date.now();
      const url = typeof input === "string" ? input : input && input.url ? input.url : String(input);
      const method = (init && init.method) || (input && input.method) || "GET";
      const reqBody = init && typeof init.body === "string" ? cap(init.body) : null;
      return origFetch.apply(this, arguments).then(
        (resp) => {
          const duration = Date.now() - started;
          const status = resp.status;
          const headers = [];
          try {
            resp.headers.forEach((v, k) => headers.push([k, v]));
          } catch (_) {}
          try {
            resp
              .clone()
              .text()
              .then((txt) => {
                pushNetwork({
                  id,
                  method: String(method).toUpperCase(),
                  url,
                  resource_type: "Fetch",
                  status,
                  status_text: resp.statusText || null,
                  mime_type: resp.headers.get("content-type"),
                  response_headers: headers,
                  duration_ms: duration,
                  failed: status >= 400,
                  error_text: null,
                  started_ms: started,
                  request_body: reqBody,
                  response_body: cap(txt),
                  source: "shim",
                });
              })
              .catch(() => {});
          } catch (_) {}
          return resp;
        },
        (err) => {
          pushNetwork({
            id,
            method: String(method).toUpperCase(),
            url,
            resource_type: "Fetch",
            status: null,
            status_text: null,
            mime_type: null,
            response_headers: [],
            duration_ms: Date.now() - started,
            failed: true,
            error_text: String(err && err.message ? err.message : err),
            started_ms: started,
            request_body: reqBody,
            response_body: null,
            source: "shim",
          });
          throw err;
        }
      );
    };
    state.wrapped.fetch = wrappedFetch;
    window.fetch = wrappedFetch;
  }

  const origOpen = state.orig.xhrOpen;
  const origSend = state.orig.xhrSend;
  const wrappedOpen = function (method, url) {
    this.__emblemXhr = {
      method: String(method || "GET").toUpperCase(),
      url: String(url || ""),
    };
    return origOpen.apply(this, arguments);
  };
  const wrappedSend = function (body) {
    const meta = this.__emblemXhr || { method: "GET", url: "" };
    const id = "wk-shim-" + ++state.seq;
    const started = Date.now();
    const reqBody = typeof body === "string" ? cap(body) : null;
    this.addEventListener("loadend", () => {
      const status = this.status || null;
      const respBody =
        this.responseType === "" || this.responseType === "text"
          ? cap(this.responseText || "")
          : null;
      pushNetwork({
        id,
        method: meta.method,
        url: meta.url,
        resource_type: "XHR",
        status,
        status_text: this.statusText || null,
        mime_type: this.getResponseHeader ? this.getResponseHeader("content-type") : null,
        response_headers: [],
        duration_ms: Date.now() - started,
        failed: status == null || status >= 400,
        error_text: status == null ? "XHR network error" : null,
        started_ms: started,
        request_body: reqBody,
        response_body: respBody,
        source: "shim",
      });
    });
    return origSend.apply(this, arguments);
  };
  state.wrapped.xhrOpen = wrappedOpen;
  state.wrapped.xhrSend = wrappedSend;
  XMLHttpRequest.prototype.open = wrappedOpen;
  XMLHttpRequest.prototype.send = wrappedSend;

  Object.defineProperty(window, KEY, {
    value: state,
    configurable: true,
    enumerable: false,
    writable: false,
  });

  return JSON.stringify({
    enabled: true,
    active: true,
    tampered: false,
    tampered_apis: [],
    console: [],
    network: [],
  });
})
