# 2026-12-25: the live WebView2 suite on Windows, with the two aimed-click tests (#153, #156)

Branch `docs/win-g14-live`, from `main` 8c10f93. Windows agent. Docs only.

## What was run
`cargo test -p emblem-web-wv2 --test wv2 -- --ignored`, on a Windows 11 PC, on `main` 8c10f93.

- `agent_never_clicks_through_what_covers_a_frame` (#156): passed, 5 checks.
- `agent_acts_on_a_tab_never_shown` (#153): passed, 13 checks.

`G-14` said the Windows check was pending. It now names the run.

## Mac
No change.

## Still open
- Nothing from these two issues.

## Numbers
- Live suite: 28 tests, 291 checks, 0 failed.
- `ci-local.ps1`: 3,280 passed, 0 failed, 31 ignored.
