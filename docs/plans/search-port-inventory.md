# Search: feature and port inventory

- **What this is:** the functional spec for Emblem, taken from the Search macOS browser. It covers what Search does, what it stores, what it sends over the network, and what tricks it relies on. It does not describe how Search is built, and Emblem does not copy that.
- **Source read:** `repos/Search` as checked out on 2026-11-06 (version 1.0.9 plus Unreleased). It has 142 Swift files and about 77.6k lines. The README says "~42k"; that figure is out of date. The repo also has `Engine/search-ai-engine.cpp`, `bench`, `bench-mcp`, `Search.sdef`, the entitlements, `build.sh`, and CHANGELOG/ROADMAP/NOTES.
- **Method:** I read the file-top comments, the type and function names, every hard-coded URL, every `Store.file`, every settings key, every private selector and `dlsym`, and the CHANGELOG security entries. Deeper reads were only spot checks. Claims marked **(guess)** were not checked in code.
- **Paths:** `S/` stands for `Sources/Search/`. File references are `S/File.swift:line`.
- **Difficulty scale:** easy = plain logic or files. medium = needs an engine hook such as a script world, a request filter or a data store. hard = depends on deep platform or WebKit-only behaviour.
- **Portability column:** whether the feature can work on WebView2 (Windows) and WPE WebKit (Linux).

---

## 1. Feature areas

Default on/off comes from `S/Prefs.swift:660-840`, where "always" means there is no switch. Since the Settings rework on 24 Oct 2026, several features are always on (`S/Prefs.swift:197,274,503,523,571,636`).

| # | Area | Files | What it does for the user | Apple/WebKit APIs | Default | Port difficulty | Win/Linux? |
|---|---|---|---|---|---|---|---|
| 1 | App shell, windows, window chrome | `App`, `Browser` (7.6k lines, per-window model), `Windows`, `WindowTitle`, `Lights`, `Stage`, `Plate` | Several windows (⌘N), each with its own row of tabs. Settings, history and bookmarks are shared through `Shared`. Title bar hidden, traffic lights placed by hand, frames restored. Window named after the front page; a private tab gives only "private". ⇧⌘W closes a window. | NSWindow, NSHostingView, SwiftUI scenes. Hiding the toolbar gives macOS 26 the smaller 17.5pt corner radius (`S/Lights.swift:1-20`) | always | easy (UI) | yes. Traffic-light work is mac-only and not needed elsewhere |
| 2 | Tabs core and tab row | `Tab` (3.1k), `TabBar`, `Side`, `SideIcons`, `Fold`, `TabDrag`, `TabShortcutHint`, `AtRest`, `AtRestLine`, `Registrable` | Tabs run across the top or down the left/right (⇧⌘S), with an icons-only column option. ⌘S folds the column and it slides back on edge hover. Drag to reorder. Middle-click closes. Tabs can be renamed and muted. ⌘-hold shows numbers. The front tab shows its registrable domain in ink, the subdomain dimmed, with "Not secure" for http and punycode for look-alike names. | WKWebView per tab. `WKWebViewConfiguration` (`S/Tab.swift:88-130`). Public suffix via private `_CFHostIsDomainTopLevel` (`S/Passkeys.swift:612`) | top row; side column optional; icons-only off | medium | yes. Needs a PSL crate in place of CFNetwork |
| 3 | Session, sleeping, auto-close | `Session`, `Sleep`, `Closing`, `Trim`, `Tab.sleep` | Tabs from last session restore without loading. An unused tab sleeps after 30 min (Sooner 10 min, Later 2 h); memory pressure shortens the wait to 5 min, or to 0 when critical. A sleeping tab keeps a snapshot and its back/forward state. "Keep this site awake" exists. Optional Arc-style auto-close after 12h/1d/1w/1m. Optional "start with a fresh window". Optional quit confirmation. | `WKWebView.interactionState` (`S/Tab.swift:1450,1661`), `takeSnapshot`, `DispatchSource.makeMemoryPressureSource` (`S/Sleep.swift:97`), `malloc_zone_pressure_relief` (`S/Trim.swift:46`) | sleep on (`tabs.sleep`); auto-close never; fresh window off; lazy background links off (`tabs.lazy`) | medium | partial. WebView2 has `TrySuspendAsync` and memory targets but no portable restore of `interactionState`. WPE has `WebKitWebViewSessionState` (yes) |
| 4 | Pins and tab groups | `Pins`, `PinDrop`, `TabGroup`, `TabGroups` | Pinned tabs shrink to a letter or icon, and are the same in every window (`pins.json`). Each window has its own live page per pin. A pin can go "home" (back to the page it was pinned at). Pins can be shown as rows (Arc tiers). Drag tabs across the pin line. Pins can be shared across spaces. Named, collapsible groups; Fold All Groups. | none special | groups always; pins-as-rows off; pins keep their site on; shared pins (`sharesPins`) always | easy | yes |
| 5 | Spaces, profiles, profiles-in-one-window | `Spaces`, `SpaceSwipe`, `Profiles`, `OneWindow` | Spaces are separate sets of tabs, each with an icon or colour, optionally its own cookie store, optionally its own downloads folder. Switch with ⌃1-9, a two-finger swipe, or the mouse side buttons. Profiles keep separate spaces, cookies, history and bookmarks; one profile per window. One-window mode swaps whole windows in place, Arc-style. | `WKWebsiteDataStore(forIdentifier:)` (`S/Spaces.swift:182`, `S/Profiles.swift:87`), `WKWebsiteDataStore.remove(forIdentifier:)` | spaces off (`spaces`). Profiles stay hidden until a second one is made. One-window off | medium | yes. WebView2 `CoreWebView2Profile` (named profile per store); WPE `WebKitNetworkSession` with its own data dirs |
| 6 | Split view | `Split`, `SplitTabItem`, `SplitView`, `PaneStage` (1k) | Two tabs side by side in one row slot. Divider drag, focus outline, ⌥⌘N, ⌃⌘←/→. Pairs and their sizes are saved with the space. "Open Link in Split View" is in the link menu. The file format allows a vertical axis and more than two panes later. | Lays out AppKit WKWebViews directly in an NSView that is never rebuilt | always | medium (re-parenting native views) | yes |
| 7 | Address field and suggestions | `Omnibox`, `Address`, `AddressCommands`, `History` (completion), `Fuzzy`, `Keyword`, `Engine`, `EngineSuggest`, `SiteSearch`, `TabOffers` | One field for addresses and searches, inline completion from history, typo tolerance (byte-level fuzzy), bookmarks, open tabs (⌘K) and site shortcuts ("yt cats"). Arc-style site search: type "red", press Tab, and a chip searches Reddit. OpenSearch is learned from visited sites. Past searches on a site are offered. 8 engines plus a custom one. Optional engine suggestions. Optional app commands ("settings"). An address with credentials in it is never shown on ⌘L. | none special (`URLSession` for suggestions) | site search always; engine suggestions off (`search.suggest`); commands off (`commandbar`); floating ⌘T off (`newtab.floating`) | easy | yes |
| 8 | Peek, small window, tab switcher | `Peek`, `Little`, `TabSwitcher`, `Links` | Shift-click opens a peek panel over the page, which can be kept as a tab. "Little" opens links from other apps in a small window with "Open in Search". ⌃Tab shows recent tabs as pictures, with ⌃W/⌃R/⌃M/⌃O acting on the chosen card. | `takeSnapshot`; Apple Events for `http(s)` links (`S/Links.swift`) | peek on (Shift-click); Little off (`links.little`); switcher keys always | medium | yes. Default-browser registration is per OS |
| 9 | Site card, permissions, dialogs | `SiteCard`, `PageQuestions`, `Dialogs`, `Notifications`, `SiteLocation`, `BlockedPopups`, `PopupGesture`, `StatusLine` | Click the tab to see the connection, certificate, zoom, autoplay, video-floats and keep-awake. Camera, mic, notifications and location are asked on a card, per origin (`capture.*`). Popups need a real gesture; blocked ones are listed beside the tab title with Open and Always Allow. Alert, confirm, prompt, basic auth and cert warnings use system sheets; a background tab's sheet waits until you visit it. Hovered link shown at the bottom. | `WKUIDelegate` and media-capture permission. Web notifications through private WebKit C functions via `dlsym` (`S/Notifications.swift:309`) plus `UNUserNotificationCenter`. Geolocation through a WebKit C provider via `dlsym` (`S/SiteLocation.swift:38`) plus CoreLocation. Cert viewer from SecurityInterface | notifications ask on; popup windows (`tabs.popupWindows`) off; status line on (`links.show`) | medium | yes/partial. WebView2 has `PermissionRequested`, `NotificationReceived`, `NewWindowRequested.IsUserInitiated`, `ScriptDialogOpening`. WPE has `permission-request`, `show-notification`, `script-dialog`; geolocation needs geoclue |
| 10 | Shield (content blocker) and YouTube ads | `Shield`, `YouTubeAds` | Blocks third-party ad and tracker requests in the network layer. About 44 hand-picked domains plus a short cosmetic list of whole-class ad slots (`S/Shield.swift:45-75`); this is **not** EasyList. Can be paused per site (`shield.paused`). On YouTube hosts only, a page-world script removes `adPlacements`, `adSlots`, `playerAds` and `adBreakHeartbeatParams` from player JSON. | `WKContentRuleListStore` with identifier `office-shield` (`S/Shield.swift:144`), compiled once. `WKUserContentController.add/remove` on each navigation | on (`shield`) | medium | partial. WPE has `WebKitUserContentFilterStore`, same JSON format: yes. WebView2 has no rule lists; options are `WebResourceRequested` filters (per-request host round trip) and/or `TrackingPreventionLevel` |
| 11 | Privacy signals and clean links | `Privacy`, `CleanLink`, `Store` (ITP and cookie policy) | Sends Global Privacy Control (`Sec-GPC: 1` and `navigator.globalPrivacyControl`). Strips click IDs (gclid, fbclid and so on) before load. "Copy Clean Link" strips utm_ and similar but leaves signed URLs alone. A "Prevent cross-site tracking" switch (WebKit ITP); off also sets the cookie policy to Always. | `setGlobalPrivacyControlEnabled:` (`S/Privacy.swift:51`); feature flag `FilterLinkDecorationByDefaultEnabled` via `_features`/`_setEnabled:forFeature:` (`S/Privacy.swift:94-103`); `_setResourceLoadStatisticsEnabled:` and `_setCookieAcceptPolicy:` (`S/Store.swift:75,88`) | GPC on; click IDs on; ITP on; private tabs always get GPC and click-ID stripping | medium | partial. WebView2 has no GPC, so inject the header and the JS property yourself; strip click IDs in `NavigationStarting`. WPE has ITP (`set_itp_enabled`); GPC is unknown **(guess)** |
| 12 | Curtain (hidden elements) | `Curtain`, `Hidden` | ⇧⌘H, then click an element to hide it forever on that site. Hidden elements are selectors stored per host, injected as a stylesheet at document start so nothing flashes. ⇧⌘U lists them; hovering a row shows and outlines the element. Not remembered in private tabs. | `WKUserScript` at document start in an isolated world (`S/Tab.swift:1066,1164`); `WKScriptMessageHandler` | always available | medium | yes. WPE has `webkit_user_style_sheet`. WebView2 has `AddScriptToExecuteOnDocumentCreated` but no isolated world (see §5) |
| 13 | Reading mode | `Reader` (594), `Markdown` (1k) | ⇧⌘R shows the article only. Uses a "most prose, fewest links" heuristic. Can optionally read a site's markdown twin (`<link rel=alternate type=text/markdown>`, same origin, 4 MB cap) and render it with its own CommonMark+GFM renderer. Has its own light/dark style. | JS only | available; twins off (`reader.twins`); follows window look off | easy | yes |
| 14 | Dusk (dark pages) | `Dusk`, `DuskColours` | Darkens sites that have no dark theme. Measures page colours before first paint, then writes a dark twin of every colour rule using `oklch(from … )` relative colours; pictures are untouched. Falls back to a filter invert before macOS 15. Per-site list (`dusk.sites`, `dusk.mode`). | JS/CSS in an isolated world; WebKit has no forced-dark (`-apple-color-filter` is not parsed) | off (`pages.dusk`) | medium | yes. Chromium also has native force-dark via browser args |
| 15 | Floating video, PiP and media | `Float` (1.4k), `NativePiP`, `LiveRate`, `MediaKeys`, `FullScreenEscape` | ⇧⌘P moves the whole live WKWebView into an always-on-top panel and CSS-isolates the video, because WebKit refuses PiP without a real gesture. Auto-float when leaving a video tab; flick to corners. Native system PiP is an option. Workarounds: live-stream rate 1 played as 1.0001 to avoid CoreMedia audio rebuilds; paused media muted after 10 s so the media keys go back to other apps. Optional double-Esc to leave full screen. Optional click-to-play video. | NSPanel; `_doAfterNextPresentationUpdate:` (`S/Float.swift:997`); `_setAllowsPictureInPictureMediaPlayback:` (`S/NativePiP.swift:37`); `_setPageMuted:`/`_mediaMutedState`/`_setAutoplayPolicy:` (`S/Tab.swift:179-238`); Now Playing | float-on-leave on; flicks on; style = own window; Esc-twice off; wait-for-click off (`media.click`) | hard | partial. Re-parenting a live engine view: WebView2 `put_ParentWindow` yes; WPE depends on the embedder **(guess)**. LiveRate and MediaKeys are WebKit/macOS-only fixes; Chromium handles SMTC itself |
| 16 | Find on page | `Find`, `PageFind` (829) | ⌘F pill showing "3 of 17", with case and whole-word options. Matches are built in an isolated world so the page cannot read the query or swap `RegExp`/`Range`. | `WKContentWorld` "Search" (`S/Tab.swift:24`) | always | medium | yes. Native find (`CoreWebView2Find`, `WebKitFindController`) is an alternative |
| 17 | Translate page | `Translate` (1.1k) | On-device translation. Text, title, alt, placeholder and aria-label are read from all frames and open shadow roots, translated by Apple's Translation framework, and written back into the same nodes (works with React). Language detected per block. A MutationObserver follows changes. "Always translate <lang>" and Show Original. | `Translation` framework (macOS 15+), `NaturalLanguage` | always available; "always" list empty (`PageTranslator.alwaysKey`) | hard | mac-only engine. The DOM side ports; the translator would need e.g. Bergamot/Firefox Translations models **(guess)** |
| 18 | Bookmarks | `Bookmarks` (1.7k), `BookmarksBar`, `BookmarksFile` | Folder tree in its own panel with drag-in and right-click. ⇧⌘B adds. Optional bookmarks bar. Shown in address suggestions. Netscape HTML import/export. | none | panel always; bar off (`bookmarks.bar`) | easy | yes |
| 19 | History | `History`, `Recall`, `Fuzzy` | ⌘Y panel, search, remove lines, Clear History (which also clears icons and download addresses). Ranked by frequency and recency, capped at 2,000 entries (`S/History.swift:640`). The query string counts toward a page's identity. Saved shortly after each visit, not on every change. | none | always | easy | yes |
| 20 | Downloads | `Fetching`, `Loot`, `DownloadsFloat`, `LocalText`, `ImageMenu` | ⇧⌘J list with pause/resume (resume data lives in memory only), progress on the Dock and in Finder, Copy Address, per-space folder, ask where to save, panel/float/tab display. Local text files open as text whatever their extension. Its own image menu (Copy Image and Download Image both work). Private downloads are never listed. | `WKDownload` and resume data, Dock tile, `NSPasteboard` | ask off (`downloads.ask`); button off (`downloads.button`); opens in a tab (`downloads.open`) | medium | yes/partial. WebView2 `DownloadStarting` with Pause/Resume. WPE `WebKitDownload`; resume not available **(guess)** |
| 21 | Passwords and autofill | `Vault`, `Passwords`, `Accounts`, `Forms` | Offers to save a sign-in once it has worked. Saved accounts (and passkeys) appear under the field when you click it; nothing is ever auto-filled. Handles username-first and password-only forms. Fills through the native value setter and fires real input events. Showing or copying a password needs Touch ID; a copy is hidden from clipboard managers and cleared after 90 s. http-saved and https-saved are kept apart. | Keychain `kSecClassInternetPassword` (`S/Vault.swift:100-230`), LocalAuthentication | save on, fill on (`passwords.save/fill`) | medium | partial. Windows Credential Manager or DPAPI with Windows Hello; Linux Secret Service (libsecret). Form detection JS ports as is |
| 22 | Passkeys and security keys | `Passkeys` (1.2k) | Search runs the WebAuthn ceremony itself instead of WebKit, because WebKit's conditional-mediation request can wedge AuthenticationServicesAgent until reboot (`S/Passkeys.swift:1-35`). Overrides `navigator.credentials` in the page, writes clientData from the frame origin WebKit reports, and lists passkeys under the field. | `ASAuthorizationWebBrowserPublicKeyCredentialManager`; entitlement `com.apple.developer.web-browser.public-key-credential` (`Search.passkeys.entitlements`) | on if entitled | hard | partial. WebView2/Chromium does WebAuthn natively through Windows Hello, so nothing to port there. WPE has no platform authenticator **(guess)**; would need libfido2 |
| 23 | Apple Passwords | `ApplePasswords`, `ApplePasswordsProtocol`, `ApplePasswordsOffer`, `ApplePasswordsSettings` | Shows iCloud Keychain accounts under sign-in fields. Runs Apple's `PasswordManagerBrowserExtensionHelper` (checked to be Apple-signed) and claims to be the iCloud Passwords Chrome extension. Pairing is SRP-6a (RFC 5054 3072-bit, SHA-256) with a 6-digit code, then AES-GCM. The key is kept in memory only. Never in private tabs, over http or in frames. | Native-messaging-style pipe; CryptoKit; `SecStaticCodeCheckValidity` | off (`passwords.apple`) | hard (unofficial protocol) | mac-only. iCloud for Windows ships a similar helper **(guess)** |
| 24 | Import from other browsers | `Import` (1.6k), `ImportArc`, `ImportFile`, `ImportPanel`, `ImportRecord` | One sheet for passwords, bookmarks, history and extensions from Chrome (and Beta/Dev/Canary), Dia, Arc, Brave, Edge, Vivaldi, Opera/GX, Helium and Comet; history and bookmarks from Firefox and Zen (plus Firefox logins via key4.db/logins.json); Arc spaces and pins from `StorableSidebar.json`; files (.html bookmarks, .csv passwords, Safari export ZIP). Remembers what came from where so "Replace" can undo. | SQLite3; Keychain "<Browser> Safe Storage" (PBKDF2-SHA1, AES-128-CBC "v10", `S/Import.swift:570-611`); CommonCrypto | on demand (also in Welcome) | medium | partial. Windows Chromium keys use DPAPI, and Chrome 127+ app-bound "v20" encryption blocks third-party reads **(guess)**. Linux uses libsecret or the "peanuts" key. Firefox NSS logic is the same everywhere. Safari is mac-only |
| 25 | Chrome extensions: install, run, UI | `Extensions` (2.4k), `ExtensionsUI`, `Crx`, `StoreRelay`, `ExtensionFiles`, `ExtensionPopup`, `ExtensionRedirectPolicy`, `ExtensionReturnNavigation` | Paste a Web Store link, or press "Add to Search" on the store, which hides the "Switch to Chrome" banner. CRX3 is downloaded from Google's update URL and its signature checked against the id (sha256 of the key, letters a-p). Unpacked loading with Reload. Permission diff on update. Toolbar puzzle button, pinning, popups in its own popover (25-800 pt). Pages served at `chrome-extension://<id>/`. Daily update check. Per-extension opt-in for private tabs. | `WKWebExtension`/`WKWebExtensionController`/`WKWebExtensionContext` (macOS 15.4+, `S/Extensions.swift:50`) | none installed | hard | partial/mac-only. WebView2 has `AddBrowserExtensionAsync` (Chromium subset, no store); WPE has no WebExtensions, so the runtime would have to be written from scratch |
| 26 | Extension API shims and bridges | `ExtensionShims` (5.5k), `ExtensionNative`, `ExtensionSocket`, `ExtensionFetch`, `ExtensionExternal`, `ExtensionOffscreen`, `ExtensionWorkerRecovery`, `ExtensionCapture`, `RecordingIndicator` | A prelude script injected into every extension worker, page and content script. It defines missing `chrome.*` APIs (bookmarks, history, downloads, sidePanel, offscreen, tabGroups, identity/launchWebAuthFlow, userScripts, privacy, browsingData, sessions, fontSettings, notifications, tts, search, idle, power, management, readingList, gcm/instanceID, system, topSites, debugger stubs), each answered natively. Also: native messaging from Chrome's NativeMessagingHosts folders; worker WebSockets via URLSession (fixes a WebKit deadlock); extension fetches carrying the granted site's SameSite=Lax cookies; `externally_connectable` aliased as `chrome`; desktopCapture/tabCapture via getDisplayMedia, with a recording pill. | WKWebExtension internals; `_backgroundWebView` (`S/ExtensionWorkerRecovery.swift:78`); `_displayCaptureState` (`S/ExtensionCapture.swift:335-429`); URLSession; Process | follows extensions | hard | mac-only as written. Native-messaging manifest logic ports (registry on Windows, `~/.config/*/NativeMessagingHosts` on Linux) |
| 27 | Side panel | `SidePanel` | A panel beside the page for an extension's `chrome.sidePanel` (Claude, ChatGPT, Sider…), or a website (claude.ai, chatgpt.com, gemini, perplexity built in) signed in with the space's store. Width remembered. | WKWebView in the extension's configuration | websites in panel always; closed until asked | medium | yes for websites; extension panels follow #25 |
| 28 | AI add-on (held back) | `AI`, `AIAssist`, `AIClient`, `AIEngine`, `AIPage`, `AISignIn`, `Engine/search-ai-engine.cpp`, `engine.sh` | Summarize Page and Ask About This Page. Providers: on-device Qwen3-1.7B Q4_K_M GGUF through a sandboxed llama.cpp subprocess (JSON lines over stdio, model passed as fd 3); Ollama or LM Studio on localhost; Anthropic, OpenAI, Gemini, OpenRouter (OAuth PKCE). Page text is visible text only, sent framed as data. Answers are plain text. **Not shipped:** `AI.shipped = false` (`S/AI.swift:19`). | URLSession (ephemeral, no redirects), Keychain (data-protection, service `com.officecommun.search.ai`), App Sandbox for the engine, `responsibility_spawnattrs_setdisclaim` via dlsym (`S/AIEngine.swift:380`) | off, compiled out | medium | yes. Sandbox per OS: AppContainer, or seccomp/landlock |
| 29 | Updater | `Updater` (605) | Reads a signed `appcast.json` (zipped, codesigned with team 7BYKA895MC and id `com.officecommun.search.appcast`), downloads the ZIP, checks hash and Developer ID requirement, swaps the bundle for the next launch, and never relaunches by itself. Intel has its own feed. "Install on its own" can be turned off. | `SecStaticCode*`, codesign requirement, ditto/FileManager | on (`Updater.installKey`) | medium | partial. Signature and swap are per OS (minisign/ed25519 plus MSIX/AppImage or a package manager) |
| 30 | Settings, internal pages, shortcuts, onboarding | `Settings` (1.5k), `SettingsIndex` (110 rows), `Prefs`, `InternalPages`, `Shortcuts`, `ShortcutsPage`, `Welcome`, `WhatsNew`, `Design`, `Plate` | Settings, History, Downloads, Bookmarks, Passwords, Import and Release Notes are tabs at `search://settings/privacy` and so on, one of each per window. Settings has 9 pages (general, appearance, tabs, browsing, spaces, keyboard, passwords, privacy, about) and ⌘F over a single index. Custom keys for menu items. Four-page welcome. What's New lists new, default-off switches once per version. Colours are light/dark pairs (`Design.swift`). | SwiftUI; UserDefaults | n/a | easy | yes |
| 31 | Input, gestures, page polish | `Swipe`, `SpaceSwipe`, `AutoScroll`, `KeyLayout`, `Substitutions`, `FrameRate`, `KeptScroll`, `Inspector`, `Sharing` | Own back/forward swipe disc, with WebKit's swipe off and the page asked whether it scrolls sideways. Middle-button autoscroll. Shortcuts work on non-Latin layouts. Mac text replacements and smart quotes in pages. 120 Hz pages on power. Scroll restored for `scrollRestoration='manual'` pages coming back from bfcache. Web Inspector ⌥⌘I/J/C. File › Share. | `_setRubberBandingEnabled:` (`S/Swipe.swift:51`); `PreferPageRenderingUpdatesNear60FPSEnabled` flag (`S/FrameRate.swift:128-151`); `_inspector` (`S/Inspector.swift:42`); `_setDeveloperExtrasEnabled:`; TIS input source (Carbon); NSSpellChecker; NSSharingServicePicker | swipe-history on; autoscroll off; 120 Hz on power; smart quotes off | medium | partial. Swipe and keys need GPUI work. Substitutions, Share and TIS are mac-only. DevTools: WebView2 `OpenDevToolsWindow`, WPE remote inspector |
| 32 | AppleScript | `Scripting`, `Search.sdef` | Read-only, Safari-compatible: windows → tabs (URL, name), current tab, plus window `space` and `profile`. Private tabs never listed. | Cocoa Scripting, `OSAScriptingDefinition` | on (gated by the macOS Automation prompt) | easy | mac-only. A D-Bus or named-pipe equivalent is a new design |
| 33 | Bench test socket and MCP | `Bench` (4.7k, about 250 verbs), `bench` (py), `bench-mcp` (py MCP server: open_session, list_tabs, open_tab, navigate, read_page, click, type, wait_for, screenshot, evaluate, window_state, bench), `skill/search-bench`, `Tests/*.py` | A Unix socket `bench.sock` in the app folder, same-uid peer check, one JSON line per request. Bench tabs carry a flask badge, are never selected, never saved to session or history. Test "worlds" (`SEARCH_PROBE`) isolate settings, files and WebKit stores. | Unix socket with a `getpeereid` uid check (`S/Bench.swift:198`), WebKit snapshots, CGEvent | off (`bench`), refused unless switched on | medium | yes. AF_UNIX works on Win10+; input synthesis is per OS |
| 34 | Storage layer and favicons | `Store`, `Icons` (859) | One app folder; test-world isolation; migration from "Office Browser"; serial write queue that drops stale writes; corrupt files quarantined. Favicons come from the page's declared links (light and dark), are fetched once and kept as PNG per site/page. SVG icons are rendered in a sandboxed non-persistent WKWebView. | `WKWebsiteDataStore`, ImageIO | always | easy | yes |

**Count: 34 areas.**

---

## 2. Data on disk

Root is `~/Library/Application Support/Search/`. Test runs use `Search (test)/` or `Search (<world>)/` (`S/Store.swift:123-137`). On first run, everything is migrated from `Office Browser/` and the old defaults domain `com.driceroland.officebrowser`.

**Encoding:** Swift `JSONEncoder` defaults, so a `Date` is a Double of **seconds since 2001-01-01**, not Unix time. A dictionary with UUID keys is written as `[String: …]` by hand.

**Writes:** go through `Disk.write`, a serial queue that drops a write once a newer one for the same file has been queued (`S/Store.swift:183-201`). A file that fails to decode is renamed `<name>.unreadable-<stamp>.json` (`S/Store.swift:147`).

| File | Owner | Shape (high level) |
|---|---|---|
| `session.json` (first space), `session-<spaceUUID>.json` | `S/Session.swift:8-57` | `{tabs:[{url,title,pin?,name?,home?,groupID?,pinID?,touched?,letGo?,listed?,muted}], active:Int, groups?:[{id,name,collapsed}], splits:[{tabs:[idx],axis:"horizontal"/"vertical",sizes:[Double],focused?}]}` |
| `windows.json` | `S/Windows.swift:24-50` | `[{id, frame:"NSRect string", space:UUID, rows:{spaceUUID: SessionShape}, merge?:UUID, tucked?:Bool}]`. The oldest window's rows stay in the session files. |
| `pins.json` | `S/Pins.swift:18-45,182` | `{ "<spaceUUID>": [{id,letter,home,title,name?}], "shared": [...], "shared:<profileUUID>": [...] }` |
| `spaces.json` | `S/Spaces.swift:20-37` | `[{id,name,colour:Int,icon?,sharesSignIns?,downloads?:path,profile?:UUID}]` |
| `profiles.json` | `S/Profiles.swift:27-55` | `[{id,name,home:spaceUUID}]`. "Personal" is fixed. |
| `history.json`, `history-<profileUUID>.json` | `S/History.swift:59-64,551,640` | `[{url,key,title,count,last}]`, top 2,000 by score |
| `bookmarks.json`, `bookmarks-<profileUUID>.json` | `S/Bookmarks.swift:10-15,73` | Tree: `{id,title,url?,children?}` (folder when `url` is nil) |
| `hidden.json` | `S/Curtain.swift:11-27,85` | `{host: [{selector,label,note?,date,…size/position}]}` |
| `downloads.json` | `S/Loot.swift:8-16,90` | `[{name,from,path,date,address?}]`. Resume data is never saved. |
| `search-sites.json` | `S/SiteSearch.swift:12-18,215` | `[{name,host,template}]`, sites learned from OpenSearch |
| `icons/*.png` and `icons/pages.json` | `S/Icons.swift:20-68` | `{site:{page:{light?,dark?,seen}}}` pointing at PNG names |
| `Extensions/installed.json` | `S/Extensions.swift:22-40,128` | `[{id,name,version,enabled,fromStore,permissions:[..],pinned?,folder?…}]` |
| `Extensions/<id>/` | `S/Extensions.swift:112-131` | Unpacked CRX, a `.search-added` marker (files only Search writes), `_search/userscripts.json`, `_search/worlds.json`; `.staging-<id>-<uuid>/` during updates |
| `AI/Models/<sha256>.gguf`, `AI/Engine/<ver>/search-ai-engine`, `AI/Downloads/` | `S/AIEngine.swift:69-87,520` | Model and engine binary, hash-checked (AI not shipped) |
| `bench.sock` | `S/Bench.swift:35` | Unix socket, user-only |
| `crash.log` | `S/Links.swift:96` | Uncaught NSException plus stack, appended locally, never sent |
| `Downloads/` (test only), `Import/` (test only) | `S/Prefs.swift:756`, `S/Import.swift:169` | Test fixtures |
| `$TMPDIR/Search notifications/<host>-<uuid>.png` | `S/Notifications.swift:176` | Notification icon attachments |
| `$TMPDIR/search-crx-*`, `search-feed-*`, `search-update-<build>/`, `office-import-*` | Crx, Updater, ImportFile | Scratch folders, removed after use |

**UserDefaults:** domain `com.officecommun.search` (test: `com.officecommun.search.test[.<world>]`), `S/Store.swift:157`. About 80 keys. The main ones:
- Layout and look: `look`, `sidebar`, `sidebar.position/.hides/.roomy/.icons/.width`, `layout.cards`, `glyph`, `toolbar.left`, `sidepanel.width`.
- Search: `search.engine`, `search.custom`, `search.keywords` (JSON Data), `search.suggest`, `commandbar`.
- Tabs: `tabs.sleep`, `sleep.after`, `tabs.close.after`, `tabs.lazy`, `tabs.newAfterLast`, `tabs.newPlace`, `tabs.closeGoesBack`, `tabs.awakeSites`, `tabs.popupWindows`, `tabs.shortcuts`, `tabs.reading`, `tabs.address`.
- Privacy: `privacy.popupSites`, `privacy.gpc`, `privacy.clickIDs`, `sites.keep`, `shield`, `shield.paused`.
- Passwords: `passkeys*`, `passwords.save/.fill/.apple`, Apple-offer counters.
- Downloads: `downloads`, `downloads.ask/.button/.open`.
- Pages: `pages.dusk`, `dusk.mode`, `dusk.sites`, `pages.120.mode`, `autoscroll`, `autocorrect`, `pageZoom`, `zoom.<host>`, `capture.<origin>…` (site permissions).
- Links, reader, video: `links.peek/.peekClick/.little/.show`, `reader.twins/.follows/.look`, `float.*`, `fullscreen.escapeTwice`, `media.click`, `swipe.history`.
- Spaces, pins, profiles: `spaces`, `space.current`, `spaces.orderKept`, `profiles.oneWindow`, `pins.list/.home/.peek`.
- Other: `bookmarks.bar`, `shortcuts` (JSON), `extensions.private.<id>`, `extensions.checked`, `ai*`, `bench`, `welcomed`, `quit.confirm`, `start.fresh`, `newtab.floating`, `settings.page`, import records (JSON Data).

**Keychain:**
| Item | Attributes | Ref |
|---|---|---|
| Site passwords | `kSecClassInternetPassword`. `label`="Search" (or "Search (<world>)") is the ownership tag, and every query matches on it. `server`=host, `account`, `protocol`=HTTP/HTTPS (which one the password was saved over), `authType`=HTMLForm, `comment`=last-used Unix time, `accessible`=WhenUnlocked | `S/Vault.swift:46-48,100-230` |
| AI provider keys | `kSecClassGenericPassword`, data-protection keychain, service `com.officecommun.search.ai`, account=provider | `S/AI.swift:113-123` |
| Read-only, import | other browsers' generic password "<Name> Safe Storage" (macOS prompts the user) | `S/Import.swift:572-581` |

**Engine-owned stores (not Search's files):**
- WebKit default data store: the first space and the Personal profile.
- `WKWebsiteDataStore(forIdentifier: UUID)` per space with its own sign-ins, and per extra profile.
- Each private tab has its own `.nonPersistent()` store; a peek or link opened from it shares that store (`S/Tab.swift:95`, `S/Browser.swift:4765`).
- `WKContentRuleListStore` entry `office-shield`.
- WebKit's extension storage.
- Test worlds use fixed store UUIDs `5E4C….` (`S/Store.swift:104-116`).

---

## 3. Memory and CPU techniques already used

| Technique | Where | Note for Emblem |
|---|---|---|
| Lazy web views: a restored tab has no process until it is selected | `S/Tab.swift` (restore without a view), README | Core to the "20 tabs, instant launch" claim |
| Optional lazy background links (`tabs.lazy`): a link opened behind is only `restore`d | `S/Browser.swift:4776` | |
| Tab sleep: drop the view and keep `interactionState` plus a snapshot (taken at backing scale; there was a Retina bug) | `S/Sleep.swift`, `S/Tab.swift:1450-1661` | Exempt: on-screen tab, pins in the current space, audio, calls, downloads, floating video, unsent form text, keep-awake sites |
| Memory-pressure source shortens the sleep timer (warning 5 min, critical 0) | `S/Sleep.swift:97` | Win: `MemoryUsageTargetLevel` / `TrySuspendAsync`. Linux: PSI / cgroup |
| Sleep everything at once when the last window closes; pins in other spaces sleep | `S/Sleep.swift:12-22` | |
| Content rule list compiled once and cached in the rule-list store | `S/Shield.swift:144` | Blocking inside the engine costs 0 JS |
| `malloc_zone_pressure_relief` after extension DNR compiles (AdBlock lists take the process to more than 1 GB, then about 150 MB) | `S/Trim.swift:1-46` | Linux: `malloc_trim` |
| 60 fps by default; 120 Hz only on power (an animated page used about 1.5x energy at 120 Hz) | `S/FrameRate.swift:1-40` | |
| Disk: one serial queue, stale writes dropped, debounced history writes | `S/Store.swift:183-239`, `S/History.swift:1-5` | |
| History list makes rows lazily; icon misses remembered; `lookups` cache | `S/Icons.swift:40-60,287`, CHANGELOG 1.0.3 | |
| Fuzzy matching on bytes over the whole history on every key, kept fast | `S/Fuzzy.swift:1-10` | |
| Keychain: list without secrets, read one secret on demand | `S/Vault.swift:28-56` | |
| Favicon fetch: ephemeral session, 8 s timeout, unreachable back-off of 1 min | `S/Icons.swift:56,384-401` | |
| Split View stage is never rebuilt between tabs or between one and two panes | `S/PaneStage.swift:1-10` | Avoids reattach and repaint |
| A "blank" tab still pre-builds its web view so it is warm (new tab in about 10 ms, CHANGELOG 1.0.2) | `S/Tab.swift:777-779` | Trade-off: memory against latency |
| Dusk runs only on pages measured as light; Dusk still re-copies sheets on restless pages (open bug #740) | `S/Dusk.swift`, ROADMAP | |
| LiveRate (no CoreMedia audio teardown) and MediaKeys (give back Now Playing) | `S/LiveRate.swift`, `S/MediaKeys.swift` | WebKit-specific |
| AI engine is a subprocess that exits when idle; the model is passed as an fd | `Engine/search-ai-engine.cpp:1-30` | |
| Extension updates only when the store's `<updatecheck>` version differs (a bug had re-downloaded every extension daily) | `S/Extensions.swift:1186-1210` | |
| Measuring mode keeps App Nap and hidden-page throttling as shipped | `S/Store.swift:35-42` | |

---

## 4. Network egress Search starts by itself

Pages you load, and their subresources, are not listed.

| What | Endpoint | When | Ref |
|---|---|---|---|
| Update feed | `https://officecommun.com/search/appcast.json` (Intel: `/search/intel/appcast.json`), shipped as `appcast.json.zip` | At launch, then on an hourly timer (README says "once a day"; the code timer is 60x60 s) | `S/Updater.swift:46-48,139,349` |
| Update ZIP | URL from the feed, https, same host as the feed | When the feed has a newer build (immediately if auto-install, else on Install) | `S/Updater.swift:380-456` |
| CRX install and update | `https://clients2.google.com/service/update2/crx?response=…&prodversion=156.0.0.0&acceptformat=crx3&x=id%3D…` | On install; update check at most every 20 h for store extensions | `S/Crx.swift:42,91-104`, `S/Extensions.swift:1178-1199` |
| Favicons | URLs the page declares (`<link rel=icon>`, apple-touch-icon, `/favicon.ico`), ephemeral, no cookies | Once per icon per site visited; never written to disk from private tabs | `S/Icons.swift:384-431,535` |
| SVG favicons | Loaded in a `.nonPersistent()` WKWebView | Same | `S/Icons.swift:714-789` |
| OpenSearch description | `<link rel=search>` target on the visited site's own home page, https only, 64 KB, no cookies, same-site redirects only | After visiting a site's home page in a normal tab | `S/SiteSearch.swift:225-256,356` |
| Engine suggestions (opt-in) | Google `suggestqueries.google.com`, DDG `/ac/`, Bing `osjson.aspx`, Ecosia, Startpage, Kagi, Brave, Qwant | While typing, debounced. Never in private tabs, never for address/file/email/key-like input | `S/EngineSuggest.swift:24-31,126-185` |
| Reader markdown twin (opt-in) | Same-origin fetch of the page's markdown alternate, with cookies | On ⇧⌘R | `S/Reader.swift:438-500` |
| Copy Image or Download Image | The image URL, ephemeral session | User action | `S/ImageMenu.swift:116-123` |
| Extension-proxied traffic | Extension `fetch` (with SameSite=Lax cookies for granted hosts), worker WebSockets, `identity.launchWebAuthFlow` web view | When an extension asks | `S/ExtensionFetch.swift:367`, `S/ExtensionSocket.swift:25`, `S/ExtensionShims.swift:5300-5400` |
| Side-panel websites | claude.ai, chatgpt.com, gemini.google.com, perplexity.ai | Only when chosen | `S/SidePanel.swift:43-46` |
| AI (not shipped) | api.anthropic.com, api.openai.com, generativelanguage.googleapis.com, openrouter.ai (and OAuth callback `officecommun.com/search/ai/callback`, which is intercepted and never loaded), localhost 11434/1234; model from huggingface.co (pinned commit); engine from the signed feed | Only when AI is on and asked | `S/AI.swift:55-61`, `S/AISignIn.swift:21-26`, `S/AIEngine.swift:42` |
| OS services Search calls | Translation language downloads, CoreLocation, AuthenticationServices/iCloud (passkeys), APNs-free local notifications | Each on first use | `S/Translate.swift`, `S/SiteLocation.swift`, `S/Passkeys.swift` |
| Local only (no network) | Apple Passwords helper, native-messaging hosts, AI engine, bench socket | — | §1 rows 23, 26, 28, 33 |

There is no telemetry, analytics or crash upload (`S/Links.swift:88-91`, README).

---

## 5. Surprising or easy to miss

**Engine and WebKit workarounds (each needs a decision per engine):**
- **User agent.** Plain WKWebView sends no browser token, and Google then serves a 2010-era page. Search sets `applicationNameForUserAgent` so the string matches Safari's (`S/Tab.swift:111-116`). Changelog 1.0.2 says pages "no longer see anything of Search that Safari doesn't show them", after Google flagged Search as a robot.
- **Settings that are off by default and must be turned on:**
  - Element fullscreen; without it, video full-screen buttons do nothing (`S/Tab.swift:119`).
  - `javaScriptCanOpenWindowsAutomatically=true`. Popups are then gated by Search's own gesture ledger, because WebKit's synchronous check rejects async POST sign-ins (`S/Tab.swift:121-124`, `S/PopupGesture.swift`).
- **Dialogs.** WebKit does nothing with alert, confirm, prompt or `<input type=file>` unless the app answers. Unanswered, `confirm()` returns false, so "leave without saving?" leaves (`S/Dialogs.swift:1-10`).
- **Isolated script world.** Almost every Search script runs in `WKContentWorld "Search"` (`S/Tab.swift:24,1058-1164`), so pages cannot see or spoof them. About 13 message handlers are attached. **WebView2 has no isolated worlds for host scripts (guess, verify).** This affects Find, Curtain, Forms/passwords, Translate, Dusk and icons, and is the biggest cross-engine design issue. WPE has `WebKitScriptWorld`.
- **Private WebKit SPI.** Search calls about 24 private underscore selectors and 4 C functions looked up with `dlsym` (list: `grep -n 'NSSelectorFromString\|dlsym'`), each checked for existence before use. Notable ones:
  - ITP and cookie policy
  - Developer extras and `_inspector`
  - Page mute and autoplay policy
  - Rubber-banding
  - Rendering-progress events (`S/Tab.swift:2575`)
  - `_isContentExtensionRedirect` (`S/Browser.swift:6498`)
  - `_printOperationWithPrintInfo:forFrame:` (`S/Browser.swift:5121`)
  - Display-capture state
  - Process-termination reason (`S/Dialogs.swift:369`)
  - Geolocation and notification C providers through `dlsym`
- **Crashed web content.** The tab reloads at once if it is on screen, otherwise when you return to it, with crash-loop protection (a reload loop was fixed in 1.0.9; `S/Dialogs.swift:340-400`, Tests `CrashLoopTests`).
- **bfcache scroll.** Pages with `scrollRestoration='manual'` come back at the top in WebKit; KeptScroll restores the position (`S/KeptScroll.swift`).
- **Extensions on WebKit:**
  - WebKit's own popover sometimes never reaches the worker, so Search uses its own popover (`S/ExtensionPopup.swift:1-10`).
  - A worker WebSocket deadlocks the web process (`S/ExtensionSocket.swift:1-15`).
  - Extension requests are treated as cross-site, so Lax cookies are dropped (`S/ExtensionFetch.swift:1-12`).
  - DNR redirect `extensionPath` gets its `?`/`#` escaped (`S/ExtensionRedirectPolicy.swift:1-10`).
  - `chrome-extension://` replaced `webkit-extension://` because servers allowlist that origin (`S/Extensions.swift:110-125`).
  - The extension controller must be attached when the view is created; it cannot be added later (`S/Tab.swift:102-110`).
- **Copy Image and Download Image** from WebKit's menu are broken on some sites, so Search builds its own menu (`S/ImageMenu.swift:1-12`).
- **PiP.** WebKit refuses PiP without a real click, so Search moves the whole view into a panel instead (`S/Float.swift:5-15`).
- **Passkeys.** Do not let WebKit run conditional mediation on macOS; it can wedge the OS agent until reboot (`S/Passkeys.swift:1-15`).
- **Registrable domain** uses CFNetwork's private PSL function (`S/Passkeys.swift:612`). Emblem needs a bundled PSL. It is used by passwords, site identity, AtRest and Apple Passwords.

**Security hardening to copy (CHANGELOG 1.0.3 l.559-580, 1.0.4 l.475, 1.0.5 l.344 and others):**
- **Updates:** installed only if they meet the Developer ID requirement and match the checksum. Feed links must be https on the feed's own host.
- **Extension permissions and updates:**
  - Updates are diffed on everything (hosts and Search-answered APIs), not just manifest permissions.
  - A package can never supply Search's own sidecar files (`.search-added`, `_search/`).
  - An extension may request only permissions its manifest names.
  - Reloading an unpacked extension asks again if it wants more access.
- **Extension isolation:**
  - No extension gets another extension's pages, scripts, URLs or snapshots.
  - No extension can navigate a tab to `javascript:` or `file:`.
  - `downloads.open` needs its permission, a fresh gesture, and only opens the extension's own downloads.
  - Native messaging runs only if the manifest declares it.
  - Auth flows time out after 10 minutes.
  - User scripts are read only from inside the extension's package (#198).
  - Installing from a Web Store page installs the id in the tab URL, never one the page names (`S/StoreRelay.swift:1-10`).
  - An earlier hole let an extension read files outside its folder (fixed in 1.0.3; tests `ExtensionFileAccessTests`).
- **Background tabs:** alert/confirm/prompt, basic-auth sheets, certificate warnings and "Open app?" are held until you switch to that tab.
- **Other apps:** a link to another app (zoom:, facetime:) needs a click in the page plus confirmation; mailto: and tel: open on a click.
- **Certificates:** errors are excused silently only for localhost, 127/8 and ::1 (`S/Dialogs.swift:448-452`). Everything else (routers, NAS) gets the warning with a per-site bypass.
- **Passwords:**
  - Offered only on the exact site, by registrable domain.
  - Never offered across http/https: an http page sees only http-saved items.
  - Never in a pop-up page for another site; this was a hole in 1.0.4.
  - The account list ignores clicks in its first 0.5 s (clickjacking).
  - Fill only into the page it was offered for.
  - Android-app logins are not imported as websites.
  - Keychain queries are always matched by Search's label; once, saving a GitHub password overwrote git's token (1.0.3).
  - Copying a password needs Touch ID; the copy is concealed from clipboard managers and cleared after 90 s.
- **Site card and passwords** go by the page on screen (committed URL), never by one still loading (`S/Passkeys.swift:600-608`).
- **⌘L** never shows `user:pass@` in an address.
- **Site icons** are decoded only from common bitmap formats and sizes; SVGs are drawn by an isolated web view and only the bitmap comes back.
- **Bench:** a socket that refuses unless switched on and checks the peer uid. Private tabs are not listed outside test runs. Agents' screenshots go to a per-user temp folder, not `/tmp`.
- **AI engine:** sandboxed, no network, model passed by fd. Page text is tokenized as plain text, so `<|im_end|>` cannot inject (`Engine/search-ai-engine.cpp:20-25`).

**Private-tab rules (the "shy" flag in code):**
- Each private tab has its **own** non-persistent store, not one shared private session; peeks and links opened from it share its store.
- Private tabs never reach session files, history, the downloads list (PDFs saved from private tabs included, Unreleased), icon files, hidden elements, the "always translate" list, site-search history or OpenSearch learning.
- No engine suggestions. Notifications are refused without a prompt. Camera and mic choices are not kept. Apple Passwords is off.
- GPC and click-ID stripping are always on.
- Extensions are excluded unless enabled per extension (`extensions.private.<id>`); WebKit then admits only that one.
- Not visible to AppleScript. A window with a private tab in front reports no current tab, space or profile. The window title says only "private". Bench does not list them outside tests.

**Behaviour and defaults that are easy to miss:**
- **New features ship off,** and What's New offers their switches once per version. "Simply better" switches were made always-on on 24 Oct 2026.
- **The ITP switch is named "Prevent cross-site tracking"** (`sites.keep` stores the inverse). Turning it off also sets the cookie policy to Always, so that framed third-party video works.
- **Test-world isolation is a hard rule.** A dev build once overwrote a user's session (`S/Store.swift:6-20`). Any run from `.build/` is a test world with its own defaults suite, folder and WebKit store UUIDs. Emblem should copy this.
- **Bench tabs** never enter the session or history and are never auto-selected.
- **Notification clicks** go to the exact sending tab, with a fallback to the first tab on the site (Unreleased).
- **Spaces turned on later** keep the first space on the old default store, so nobody is signed out. Profile "Personal" maps to the pre-profile files (`history.json`, not `history-<uuid>.json`).
- **Pins** live in `pins.json` and also in the oldest window's session file, for backward compatibility with 1.0.3 (`S/Pins.swift:28-40`).
- **AI** is fully written but compiled out (`AI.shipped=false`). Treat it as optional scope.
- **Code comments that disagree with the code:**
  - `StatusLine.swift` says "off unless turned on", but the default is on (`links.show ?? true`).
  - The README says Split View is turned on in Settings, but `splitView` is always true.
  - `Omnibox.swift` says it "takes addresses and only addresses", but the field does search.
  - Trust `Prefs.swift`.
- **Open bugs worth designing around (ROADMAP "Now"):**
  - Favicons are keyed per host, not per port (#413).
  - Dusk keeps copying sheets on restless pages (#740).
  - Pins can be lost when closing windows quickly (#750).
  - On macOS 27 the iCloud Passwords pairing does not hold (#610).
  - Signed-out spaces share history (#758).
