# 2026-12-24: a site refused by an older Emblem on Windows can ask again (#80)

The owner pressed **Don't Allow** for the microphone on one site and found no way to turn it back on.

## Why
Up to 0.1.3, Emblem on Windows refused every camera and microphone request without telling WebView2 not to keep the answer, so WebView2 wrote the refusal into its own profile. From then on it refuses the site by itself and never raises `PermissionRequested`. 0.1.4 and 0.1.5 stopped keeping new camera and microphone answers but never cleared the old ones, and Settings does not know about them.

Seen with the released 0.1.3 and a page asking for the microphone: its profile holds `media_stream_mic … setting 2`, and the next version is not asked, `NotAllowedError`.

The owner's own profile was not read (rule), so that their site is this case is very likely, not confirmed.

## Landed
- `emblem-web-wv2/src/permissions.rs`: when the first view of a run opens on a profile, every stored refusal goes back to "ask". Stored Allows are left alone (Emblem's settings decide those anyway).
- Every answer to `PermissionRequested`, for any kind, is now one WebView2 does not keep. Before, a refused location, notification or clipboard request was still stored.

A **Don't Allow** in this version is not remembered: reloading the page asks again.

## Checked
- Released 0.1.3 refuses a site, then this build (with the script pipe of #141-#144 and the pill of #147, to drive it) in the same world: asked twice out of two, and the stored entry is gone.
- **Allow**, restart: not asked, granted.
- Live test `a_refusal_an_older_emblem_left_is_forgotten`: fails without the reset, passes with it.

`[decided-by-agent]`: all kinds are reset, not only camera and microphone. Emblem still refuses the others each time, so nothing new is granted.

## The Mac
Same behaviour, nothing to change in code: Emblem answers each request through WebKit's delegate and stores only Allow. Its one lasting refusal is macOS's own (System Settings > Privacy & Security), which Emblem cannot reset. Not run on a Mac.

## Still open
- Nothing on screen says a site was just refused, or that a reload asks again. A crossed-out microphone in the address bar would; it needs the owner's choice.
