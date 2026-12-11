# Site permissions: camera and microphone asked per site (#80)

Branch `feat/site-permissions`, from `main` 5f705f1 (0.1.3). Windows agent.

## Why

Owner report on 0.1.3, Mac and Windows: Google Meet never gets the camera or the microphone. Both
engines were told to refuse every such request (R6), and nothing could turn that round. On the Mac
the person saw macOS's own "Emblem would like to access the camera" sheet, clicked OK, and the page
was still refused. Owner chose the full version (issue #80: ask per site, keep the answer, list it
in Settings).

## What landed

- **Flag** `flags.site_permissions` (Privacy, off by default, R6): "Let sites ask for the camera and
  microphone". Off: every camera/microphone request is refused at once, as before.
- **One decision, in shared code** (`emblem-engine` `cmds/dialog.rs` `on_dialog`): a request is a
  new dialog kind, `DialogKind::Permission { what: Capture }` (`Camera`, `Microphone`,
  `CameraAndMicrophone`). Refused at once while the flag is off or for an origin with no host;
  allowed at once for a site already allowed, in a tab of the same privacy; asked otherwise.
- **Banner** (`dialog_banner.rs`): "meet.google.com wants to use your camera and microphone",
  **Don't Allow** / **Allow**. It names the exact host, which is what is kept.
- **Allow is kept per exact host** (`dialogs::capture_site` = `shield::plain_host` of the origin's
  host: `meet.google.com`, never the whole `google.com`). From a normal tab:
  `Settings::camera_sites` / `microphone_sites` (two new host lists on Settings > Privacy; remove a
  site and it asks again), written as `Record::Settings`. From a private tab: this run only, private
  tabs only (`BrowserState::capture_allow`), never written (R4), and dropped on a profile switch.
  One event, `CaptureSiteAllowed { private, what, site }` (`Never` when private).
- **Don't Allow** answers that request only; nothing is kept, the next request asks again.
- An **Allow** also answers the same site's other questions waiting in tabs of that privacy that it
  now covers (WebView2 asks once per device, so Meet's camera and microphone come as two questions;
  allowing both one after the other, or one "camera and microphone" request, settles them).
- **Windows** (`emblem-web-wv2` `view.rs` step 10, `ask_permission`): camera and microphone take a
  deferral (`Handler::Permission`) and go to the engine; `SavesInProfile(false)` so WebView2 keeps no
  answer of its own (Emblem's settings are the only record). Other kinds unchanged (automatic
  downloads allowed, everything else denied).
- **Mac** (`emblem-web-wk` `delegates.rs` `media_capture`): the `decisionHandler` is held
  (`Handler::Permission`: Allow grants, anything else or a drop denies) and the engine asked, named by
  the request's `WKSecurityOrigin`. Location stays denied.
- `emblem-store` `writer.rs`: `WriterMsg::Record` boxed (clippy `large_enum_variant`: `Settings`
  grew by two lists).

## Tests

- Engine (`tests/cmds.rs`): flag off refuses and asks nothing; ask, Don't Allow (asks again), Allow
  (kept, written, next request silent, other device or host still asks, removing the site from
  Settings asks again); two per-device questions and one combined; private Allow kept apart and never
  written; a `file:` page refused.
- Blueprint: the flag defaults off and has its switch; the two lists round-trip.
- Banner: the title and the buttons.
- Mac unit test `dialog::tests::a_capture_request_is_granted_only_by_allow` (Allow grants, Cancel and
  drop deny, once). The Mac integration test now checks only that the delegate answers the media
  selector (it can no longer be called with a stand-in origin: the handler reads it).
- `scripts/ci-local.ps1` (Windows 11): fmt, clippy `-D warnings`, `cargo xtask verify` (parity ok,
  commands-complete ok), deny: 53 suites, 2,856 passed, 0 failed (2,849 before).
- Live, Windows 11, debug build of this branch, `--world qa-perm`, a local page that calls
  `getUserMedia` on load and puts the result in its title, the laptop's own webcam and microphone:
  1. Flag off (default): `NotAllowedError`, no banner.
  2. Settings, search "camera": the two lists and the switch show; switch on.
  3. Reload: banner "127.0.0.1 wants to use your camera"; **Don't Allow** → `NotAllowedError`,
     nothing kept. Reload: asked again; **Allow** → `OK video` (a live camera track).
  4. Reload: no banner, `OK video`. Settings lists `127.0.0.1` under the camera.
  5. Quit and start again (the choice was written), open a camera + microphone page: only "wants to
     use your microphone" is asked; **Allow** → `OK audio+video`.

## [decided-by-agent]

- Two answers, not three: **Allow** (kept) and **Don't Allow** (this request only). No "Allow this
  time", and a refusal is never kept, so a wrong click costs one more question, not a hidden block.
- Kept per exact host, not per registrable domain (the pop-up list's key): a camera is more than a
  pop-up.
- The banner text: "Allow keeps this for the site; change it in Settings > Privacy."

## Still open

- **Mac not run.** The Mac code compiles only in CI (`macos-15`); nobody has run it against Meet.
  Needs: turn the flag on, open a Meet link, macOS sheet then Emblem's banner, Allow, camera works;
  reload, no question; Settings > Privacy lists `meet.google.com`.
- **No address-bar indicator yet** (#80's "show it while in use") and no per-site popover; change
  or remove a site in Settings for now.
- **Location and screen sharing** stay denied (Meet's "Present now" will not work).
- `xtask/src/bundle.rs`'s comment still says the page is denied whatever the answer; it is a gate
  file, so left for the owner.
