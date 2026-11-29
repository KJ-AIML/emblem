# 2026-11-29: a page that cannot be loaded says so

QA report (0.1.0): a page that could not be loaded (a wrong address, a name that does not resolve, a server that is down or refuses, no network, a timeout) showed NOTHING. The previous page stayed on screen and the app looked stuck. `didFailProvisionalNavigation` only ended the load (`LoadFinished`); certificate errors were the one case with words (the `CertError` dialog).

## What landed
- **Web side** (`emblem-web-wk/src/delegates.rs`): `load_failure(domain, code)` maps a failed main-frame provisional load's `NSError` to a closed reason, `emblem_domain::LoadFailure` (`NotFound`, `Refused`, `TimedOut`, `Offline`, `Other`), or to nothing. Nothing for: `NSURLErrorCancelled` (-999: a newer navigation, Stop), `WebKitErrorDomain` 102 (the policy took the load: a download, a navigation Emblem cancelled) and 204 (a plug-in), the TLS and certificate codes -1200 to -1206 (the certificate question says those), a sign-in the person cancelled or did not give (-1012, -1013), `file:` errors (-1100 to -1104), and `WKErrorDomain` (the view's own: the crash path speaks). Every other code, of any domain, is `Other`: a failure is never silent again. `did_fail_provisional` sends `WebEvent::LoadFailed {tab, url, why}` just before the `LoadFinished`, and only when that failure is the END of the load (`Loads::ended`): an older navigation a newer one replaced, or one a crash or a download already ended, says nothing. A reading view's load never does. `url` is the error's `NSURLErrorFailingURLErrorKey`, read through `text::read_url` (the 2 MiB cap) and stored without `user:pass@`. A pending view (pop-up) holds it and it is re-tagged on adoption (`retarget`).
- **Engine** (`cmds/tab.rs`): `LoadFailed` for a tab that has a view becomes `Event::TabLoadFailed`; a late one (no view, no tab) changes nothing.
- **Domain**: `Tab::failed: Option<LoadFailed {url, why, serial}>`, runtime only (like `loading`, `pip`); `serial` comes from `BrowserState::load_failures` (kept across a profile switch, like the ids). Cleared by `TabNavigated` (a commit, or a new address asked for), `TabLoadBegan` (a reload, a history move), a new view and the view going. `TabLoadFailed` is `Persistence::Never` whatever the tab, and the store writes no record for it (R4). `BrowserState::selected_load_failure()` is what the window says.
- **Window** (`ui/notice.rs`, `app.rs`): `load_failed(url, why)` is the sentence; `FailureNotice::follow` (called in `Browser::settle`, after every call and web event) puts it up once when the selected tab's failure is new, and takes it down as soon as that failure no longer stands, so a page that loads after a failure is never followed by a stale "Can't reach". Held 10 s (`FAILED_LOAD_HOLD`) unless it goes sooner.

The sentences (host only, never path, query, port or credentials):

| reason | sentence |
|---|---|
| `NotFound` (-1003, -1006) | `Can't reach <host>: no server has that name.` |
| `Refused` (-1004) | `Can't reach <host>: the server refused the connection.` |
| `TimedOut` (-1001) | `Can't reach <host>: the server took too long to answer.` |
| `Offline` (-1009, -1018, -1019, -1020) | `Can't reach <host>: you are not connected to the internet.` |
| `Other` (anything else) | `Couldn't load the page from <host>.` |

With no readable address: `Can't reach the site: ...` and `Couldn't load the page.`

## Decisions
- [decided-by-agent] The surface is the existing notice bar, as a `Problem` notice: no new page, no setting, no dependency. The tab keeps the page it had, and the address field keeps what was typed (the tab's `url` is the address the person asked for, as before).
- [decided-by-agent] The failure lives on the tab (runtime only), not in an effect to the app: the window reads the state like everything else, a background tab's failure is kept until the person selects it, and the engine is tested with the fakes.
- [decided-by-agent] Said again every time the person comes back to a tab whose failure still stands (not only once ever): the page under it is still the old one, and nothing else on screen says so. Switching away takes it down.
- [decided-by-agent] Unknown codes and unknown domains are `Other`, not silence; only the listed codes are silent. -1200 (`SecureConnectionFailed`, a TLS failure) is kept silent with the certificate codes, so a certificate question and a notice never say the same thing twice (see Still open).
- [decided-by-agent] Port 9 is a restricted port in WebKit (error 103, `Other`), so the live test uses a port bound and let go (`Refused`).
- [decided-by-agent] No log line at all for a failure (nothing of the address reaches stderr or a file, for a private tab or any other).

## Tests
- `emblem-web-wk` (lib): `each_error_code_gives_its_reason_or_nothing` (table: -999 and WebKit 102 give nothing, each reason's codes, the silent families and their edges, unknown codes and domains), `the_error_names_its_domain_and_its_address_without_credentials` (real `NSError`s with `NSURLErrorFailingURLErrorKey`), `a_held_failure_goes_out_under_its_tab`.
- `emblem-engine/tests/load_failed.rs` (registry + fakes): the selected tab's failure is said, a background tab's is not until it is selected; a commit, a new address and a reload end it; a late report for a blank or unknown tab changes nothing; a private tab is told the same and nothing is persisted.
- `emblem-domain`: `a_failed_load_stays_with_its_tab_until_the_tab_moves_on`; events round trip and `TabLoadFailed` is `Never`. `emblem-store`: no record.
- `apps/emblem` (`ui::notice`): the five sentences; host only for `https://alice:hunter2@shop.example.test:8443/basketq/4271?tokenx=...#payz`; `FailureNotice` follows the failure, is not repeated while it stands, goes at once when it ends, leaves a newer notice alone, and lets a waiting notice up.
- `emblem-web-wk/tests/wk.rs`: `a_refused_load_says_why_before_it_ends` (a closed local port gives `LoadFailed {Refused}` with the credential-free address, then `LoadFinished`; a stopped load says no failure). This harness needs a WindowServer session and puts a window on screen, so it was NOT run here (the owner was using the Mac); it compiles and is listed as ignored.
- Mutation checks (each made the named tests FAIL, then restored): -999 not ignored, 102 not ignored, -1004 mapped to `Other` (web-wk table test); the notice showing the whole address instead of the host (three notice tests); `FailureNotice` never taking its notice down (the stale-notice tests); `selected_load_failure` returning any tab's failure, and `TabNavigated` not clearing it (engine tests).

## Still open
- Run `cargo test -p emblem-web-wk --test wk -- --ignored a_refused_load` in a GUI session, and drive it by hand: a closed local port, a `.invalid` host, Wi-Fi off.
- -1200 (a TLS handshake that fails without a certificate question, e.g. a server that only speaks an old TLS) still says nothing; telling it from the decline of a certificate question needs a live probe of which code that decline gives.
- A reload (⌘R) after a typed address failed reloads the page the view still has (WebKit's), while the field shows the typed address: as before this change.
