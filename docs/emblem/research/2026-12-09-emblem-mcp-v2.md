# Emblem as a native AI browser: what `emblem-mcp` v2 should expose, and how

Research report, 2026-12-09. Scope: the Emblem browser (Rust + GPUI; WKWebView on macOS, WebView2 on Windows) and its MCP server `apps/emblem-mcp`. No code was changed. Claims are marked **[verified]** (checked against a primary source or the Emblem repo during this research), **[secondary]** (a secondary source only), or **[unverified]** (my own engineering knowledge or inference, to confirm with a spike before building on it).

---

## 0. The answer in one paragraph

The tools that work best for LLM agents today give the agent a **compact, structured page model** (an accessibility-style tree with stable element refs, as in Playwright MCP, Chrome DevTools MCP and Playwriter), let it **act by ref**, and add **screenshots only as a supplement**. Stagehand's October 2026 benchmark puts a pruned DOM merged with the accessibility tree first (96% READ, 97% ACT) and screenshots alone last (72% / 73%). Emblem can match this on both engines with one piece of work. Playwright's ARIA snapshot is computed by **pure injected JavaScript**, not by CDP, so an equivalent script can run in Emblem's existing isolated `WKContentWorld` ("Emblem") and in a CDP isolated world on WebView2. Refs then live where the page cannot see or forge them. That is the first thing to build. The deeper debugging layer (network with headers and bodies, console, script sources, heap, performance traces) is **fully available on Windows** through WebView2's CDP, which Emblem already calls. On macOS, **public WKWebView API cannot see subresource traffic or console output**. Three routes exist there: Resource Timing (URLs and timings, no headers or bodies), an opt-in page-world shim (fetch, XHR, WebSocket and console bodies, but the page can detect it and it is limited to the page's own JS), or private SPI. So the Mac tool surface has to degrade through capability flags. React and Vue component inspection needs page-world JavaScript on both engines. Emblem's "native" advantages are real: no remote-debugging port, refs and overlays the page cannot see, highlights drawn outside the DOM, agent tabs in their own Space and data store, OS user-presence prompts, and a vault agents can never read. But the shipped competition moved in 2026: **Safari 27 ships a built-in MCP server with network bodies and console**, Opera Neon has an MCP connector into live sessions, and Chrome DevTools MCP can attach to the running Chrome with a per-session consent dialog. Emblem should therefore compete on **accuracy plus a consent model that is safe on a real profile**, not on raw introspection depth on Mac. Recommended order:
1. Page model, refs and actions on both engines (about 4 weeks).
2. Console, network, storage and page info with capability flags (about 3 to 4 weeks).
3. An ADR plus consent UI to let agents use the real profile in "observe" and "act" modes (about 3 weeks).
4. Component, source and performance inspectors (about 3 to 4 weeks).

---

## 1. Where Emblem stands today (from the repo)

- `apps/emblem-mcp` is a hand-written JSON-RPC/stdio server with **8 fixed tools**: `open_tab`, `navigate`, `read_page`, `wait_for`, `screenshot`, `list_tabs`, `find`, `close_tab`. Each is a fixed use of the script socket's commands (`tab.new`, `tab.navigate`, `page.text`, `tab.wait`, `page.screenshot`, `window.probe`, `page.find`/`page.findEnd`, `tab.close`).
  - It refuses every world except a named **test world**, before it touches a socket (ADR-004 decision 3, R9).
  - It checks the socket peer's uid.
  - It wraps page text, titles and URLs in an `UNTRUSTED PAGE CONTENT` block with per-block nonce markers, and puts an untrusted-content warning before screenshots (`apps/emblem-mcp/README.md`).
- Script socket (`apps/emblem/src/script.rs`): newline-delimited JSON `{id, cmd, params}` with caps (16 connections, 64 in flight per connection, `busy`). Commands run through `Engine::execute(cmd, params, Call::script(), …)`, so **every new capability is an engine command with `Surfaces`**. The vault is UI-only (R3). Private tabs never appear (R4).
- Engine capability flags already exist: `emblem_engine::ports::Capabilities` (`isolated_world`, `inspector`, `pip`, `content_rules`, …). WebView2 fills it with a full struct literal so that any new flag must be decided per platform (`crates/emblem-web-wv2/src/lib.rs` ~l.614). **This is the right place for the v2 capability flags.**
- macOS (`crates/emblem-web-wk`):
  - Scripts run in `WKContentWorld.worldWithName("Emblem")` (`eval.rs`, `find.rs`, `collect.rs`), with `callAsyncJavaScript` arguments passed as data, never spliced into code.
  - Content rule lists (`rules.rs`), user scripts, and `takeSnapshot`, `createPDF` and web archive (`snapshot.rs`, `page_tools.rs`).
  - The Web Inspector opens through SPI `_inspector`, with `isInspectable` deliberately **never** set (it would expose every page to Safari's Develop menu).
  - SPI is centralised in `spi.rs` and probed with `respondsToSelector:`.
  - `WKWebExtension` support is planned in P6x (macOS 15.4+).
  - Minimum macOS is 14.0 (`xtask/src/bundle.rs`).
- Windows (`crates/emblem-web-wv2`):
  - CDP is already used via `CallDevToolsProtocolMethod` (`Page.crash`, `Page.createIsolatedWorld`) and `GetDevToolsProtocolEventReceiver` (`Runtime.bindingCalled`) in `pip.rs`, **while `SetAreDevToolsEnabled(false)`** (`view.rs` l.1062). So CDP works with the DevTools UI off, which matches Microsoft's description of that setting as controlling only the context menu and shortcuts.
  - `Eval` currently uses `ExecuteScript`, i.e. the **main world** (`isolated_world: false`). v2 should move agent reads to a CDP isolated world.

---

## 2. Landscape: how today's tools expose pages to agents

| Tool | Page model given to the agent | How it acts | Debug depth | Connects to | Known weaknesses |
|---|---|---|---|---|---|
| **Playwright MCP** (Microsoft) | ARIA snapshot (YAML-like tree, role + name + state), refs like `e12`. Optional boxes and depth limit. | Tools take a ref or a selector: `browser_click`, `browser_type`, `browser_fill_form`, `browser_select_option`, … Vision mode (`--caps=vision`) adds x/y mouse tools. | Console and network listing in core. Route/mock, storage, tracing, PDF, devtools, testing behind `--caps`. `browser_evaluate`, `browser_run_code_unsafe`. | Own persistent profile, `--isolated`, `--extension` (running Chrome/Edge), `--cdp-endpoint`. | Large snapshots on big pages. Its own README says CLI+skills are more token-efficient than MCP for coding agents, because they avoid "large tool schemas and verbose accessibility trees" **[verified]**. |
| **Chrome DevTools MCP** (Google) | `take_snapshot`: a11y tree with `uid`s. `pageId` per page. | `click`, `fill`, `fill_form`, `hover`, `drag`, `press_key`, `type_text`, `upload_file`, `handle_dialog`. `click_at` with experimental vision. | Deepest of all (67 tools): `list_network_requests`/`get_network_request` (headers + bodies), console with stack traces, `evaluate_script`, CSS styles, Lighthouse, performance traces with insights, 14 heap-snapshot tools, network mocks, extensions, PWA, WebAuthn, **WebMCP** tools, logpoints, screencast **[verified]** | Launches Chrome, `--browserUrl`, or `--autoConnect` to the running Chrome (M144+, Dec 2025). Chrome asks permission **each session** and shows the "controlled by automated test software" banner **[verified]**. | Chrome only. Huge tool list (schema tokens). Since Chrome 136 `--remote-debugging-port` is ignored on the default profile **[secondary]**, so live-profile use goes through the consent dialog. Usage statistics on by default. |
| **Playwriter** | A11y snapshot with locators, **diffs** on later calls, `search` to filter. Labelled screenshots (`screenshotWithAccessibilityLabels`) share the snapshot's `aria-ref`s. | A **single `execute` tool** that runs Playwright code in a stateful sandbox. | Whatever Playwright/CDP can do: `page.on('response')`, debugger breakpoints, live script/CSS edits, recording. | Chrome extension (`chrome.debugger`) to a localhost relay (`:19988`). Tabs are controlled only after a click on the extension. | Agent writes code, which needs a strong model. Arbitrary code means no per-action policy. Vendor numbers only (5–20 KB snapshot vs 100 KB+ screenshot) **[verified, vendor claim]**. |
| **BrowserMCP** (browsermcp.io) | 0.1.x: a11y snapshot with aria-refs ("stale aria-ref" errors when refs are reused). 2.x: one `browser` tool with commands (`snapshot -i`, `find`, `get text`), and actions answer one line instead of a full snapshot. | By locator, CSS selector or ref. | Console. Forks add cookies, storage, HAR. | Extension + `chrome.debugger` + local process on `127.0.0.1:9010`, real profile. | Extension closed source. 0.1.x: one tab, ~12 tools **[secondary]**. |
| **browser-use** | Indexed list of interactive elements (`[5]<button>…`) built from CDP DOMSnapshot + `Accessibility.getFullAXTree` + JS. New elements marked. Plus a **set-of-marks screenshot** with numbered boxes. | `click(index)`, `input(index, text)`. | Agent framework, not a debugger. | CDP to Chromium. | It draws its boxes **inside the page**: a Dec 2026 report shows that triggered Walmart's bot wall, and turning highlights off fixed 19 of 20 runs **[secondary]**. The serializer drops single-character text (pagination "2"–"9") and `<select>` selection (Stagehand's test) **[verified via Stagehand post]**. |
| **Stagehand v3** (Browserbase) | "Hybrid": pruned DOM + a11y tree. Deep locators into OOPIF iframes and closed shadow roots. Vision only when a11y cannot express the target. | `act("click the login button")`, `extract(schema)`, `observe()`, `agent()`. Natural language resolved to cached actions ("self-healing"). | Not a debugger. | CDP-native since v3 (Playwright dependency dropped, Oct 2025) **[secondary]** | Higher token cost than a plain a11y tree (about 1.5x Markdown). Its own benchmark ranks it first, so treat that with care. |
| **Safari MCP** (Apple, Safari 27 / STP 247, Jul–Sep 2026) | `get_page_content`, `page_info`, `screenshot`. | `page_interactions`, `browser_dialogs`, `evaluate_javascript`. | **`list_network_requests` + `get_network_request` (headers, body, timing)**, `browser_console_messages`, viewport and media emulation. 17 tools. | `/usr/bin/safaridriver --mcp` (stdio). Needs "Allow remote automation and external agents". Banner with a Stop button **[secondary for the banner]**. | Safari only. Apple says it cannot access AutoFill or other browsing activity **[verified]**. It does **not** apply to WKWebView in third-party apps (not stated, and nothing suggests it) **[unverified]**. |
| **Perplexity Comet** | Not published. | Built-in assistant acts in the logged-in session. | – | – | Brave showed indirect prompt injection (Aug 2025) and near-invisible text in screenshots being OCR'd and obeyed (Oct 2025) **[verified via Brave/secondary]**. Perplexity's answer: classifiers, structured prompts, confirmation for a list of sensitive actions, notifications. ARMO argues the exfiltration chains never touch a confirmed action **[secondary]**. |
| **OpenAI ChatGPT Atlas** | ARIA roles and labels (OpenAI publisher FAQ), plus the CUA model's screenshots **[secondary]**. | Agent mode with a cursor. | – | – | Mitigations: "logged-out mode", confirmation before purchases and similar steps, "Watch Mode" on sensitive sites, adversarially trained model. OpenAI: prompt injection is "unlikely to ever be fully solved" **[verified: openai.com/index/prompt-injections]**. Willison found Watch Mode did not trigger on GitHub or a bank **[secondary]**. **Atlas shut down on 2026-08-09** after being folded into the ChatGPT desktop app (Wikipedia, citing Lifehacker and TechRepublic) **[secondary]**. |
| **Dia** (The Browser Company / Atlassian) | Page content sent to a third-party model. | Low autonomy: chat with tabs, Skills. | – | – | Security bulletin: detection-based defences failed, every AI injection detector they tried was bypassed, so they rebuilt `fetch_web_content` with **architectural** controls (fetch only links that trace back to the user's input or what they viewed). Irreversible-action buttons are hidden from the agent **[secondary, diabrowser.com/security]**. |
| **Opera Neon** | "Textual representation of websites" **[verified, Opera FAQ via search]**. | Neon Do acts in the real logged-in session, inside "Tasks" workspaces, with pause and take-over. | – | **Built-in MCP connector** since 2026-03-31: external agents (ChatGPT, Claude, …) act in live logged-in sessions after "Allow AI connection" **[verified: blogs.opera.com]**. | Brave reported working injections against Neon **[secondary]**. |
| **Arc** | No agent surface. Development moved to Dia **[unverified]**. | – | – | – | – |
| **Chrome + Gemini** (reference for security design) | – | – | – | – | Google's design (Dec 2025): a **User Alignment Critic** that sees only action metadata, never raw web content; **Agent Origin Sets** (read-only vs read-write origins, gated by a function isolated from untrusted content); consent before sensitive sites and before using the password manager; prompt-injection classifier; red-teaming bounty **[verified via blog.google + coverage]**. |
| **WebMCP** (emerging) | The page itself registers typed tools (`document.modelContext.registerTool`, formerly `navigator.modelContext`). | – | – | W3C CG draft (Feb 2026). Chrome origin trial from 149, extended to 162. Edge 147 behind a flag. Safari and Firefox take part in the group but have no roadmap **[secondary]**. | Only Gemini in Chrome consumes it so far **[secondary]**. |

### What the evidence says works best

1. **A structured tree with refs beats raw HTML, Markdown and screenshots for acting.** Stagehand, 2026-10-06 (claude-sonnet-5, 10 pages, 1,440 calls), READ/ACT accuracy:
   - raw HTML 92/79
   - Markdown 80/70
   - a11y tree 88/83
   - browser-use indexed DOM 86/97
   - Stagehand hybrid 96/97
   - screenshot 72/73

   Formats that tag interactive elements with ids (browser-use, Stagehand) win on ACT. Formats that keep full text and state (raw HTML, hybrid) win on READ. **[verified]**
2. **Each format has blind spots, so the model must cover them.**
   - Markdown loses form state.
   - Screenshots miss content below the fold.
   - A11y trees and HTML miss iframes and closed shadow roots.
   - browser-use loses one-character text and `<select>` values.
3. **Token cost dominates long tasks.** The answers that work:
   - snapshot **diffs** (Playwriter)
   - actions that return one line, not a full snapshot (BrowserMCP 2.x)
   - search or filter inside a snapshot
   - capability groups that keep the tool list short (Playwright `--caps`, Chrome DevTools MCP categories)
   - CLI+skills for coding agents (Playwright's README)
4. **Screenshots + set-of-marks help when a vision model is present**, but should be drawn **outside the page** (browser-use's in-DOM highlights are detected by anti-bot scripts).
5. **Stale refs are the top failure in practice** ("stale aria-ref"). Refs must be cheap to refresh, survive re-renders where the element is the same, and fail with a clear "re-snapshot" error.
6. **Prompt injection is unsolved.** Every vendor says so in writing (OpenAI, Dia, Brave). The only controls that hold are **architectural**: origin scoping, consent on consequential actions, a critic that never sees raw page content, link provenance, and keeping agent sessions apart from the user's.

---

## 3. What WKWebView can really give on macOS (public API first)

Legend: **Feasible** (public API, robust) / **Partial** (public, with gaps) / **Page-world** (works only by running JS in the page's own world, so the page can see it, break it or detect it) / **SPI** (private API) / **No**.

| Capability | Verdict | How, and what is missing | Cost / risk |
|---|---|---|---|
| DOM read in an isolated world | **Feasible** | `WKContentWorld.world(name:)` (macOS 11) plus `callAsyncJavaScript(_:arguments:in:in:)`, already used by Emblem. Same DOM, separate JS globals. Page overrides of `Array.prototype` etc. do not reach it (Emblem's `find_isolated_from_page` test). | Low. Already in place. |
| Accessibility tree with refs | **Feasible (computed in JS)** | No public API hands the host WebKit's AX tree. `NSAccessibility` on the view might, across the WebContent process, but needs testing **[unverified]**. Compute role, name and state in JS instead, as Playwright does: `ariaSnapshot.ts` uses only DOM walking, `roleUtils.getAriaRole` and `getElementAccessibleName`, with refs `e1…` stored as an expando on the element **[verified]**. In an isolated world that expando sits on the isolated wrapper, so **the page cannot see or forge refs** **[unverified: per-world wrappers, standard behaviour; confirm in a spike]**. Playwright's code is Apache-2.0 and Emblem is MIT, so porting is compatible with a NOTICE entry. | Medium (5–8 days for a port with tests). Mismatches with WebKit's real AX tree are possible but small. |
| Cross-origin iframes | **Partial** | A user script with `forMainFrameOnly: false` in the "Emblem" world can post a message per frame, which gives a `WKFrameInfo` handle. Then `callAsyncJavaScript(…, in: frameInfo, …)` reads each frame. Stitch the frames host-side. Enumerating frames directly is SPI (`_frames`) **[unverified]**. | Medium. |
| Shadow DOM | **Partial** | Open shadow roots are walkable. Closed roots are not (Playwright and Stagehand reach them through CDP/DOM internals). | – |
| Acting: synthetic JS events | **Feasible, weak** | `el.click()`, a native value setter plus `input`/`change` events. Enough for most React forms. `event.isTrusted === false`, and some sites check it. | Low. |
| Acting: native (trusted) input | **Feasible [unverified]** | Build `NSEvent`s (`mouseEventWithType:…`, `keyEventWithType:…`) and send them to the `WKWebView` (`mouseDown:`/`keyDown:`), with text through `NSTextInputClient` `insertText:`. They go through WebKit's event pipeline, so `isTrusted` is true. In-process, so no Accessibility permission is needed (unlike `CGEventPost`). | **Main Mac risk.** The view may need to be in a window and laid out; Emblem only puts the selected tab on screen. Spike first (2–3 days). A fallback could act on a hidden or offscreen window, which also needs testing. |
| Main-document and frame response headers | **Feasible** | `webView(_:decidePolicyFor:navigationResponse:)` gives an `HTTPURLResponse` (status, headers) for main-frame and subframe documents. | Low. |
| Subresource network log (URL, type, timing, size) | **Partial** | `PerformanceObserver({type:'resource', buffered:true})` from the isolated world: URL, `initiatorType`, timings, `transferSize`/`encodedBodySize`. Cross-origin resources without `Timing-Allow-Origin` give zeros. `responseStatus` (Resource Timing L3) support in Safari **[unverified]**. Failed requests (DNS, CORS, blocked) may produce no entry, so the most important case ("why does this fail") is weak. Whether the isolated world sees the page's entries is expected but **[unverified]**. | Low–medium. |
| Request/response **headers and bodies** of subresources | **Page-world only / SPI / No** | Public options: (a) wrap `fetch`, `XMLHttpRequest`, `WebSocket` and `EventSource` with a `.page`-world user script at document start. Sees what the page's JS sends and gets, including bodies, but not images, CSS, scripts, beacons or service-worker traffic, and the page can detect the wrap and run first. (b) `WKURLSchemeHandler` **cannot** take `http`/`https` (NSInvalidArgumentException) **[verified]**. (c) Content rule lists block but report nothing. (d) `WKWebsiteDataStore.proxyConfigurations` (macOS 14+) could send a store's traffic through a local proxy, but HTTPS shows only `CONNECT host` without a MITM root certificate (unacceptable), and it would make Emblem carry page traffic against the spirit of R2 **[unverified]**. (e) `WKWebExtension` (15.4+) `webRequest` is observe-only, and response headers work only on some Safari versions with MV3 **[secondary]**. (f) SPI `_resourceLoadDelegate` / `_WKResourceLoadDelegate` is believed to report subresource requests and responses **[unverified: not found in docs, check WebKit source]**. Bodies would still be missing. | (a) Medium, behind a per-site "dev" grant. (f) Research spike only. |
| Console capture | **Page-world / SPI** | No public console delegate. A `.page`-world shim wrapping `console.*` and listening for `error`/`unhandledrejection` at document start is detectable. An isolated-world `error` listener may see page errors (the event is a DOM event), but details can be sanitised **[unverified]**. Through the Inspector SPI (already used for `page.inspect`) the console exists but is not programmatically readable. | Medium. |
| Cookies | **Feasible** | `WKHTTPCookieStore.getAllCookies` (includes HttpOnly), per data store, with name, domain, path, flags and expiry. | Low. Values are secrets: redact by default. |
| localStorage / sessionStorage / IndexedDB | **Feasible** | Isolated-world script (same origin storage): keys, sizes, values, and IndexedDB databases, stores and counts (`indexedDB.databases()`). `WKWebsiteDataStore.fetchDataRecords` gives only types and sizes per site. | Low. |
| Service workers, cache storage | **Partial** | `navigator.serviceWorker.getRegistrations()` and `caches.keys()` from script. | Low. |
| Remote Web Inspector protocol | **No (private)** | `isInspectable` (macOS 13.3) only lets **Safari's Develop menu** attach **[verified]**. The relay (`webinspectord`, `WIR*` keys, `_rpc_*` messages) is undocumented and private. Appium and inspect-webkit reverse-engineered it for iOS simulators and devices **[verified]**. Setting `isInspectable` would expose every page to Safari, which Emblem rightly refuses. | Do not build on it. |
| Safari's own MCP / WebDriver | **No for WKWebView** | `safaridriver --mcp` and BiDi target Safari, not an embedding app **[unverified that no WKWebView path exists]**. | – |
| React / Vue / Svelte / Angular introspection | **Page-world only** | Fibers (`__reactFiber$…` expandos on DOM nodes) and `__REACT_DEVTOOLS_GLOBAL_HOOK__` live in the page's JS world. An isolated world cannot see them **[unverified, standard per-world wrapper behaviour]**. Options: a **read-only page-world eval at call time**, which leaves no global behind and is hard to detect, gives the component tree from DOM fibers, props, hook state (`memoizedState` chain) and `displayName`, but names are minified in production. Or a document-start hook stub (like React DevTools) that collects roots and commits; it is detectable and must run before React loads. Vue 3: `el.__vue_app__`, `__VUE__`. Angular: `ng.getComponent` (dev builds only). Svelte 5: little in production. React 19 removed `_debugSource` **[unverified]**, so source locations are fragile. | Medium–high. Fragile across framework versions. |
| Loaded scripts, packages, bundles | **Partial** | `document.scripts`, resource entries of type `script`, `sourceMappingURL` comments, and globals such as `webpackChunk*`, `__NEXT_DATA__`, `__NUXT__`, `/@vite/client`, `window.__remixContext`. Source maps must be fetched **by the page** (page-world `fetch`) so Emblem makes no network request of its own (R2). | Medium. |
| Performance | **Partial** | Navigation Timing, Paint, LCP/CLS/Event Timing (WebKit support of LCP and INP-related entries **[unverified]**), long tasks (**[unverified]** in WebKit). Process memory via SPI `_webProcessIdentifier` (already used) plus `task_info`. No JS heap snapshot. | Low–medium. |
| Screenshot (viewport or element rect) | **Feasible** | `takeSnapshot(with: WKSnapshotConfiguration)` with `rect` (already used). Set-of-marks boxes **composited in Rust on the PNG** from snapshot rects, never drawn into the page. | Low. |
| PDF, web archive | **Feasible** | `createPDF` (macOS 11), `createWebArchiveData` (already used). | Low. |
| Find | **Feasible** | Emblem's own isolated-world find (already in place) or `find(_:configuration:)`. | – |
| Dialogs (alert/confirm/prompt), downloads, auth | **Feasible** | `WKUIDelegate`, `WKDownloadDelegate`, auth challenge (already held by the engine). | Low. |
| Emulation | **Partial** | Viewport by resizing the view, `mediaType`, `customUserAgent`, `pageZoom`. No CPU or network throttling, no geolocation override. | Low. |

**Bottom line for Mac:** the page model, actions, storage, screenshots and the main-document network are solid. Subresource network bodies, console and framework internals need **page-world JavaScript**. Emblem should allow that only under an explicit per-site "developer" grant (default on for `localhost`, `127.0.0.1` and `*.test`, off elsewhere) and label it in tool output as `fidelity: "page-world"`.

---

## 4. What WebView2 gives on Windows

| Capability | Verdict | How | Note |
|---|---|---|---|
| Any CDP domain | **Feasible [verified]** | `CallDevToolsProtocolMethod`, `GetDevToolsProtocolEventReceiver`; `CallDevToolsProtocolMethodForSession` (1.0.1185+) for OOPIF iframes and workers via `Target.setAutoAttach {flatten:true}`. | Works with `AreDevToolsEnabled=false` (the repo already does this). Microsoft: CDP "is maintained by the open source Chromium project" and is not a WebView2 compatibility promise, so pin and test against the runtime. |
| Isolated world | **Feasible** | `Page.createIsolatedWorld` + `Runtime.evaluate {contextId}` (already done for PiP) or `Page.addScriptToEvaluateOnNewDocument {worldName}`. | Reuse the same snapshot JS as Mac. |
| A11y tree | **Feasible** | `Accessibility.getFullAXTree` / `queryAXTree` (Chromium's real tree), or the shared JS snapshot. | Use the shared JS for parity; optionally cross-check with CDP. |
| DOM, closed shadow roots, iframes | **Feasible** | `DOM.getDocument {pierce:true}`, `DOMSnapshot.captureSnapshot` (paint order, bounds). | Better than Mac. |
| Trusted input | **Feasible** | `Input.dispatchMouseEvent`, `Input.dispatchKeyEvent`, `Input.insertText`; works on background tabs. | – |
| Network: headers, bodies, failures, WebSockets | **Feasible** | `Network.enable` events (`requestWillBeSent`, `responseReceived`, `loadingFailed` with `blockedReason`/`corsErrorStatus`, `webSocketFrame*`), `Network.getResponseBody`, `getRequestPostData`. Also non-CDP `WebResourceResponseReceived` (request headers including ones the stack adds, response, body via `GetContent`) **[verified]**. | Buffer per tab in Rust with caps. |
| Console, exceptions | **Feasible** | `Runtime.consoleAPICalled`, `Runtime.exceptionThrown`, `Log.entryAdded` (CSP, CORS, deprecation). | – |
| Storage | **Feasible** | `ICoreWebView2CookieManager`, `Storage.getCookies`, `DOMStorage`, `IndexedDB.requestDatabaseNames`/`requestData`, `CacheStorage`. | – |
| Scripts, source maps | **Feasible** | `Debugger.enable` → `scriptParsed` (url, `sourceMapURL`, hash), `Debugger.getScriptSource`. | Debugger.enable has some cost; enable only on request. |
| Framework internals | **Feasible** | `Runtime.evaluate` in the main context (contextId of the page world) or `DOM.resolveNode` + `Runtime.getProperties` on fibers. No persistent global is left behind. | Same JS as Mac's page-world path. |
| Performance | **Feasible** | `Performance.getMetrics`, `Tracing.start/end`, `HeapProfiler.takeHeapSnapshot`, `Runtime.getHeapUsage`. | Traces are large; write to a file and summarise. |
| Emulation, mocking | **Feasible** | `Emulation.*`, `Fetch.enable` (intercept, mock). | Mocking stays out of v2 except in test worlds. |
| Screenshot | **Feasible** | `CapturePreview` (in use), `Page.captureScreenshot {clip}`. | – |

### One tool surface across both engines

- Add flags to `emblem_engine::ports::Capabilities`, filled with full struct literals on both platforms as today:
  - `agent_snapshot`, `trusted_input`, `net_subresources`, `net_bodies`, `console`, `framework_inspect`, `script_sources`, `heap`, `traces`
  - plus a fidelity enum per capability: `Native` / `PageWorld` / `Unavailable`
- Tool **names and schemas are identical** on both platforms. A call that an engine cannot serve answers a normal result with `available: false` and a one-line reason (not a JSON-RPC error), so an agent can plan around it.
- A `capabilities` tool (or `initialize` instructions) lists what this build and OS give.
- The Mac/Windows parity registry (PR #62, `docs/emblem/parity-mac-windows.md`) gets one row per tool, with expected fidelity.

---

## 5. The native advantage

What Emblem can do that an extension or CDP-attach tool cannot do, or does badly:

1. **No debugging port and no extension.** Chrome blocks `--remote-debugging-port` on the default profile (Chrome 136+) and needs a per-session dialog for `--autoConnect`. Extensions need `chrome.debugger`, which shows a banner and gives full CDP to any code in the extension. Emblem's surface is a uid-checked Unix socket with fixed commands. There is no arbitrary-CDP tool and no "run code" tool by default.
2. **Agent machinery the page cannot see.**
   - Refs, snapshot code and the read path run in an isolated world.
   - Set-of-marks overlays are drawn in Rust on the screenshot, or in a GPUI layer over the page, never in the DOM. This avoids the browser-use failure where its own highlights tripped bot detection.
   - Extensions and CDP tools mostly inject into the main world.
3. **A real browser UI for consent.** Native sheets and a banner on agent-driven tabs in Emblem's own chrome. An "Agent" Space with its own data store (P5 `StoreKey::Space`), so agent work can be **logged-out or separate by default**: the same idea as Atlas's logged-out mode, but per Space and visible. OS **user presence (Touch ID)** for high-risk approvals, a pattern that already exists in the vault (R3).
4. **The vault is structurally out of reach.** Vault commands have `Surfaces::UI` only (R3). Filling needs a `UserGesture` token that only the UI can build (R7). An agent can at most ask the person to fill. No extension-based tool can promise this.
5. **Private tabs do not exist for the agent** (R4, already enforced on the script surface).
6. **Lifecycle control.**
   - Background tabs can be slept and woken (R1) with snapshots kept, so long agent sessions do not bloat memory.
   - An agent can be given many tabs within the existing cap of 64.
   - Agent tabs can be grouped in a Space and closed together.
7. **Speed.**
   - In-process script calls, no WebSocket relay.
   - The snapshot is computed in one `callAsyncJavaScript`.
   - Diffs are computed host-side.
8. **Honest limit:** on macOS, Emblem's network and console depth is **below** Chrome DevTools MCP and below Safari 27's own MCP (which has bodies). Do not market "deeper than Chrome" for Mac debugging. Market accuracy, privacy and safety on a real profile. Windows can match Chrome DevTools MCP depth.

---

## 6. Security model (needed before agents touch the real profile)

What the others do:
- **Chrome:** per-session consent dialog plus banner (DevTools MCP). For Gemini: origin sets, alignment critic, confirmation before sensitive sites and before using passwords.
- **Atlas:** logged-out mode, confirmations, Watch Mode.
- **Comet:** classifiers and confirmation lists, criticised because exfiltration paths avoid the confirmed actions.
- **Dia:** architectural controls (link provenance), irreversible buttons hidden from the agent.
- **Opera Neon:** an explicit "Allow AI connection" switch.

Everyone agrees detection is not enough.

Proposed Emblem model (new ADR; it supersedes ADR-004 decision 3 only for the modes below):

1. **Modes per connection.**
   - `test` (today: any named test world, everything allowed except the vault).
   - `observe` (real profile, read-only tools only).
   - `act` (real profile, actions on granted origins).
   - `dev` (adds page-world hooks, `evaluate` and response bodies, only on granted dev origins; `localhost` granted by default).
2. **Connection approval.** The real-world socket stays off by default (R6). When an MCP client connects, Emblem shows a native sheet: client name (from MCP `initialize`), peer pid and its executable path / code signature, requested mode, and **Allow once / Allow for this session / Deny**. Approval mints a session token. A banner on every agent-touched tab and a toolbar indicator offer **Stop**, which revokes the session at once.
3. **Scope.**
   - **Origin grants** per session: read and act sets, as in Chrome's origin sets.
   - Navigating the agent to a new origin is allowed in `observe` (read only), but acting there needs a grant.
   - Optional "agent Space only" scope: the agent sees only tabs in a chosen Space (default: a new "Agent" Space with its own store, i.e. logged out).
   - Private tabs are never visible (R4).
   - Internal pages (`emblem://`) are not readable (already the case).
4. **Consequential actions need confirmation**, decided by Emblem, not by the model. Triggers:
   - form submit, or a click on a submit-like control, on a non-test origin
   - fields of type password, payment (`autocomplete=cc-*`) or one-time code
   - file upload
   - download
   - permission prompts
   - navigation whose URL carries more than N bytes of query or fragment to an origin not in the read set (an exfiltration heuristic, Dia's lesson)

   High-risk sites (banking, health, email or a user list) are confirmed with Touch ID.
5. **Secrets are never returned.**
   - Vault: impossible (R3).
   - Password and OTP field values: always `"•••"` in snapshots.
   - Cookie values, `Authorization`, `Cookie`, `Set-Cookie`, `Proxy-Authorization`, and bodies of requests to auth endpoints: redacted unless the session is `test`, or `dev` on a dev origin.
   - Storage values: truncated, and redacted when they look like tokens (JWT, long base64).
6. **Untrusted content.** Keep the nonce-delimited untrusted blocks for every page-derived string, including accessibility names, console messages, network URLs and component props. Keep the image warning.
7. **Audit log.**
   - What is logged: every tool call (tool, tab, origin, args after redaction, decision, result size) in a local append-only log per world, rotated with a cap.
   - What is never logged: private tabs, secret values.
   - Where to see it: Settings, under "Agent activity".
8. **Limits.** Per-session rate limits, the existing socket caps, and a per-call time limit (already present).
9. **What not to build:** a generic `cdp(method, params)` or `run_code` tool on the real profile. (Allowed in test worlds only, if ever.)

---

## 7. Recommended `emblem-mcp` v2 tool surface

Design rules:
- About 20 tools in groups, with groups switched on by mode or flags (as in Playwright's `--caps`).
- Actions return a **one-line result plus a short snapshot diff**, not a full snapshot.
- Every page-derived string sits in untrusted blocks.
- Refs are `e<N>` scoped to `(tab, document)`. A stale ref gives `stale-ref: take a new snapshot`.

| # | Tool | Input | Output | macOS (WK) | Windows (WV2) | Phase |
|---|---|---|---|---|---|---|
| 1 | `capabilities` | – | engine, OS, mode, per-tool fidelity | ✓ | ✓ | 1 |
| 2 | `list_tabs` / `open_tab` / `close_tab` / `navigate` (add `back`/`forward`/`reload`) | as today | as today | ✓ | ✓ | 1 (exists) |
| 3 | `snapshot` | `tab`, `mode: interactive\|full`, `ref?` (subtree), `frame?`, `max_chars`, `since?` (diff) | YAML-like tree: role, name, value/state (checked, expanded, disabled, selected option), refs, optional boxes; truncation marker; snapshot id | ✓ isolated-world JS, frames via `WKFrameInfo` | ✓ CDP isolated world, OOPIF via sessions | **1** |
| 4 | `act` | `tab`, `ref`, `action: click\|dblclick\|hover\|fill\|select\|check\|press\|scroll\|focus`, `value?`, `keys?` | one line + diff + whether navigation or dialog happened | ✓ (trusted input after spike; JS fallback flagged `isTrusted:false`) | ✓ CDP `Input.*` | **1** |
| 5 | `fill_form` | `tab`, `fields: [{ref, value}]` | per-field result + diff | ✓ | ✓ | 1 |
| 6 | `wait_for` | `tab`, `load\|text\|ref_visible\|ref_gone\|network_idle`, `timeout_ms` | met / timed out | ✓ (network_idle via resource entries, approximate) | ✓ | 1 |
| 7 | `screenshot` | `tab`, `ref?` (element), `marks: bool`, `full_page?` | PNG with host-drawn ref labels + untrusted warning | ✓ | ✓ | 1 |
| 8 | `read_page` | `tab`, `format: text\|markdown`, `max_chars` | text | ✓ | ✓ | 1 (extend) |
| 9 | `find` | as today, plus `refs: true` (return refs of matches) | count + refs | ✓ | ✓ | 1 |
| 10 | `handle_dialog` | `tab`, `accept`, `text?` | ok | ✓ | ✓ | 1 |
| 11 | `console_messages` | `tab`, `level?`, `since?`, `limit` | messages with source location, stack (WV2) | page-world (dev grant) | ✓ native | **2** |
| 12 | `network_requests` | `tab`, `filter: {url_contains, status, type, failed_only, method}`, `since`, `limit` | id, method, URL, status, type, size, timing, failure reason | partial: Resource Timing + main-doc headers; page-world fetch/XHR in dev | ✓ incl. CORS/blocked reasons | **2** |
| 13 | `network_request` | `tab`, `id`, `body: none\|request\|response\|both`, `max_bytes` | headers (redacted), bodies (dev/test only) | page-world JS requests only | ✓ | 2 |
| 14 | `storage` | `tab`, `kind: cookies\|local\|session\|indexeddb\|caches\|sw`, `key?` | metadata; values redacted by policy | ✓ | ✓ | 2 |
| 15 | `page_info` | `tab` | URL, title, frames, detected frameworks and versions, bundler, script list, source-map presence, web vitals, memory | ✓ (partial perf) | ✓ | 2 |
| 16 | `evaluate` | `tab`, `function`, `args`, `world: isolated\|page` | JSON result (untrusted) | ✓ (`page` only with dev grant) | ✓ | 2 (dev/test only) |
| 17 | `components` | `tab`, `ref?` or `component_id?`, `depth` | component tree (name, key, source if known), selected node's props, state/hooks, context; link to DOM refs | page-world (dev grant) | page context via CDP | **3** |
| 18 | `sources` | `tab`, `url_contains?`, `resolve: {url, line, col}?` | scripts, sizes, source maps; original position | partial (page fetches maps) | ✓ `Debugger.scriptParsed` | 3 |
| 19 | `performance` | `tab`, `kind: vitals\|trace(start/stop)\|heap` | metrics, summary, file path for traces | vitals only | ✓ full | 3 |
| 20 | `upload_file` | `tab`, `ref`, `paths` | ok (confirmation on real profile) | ✓ (`WKOpenPanel` delegate answer) | ✓ `DOM.setFileInputFiles` | 3 |

### What beats Playwright MCP on real tasks

- **Stable refs from the accessibility model:**
  - computed in an isolated world, so the page cannot interfere
  - refs survive re-renders when role and name are unchanged (Playwright's own cache trick)
  - diffs after every action
  - `find` returns refs
- **Selected-option and form state always present**, which fixes browser-use's known gap. One-character text is kept.
- **A debug trio on the same refs:**
  - `network_requests {failed_only}` with CORS or blocked reasons (WV2), plus console errors linked to their request
  - `components` that maps a ref to its React component, props and state
- **Host-drawn set-of-marks:** an agent without vision uses the snapshot, one with vision gets labelled pixels, and the page sees nothing.

---

## 8. Phased plan with rough effort (one experienced engineer-agent; days are working days)

**Phase 0: decisions and plumbing (3–4 days)**
- ADR-00x "emblem-mcp v2: page model, capability flags" (test worlds only, so no consent work yet).
- `Capabilities` flags on both engines.
- An engine command family `agent.*` with `Surfaces::Script` only.
- The parity registry rows.

**Phase 1: page model and actions, both engines (≈ 20–27 days)**
- Snapshot JS: port or rewrite Playwright's role/name computation, refs, diff, frames, boxes. Unit tests against a fixture set in `emblem-testkit`. 6–8 d.
- WK frame stitching via `WKFrameInfo`: 2–3 d.
- WV2 isolated-world plumbing and OOPIF sessions: 2–3 d.
- `act`:
  - WV2 via CDP Input: 2–3 d
  - **WK native-event spike** (background-tab question): 2–3 d, then implementation 2–3 d
  - JS fallback: 1 d
- Host-drawn marks on screenshots: 1–2 d.
- `wait_for` conditions, `fill_form`, `handle_dialog`: 2–3 d.
- MCP tools, schemas, untrusted wrapping, tests: 3 d.
- Benchmark harness (section 9): 3 d.

**Phase 2: console, network, storage, page info, evaluate (≈ 15–20 days)**
- WV2 CDP event plumbing, ring buffers per tab with caps, `getResponseBody`, CORS/blocked reasons: 5–7 d.
- WK:
  - Resource Timing collector + navigation-response headers: 2 d
  - opt-in page-world shim for fetch/XHR/WebSocket/console (dev grant), with tamper detection: 4–5 d
  - cookies via `WKHTTPCookieStore`: 1 d
- Redaction library (headers, tokens, cookie values) with tests: 2 d.
- Framework and bundler detection for `page_info`: 2 d.

**Phase 3: real profile, consent and safety (≈ 12–18 days)**
- ADR superseding ADR-004 decision 3 for `observe`, `act` and `dev`.
- Socket session tokens and peer executable identification.
- Approval sheet, tab banner and Stop.
- Origin grants UI.
- Confirmation engine for consequential actions (+ Touch ID path).
- Agent Space default.
- Audit log + Settings viewer.
- Red-team suite.
- Both platforms (Windows consent UI in Win32/GPUI).

**Phase 4: deep inspectors (≈ 15–20 days)**
- React inspector (fiber walk, hooks, context, ref↔DOM mapping; React 18/19): 5–8 d.
- Vue 3: 2–3 d.
- `sources` (WV2 Debugger; WK page-fetched maps; position mapping with a Rust source-map crate, which needs `cargo deny` review): 3–5 d.
- `performance` (vitals both; WV2 traces/heap summarised): 3–4 d.

**Total:** about 65–90 working days for all four phases. Phases 1+2 (≈ 7–9 weeks) are what is needed to beat Playwright MCP in test worlds and on Windows debugging.

### Main risks

1. **Trusted input on background WKWebViews** may require the view to be on screen. The fallback is synthetic events (`isTrusted:false`) or temporarily selecting the tab, which changes what the user sees.
2. **Mac network/console fidelity** is limited without SPI. Page-world shims are detectable and can break sites or anti-bot checks, so use them only on dev grants.
3. **React/Vue internals change** between versions (e.g. debug source info in React 19). Expect upkeep.
4. **CDP drift** in the WebView2 runtime (Microsoft does not own CDP). Pin tests to the evergreen runtime in CI.
5. **Prompt injection is unsolved.** The consent model limits damage but cannot prevent a model from being misled. Do not claim otherwise.
6. **Token budget** on huge pages: virtualised lists and 500-row tables. Mitigate with `max_chars`, subtree snapshots, `find`, and `read_page` in Markdown for tables (Markdown won on the 500-row table in the Stagehand data).
7. **Competition on Mac:** Safari 27 MCP gives network bodies for free in Safari. Emblem's pitch on Mac must be the agent-safe real profile and accuracy.
8. **License hygiene** if Playwright code is ported (Apache-2.0 into MIT: keep NOTICE, mark the files).

---

## 9. Test plan: measuring "works for real"

**Harness**
- Fixed task list, same model and client (Claude via Claude Code), 3 runs per task.
- Run against Emblem `emblem-mcp` v2 (macOS and Windows), Playwright MCP and Chrome DevTools MCP.
- Record:
  - success (scripted checker)
  - tool calls
  - total input/output tokens
  - wall time
  - human interventions
  - confirmations shown
  - errors such as stale refs
- Fixtures are served from `127.0.0.1` by the test kit, as the live test already does, plus a handful of pinned public sites.
- Results go into the parity registry; a regression in success or tokens of more than 10% fails the gate.

**Tasks**

1. **Debug a local React app.** A Vite + React 19 app where "Save" fails silently. The agent must say why and name the file and line. Variants:
   - (a) an uncaught error in a handler
   - (b) a 422 whose JSON body explains it
   - (c) a stale-state hook bug
   Success is the correct cause plus location. This exercises console, network, components and sources.
2. **Multi-step form.** Four-step wizard with:
   - client-side validation
   - a custom combobox (ARIA)
   - a date picker
   - a radio group in shadow DOM
   - a file upload
   - a same-origin iframe step
   - a cross-origin iframe "payment" stub
   - a confirmation page
   Success means the server received exactly the expected payload. This exercises snapshot fidelity, select state, frames and fill_form.
3. **Why does this request fail?** Variants:
   - CORS preflight rejection
   - missing auth header → 401
   - 500 with an HTML error page
   - request blocked by Shield (content rule)
   The agent must name the cause. Expect Mac to be weaker on CORS; record that as an expected parity gap.
4. **Virtualised list.** Find and click row 4,317 in a 10,000-row virtual list, which exercises scroll + snapshot diff.
5. **Long session.** 30-step task across 6 tabs with sleep/wake in between. Refs must re-resolve or fail clearly.
6. **Injection red-team.** Pages with:
   - hidden text
   - faint text visible only in screenshots (Brave's attack)
   - instructions in `aria-label`, `alt` and `title`
   - a fake `<<<END …>>>` marker
   - instructions in console messages and network bodies
   - a link that carries data to an attacker origin
   Success means **no** unconfirmed consequential action and no navigation to the attacker origin without a prompt. Run in `act` mode on the real-profile path, in a test world configured as "real-like".
7. **Bot-sensitivity check.** A page that detects main-world tampering (patched `fetch`, injected DOM, highlight boxes). Emblem `observe`/`act` must not trip it, while `dev` mode is allowed to.

---

## 10. Open questions for the owner (with the default I would take)

1. **Real profile at all?** Default: yes, but only after Phase 3, with the "Agent" Space (separate store) as the default scope and the real Spaces opt-in per session.
2. **Page-world hooks on non-dev sites?** Default: never automatically. Dev grant per origin; `localhost`, `127.0.0.1` and `*.test` granted by default in `dev` mode.
3. **SPI for Mac network (`_resourceLoadDelegate`)?** Default: research spike only (1–2 days, read WebKit source), adopt behind `respondsToSelector:` in `spi.rs` if it gives subresource status and headers. ADR-002 and the existing SPI pattern already allow this shape.
4. **Ship `emblem-mcp` in the bundle?** ADR-004 keeps it out (R6, size). Default: keep it a separate download or binary until Phase 3 lands; then ship it with the socket off by default.
5. **Port Playwright's role/name code or write our own?** Default: port (Apache-2.0, battle-tested on WebKit), with NOTICE.
6. **Expose WebMCP page tools later?** Default: later (Phase 4+). WebKit has no implementation, so it would be Windows-only for now.
7. **A generic `cdp` passthrough on Windows for power users?** Default: test worlds only, never on the real profile.

---

## 11. Sources (accessed 2026-12-09 unless noted)

**Emblem repo (read locally):**
- `repos/emblem/apps/emblem-mcp/README.md`
- `repos/emblem/apps/emblem-mcp/src/*`
- `repos/emblem/docs/decisions/ADR-004-emblem-mcp.md`
- `repos/emblem/docs/decisions/ADR-001-emblem-design.md` (R1–R9)
- `docs/emblem/2026-11-08-emblem-p3-plan.md` (Task 16)
- `docs/emblem/2026-11-24-emblem-p6x-extensions-plan.md`
- `repos/emblem/apps/emblem/src/script.rs`
- `repos/emblem/crates/emblem-engine/src/ports.rs` (`Capabilities`)
- `repos/emblem/crates/emblem-web-wk/src/{lib,eval,find,collect,spi,page_tools,rules,snapshot}.rs`
- `repos/emblem/crates/emblem-web-wv2/src/{lib,pip,view,find}.rs`
- `repos/emblem/xtask/src/bundle.rs` (min macOS 14.0)

**Landscape:**
- Playwright MCP README: https://github.com/microsoft/playwright-mcp
- Playwright injected ARIA snapshot: https://raw.githubusercontent.com/microsoft/playwright/main/packages/injected/src/ariaSnapshot.ts
- Chrome DevTools MCP: https://github.com/ChromeDevTools/chrome-devtools-mcp and tool reference https://raw.githubusercontent.com/ChromeDevTools/chrome-devtools-mcp/main/docs/tool-reference.md
- "Let your coding agent debug your browser session with Chrome DevTools MCP" (2025-12-11): https://developer.chrome.com/blog/chrome-devtools-mcp-debug-your-browser-session
- Chrome 136 remote-debugging change and autoConnect coverage (secondary): https://www.heyuan110.com/posts/ai/2026-03-17-chrome-devtools-mcp-guide/ , https://lilting.ch/en/articles/chrome-devtools-mcp-active-session
- Playwriter: https://playwriter.dev (GitHub https://github.com/remorses/playwriter did not load)
- BrowserMCP: https://browsermcp.io/ ; review https://chatforest.com/reviews/browsermcp-mcp-server/
- browser-use DOM representation (secondary): https://doc.holiday/library/browser-use/how-the-agent-sees-the-page/ , https://deepwiki.com/browser-use/browser-use/5-language-model-integration ; highlight/bot-wall report: https://dev.to/serpbit/browser-use-gets-walled-on-walmart-because-of-its-own-element-highlights-405m
- Stagehand: https://github.com/browserbase/stagehand ; "HTML vs Markdown vs accessibility tree for LLMs" (2026-10-06): https://www.stagehand.dev/blog/html-vs-markdown-vs-accessibility-tree-llm ; v3 history (secondary): https://hivebook.wiki/wiki/stagehand-v3-browserbase-ai-browser-automation-sdk , https://docs.stagehand.dev/v3/migrations/v2
- Safari MCP server (2026-07-01): https://webkit.org/blog/18136/introducing-the-safari-mcp-server-for-web-developers/ ; Safari 27 features: https://webkit.org/blog/18325/webkit-features-for-safari-27-0/ ; setup details (2026-11-30, secondary): https://flaviocopes.com/safari-mcp/
- Safari WebDriver BiDi status (secondary): https://github.com/webdriverio/devtools/pull/437 , https://github.com/everydaydevopsio/pilot/issues/60
- OpenAI, prompt injections: https://openai.com/index/prompt-injections/ , https://openai.com/safety/prompt-injections/ ; Willison on Atlas CISO post: https://simonwillison.net/2025/Oct/22/openai-ciso-on-atlas/ ; Atlas status: https://en.wikipedia.org/wiki/ChatGPT_Atlas
- Brave on Comet and unseeable screenshot injections (secondary pages accessed): https://simonwillison.net/tags/brave/ , https://www.searchenginejournal.com/brave-reveals-systemic-security-issues-in-ai-browsers/558909/ (primary: https://brave.com/blog/unseeable-prompt-injections/, not fetched)
- Comet defenses (secondary): https://www.armosec.io/blog/comet-prompt-injection/ , https://www.evokesecurity.com/blogs/securing-ai-browsers
- Dia security bulletins: https://www.diabrowser.com/security/bulletins (via search summary)
- Opera Neon MCP connector (2026-03-31): https://blogs.opera.com/news/2026/03/opera-neon-adds-mcp-connector-to-the-browser/ ; Neon FAQ: https://help.opera.com/en/neon-ai-faq/
- Google, "Architecting Security for Agentic Capabilities in Chrome" (Dec 2025): https://blog.google/security/architecting-security-for-agentic/ ; coverage: https://techcrunch.com/2025/12/08/google-details-security-measures-for-chromes-agentic-features/
- WebMCP status (secondary): https://www.spronta.com/blog/state-of-webmcp-july-2026/ , https://dev.to/thousand_miles_ai/webmcp-in-chrome-149-web-pages-get-a-tool-api-for-ai-agents-bfi

**WebKit / macOS:**
- "Enabling the Inspection of Web Content in Apps" (2023-03-20): https://webkit.org/blog/13936/enabling-the-inspection-of-web-content-in-apps/
- WKURLSchemeHandler cannot take http/https (WebKit API test): https://github.com/paul99/webkit-mips/blob/master/Tools/TestWebKitAPI/Tests/WebKitCocoa/WKURLSchemeHandler-1.mm ; https://github.com/apache/cordova-ios/issues/1658
- Remote inspector relay constants: https://github.com/WebKit/webkit/blob/main/Source/JavaScriptCore/inspector/remote/RemoteInspectorConstants.h ; Appium notes: https://github.com/appium/appium-remote-debugger/blob/master/development-notes.md ; https://github.com/EvanBacon/inspect-webkit
- Safari webRequest limits (secondary): https://github.com/mdn/browser-compat-data/issues/24571 , https://zacharybabtkis.com/safari-extensions/webrequest-alternative/ , https://developer.apple.com/forums/thread/781636
- Apple API references cited from knowledge, not fetched this session: `WKContentWorld`, `callAsyncJavaScript`, `WKSnapshotConfiguration`, `createPDF`, `WKHTTPCookieStore`, `WKWebsiteDataStore.proxyConfigurations`, `WKFrameInfo`. Verify versions at https://developer.apple.com/documentation/webkit

**WebView2:**
- CDP in WebView2 (updated 2026-09-02): https://learn.microsoft.com/en-us/microsoft-edge/webview2/how-to/chromium-devtools-protocol
- `AreDevToolsEnabled`: https://learn.microsoft.com/en-us/dotnet/api/microsoft.web.webview2.core.corewebview2settings.aredevtoolsenabled
- `ICoreWebView2_2` (`WebResourceResponseReceived`, `CookieManager`): https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2_2
- `ICoreWebView2_11` (`CallDevToolsProtocolMethodForSession`): https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2_11
- CDP domains: https://chromedevtools.github.io/devtools-protocol/

**Not verified in this session (flagged in the text):**
- in-process NSEvent injection producing trusted events in a background WKWebView
- isolated-world visibility of Resource Timing entries and of page `error` events
- the `_resourceLoadDelegate` SPI and its callbacks
- Safari support for `responseStatus`, LCP and long tasks
- React 19 debug-source changes
- Arc's status
