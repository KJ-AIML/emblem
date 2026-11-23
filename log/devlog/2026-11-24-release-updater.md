# 2026-11-24: The updater works with GitHub Releases (release 0.1.0, ADR-008)

Branch `rel-upd` (from `p4`). Builder "R-upd". Emblem's releases will be published on GitHub Releases of `KJ-AIML/emblem`, and GitHub serves every release file on `github.com` through a `302` to its download CDN on another name; the P3 rule ("every request and redirect on the feed's own host") refused that. **Updates stay OFF in this build**: `FEED_URL` and `UPDATE_KEY` are still empty; the owner fills them after making the key.

## What landed

- **ADR-008 (Proposed):** R2 widened for `Purpose::Update` only: a redirect may go to an exact name in `UPDATE_ASSET_HOSTS`, https on 443, at most 3 hops, 301/302/307/308 only, no credentials, no fragment, no loop. The feed URL and every zip URL in the feed stay on the feed's host. Security still rests on the minisign signature of the feed and the SHA-256 and signature of the zip, unchanged. Alternatives refused: our own CDN, GitHub Pages, pinning CDN IPs, a suffix rule, following any redirect.
- **`emblem-blueprint`:** `UPDATE_ASSET_HOSTS` (`release-assets.githubusercontent.com`, `objects.githubusercontent.com`, `github-releases.githubusercontent.com`) beside `FEED_URL`, with a test that they are exact names.
- **`emblem-net`:** `Purpose::Update { feed_host, asset_hosts }` (and the debug seam's `asset_hosts`); `UpdateRedirects` (the one table, `UpdateRedirects::of(purpose, start)`), `follow_update_redirect` (the pure decision), `RedirectDenied` (reason, `EgressDenied`, fixed message), `UPDATE_REDIRECT_STATUSES`. `fetch::open` uses it for update purposes (every refusal `NetError::Denied`, before the target is asked); favicon redirects are unchanged. `allowed(Update)` now also refuses a query or fragment in the first address. Each hop is still a new agent with only `Accept` and `User-Agent` (no cookie jar, no auth).
- **App:** `Runtime::purpose` passes `emblem_blueprint::UPDATE_ASSET_HOSTS`; the test seam uses `TEST_ASSET_HOSTS = ["localhost"]` (debug only), so the loopback flow tests serve a GitHub-shaped release with `127.0.0.1` as the feed host and `localhost` as the CDN.
- **Runbook `docs/emblem/updates.md`:** the GitHub flow end to end for 0.1.0 (key, the two constants, bundle, `Emblem-<version>.zip`, the hash one-liner, a filled `appcast.json` with a placeholder hash, the two password commands, `gh release create` with all four files, the `latest` = non-draft non-pre-release rule, a `curl -sIL` check, a private repo answers 404, rollback by turning the bad release into a pre-release).
- **`log/checklist-rel-upd.md`:** tests, mutations, gates, owner items.

## Decisions [decided-by-agent]

- The allow-list is passed INTO the purpose from the blueprint (`emblem-net` holds no host names and gains no dependency), so a feed move is `FEED_URL` + `UPDATE_ASSET_HOSTS` in one file.
- A query is allowed on an asset host only (GitHub's CDN address is a signed, expiring query); never on the feed host, never a fragment anywhere.
- A 4th redirect for an update is `Denied` (EgressDenied), not `TooManyRedirects`: it is a refusal of the rule, said as one.
- The feed's `url` names the tag (`releases/download/v<version>/`), never `latest`, so a signed feed always names the zip it was signed with.
- The runbook's `gh release create` uploads FOUR files: the brief listed three, but the updater fetches `Emblem-<version>.zip.minisig` beside the zip and refuses without it.

## Numbers

- `cargo test -p emblem-net -p emblem-blueprint -p emblem-domain -p emblem-engine -p emblem`: 2,245 passed, 0 failed, 6 ignored (9 new tests: emblem-net 2 unit + 2 loopback, domain 2, blueprint 1, app 2).
- Mutations: 4 of 4 killed (`log/checklist-rel-upd.md`).
- Gates: layers, never-abort, purity, unsafe, commands-complete (128 commands) all ok; clippy `-D warnings` clean; fmt clean. `cargo check -p emblem-net --release` (the exhaustive release-purpose match) ok.
- No bench, no bundle, the app not started, no real network.

## Still open

- **The owner:** make the key (`minisign -G`), fill `FEED_URL = "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json"` and `UPDATE_KEY` together, sign by hand, publish, make the repo public. Accept or reject ADR-008.
- Not verified here: GitHub's live redirect chain (no network in this task); the runbook's `curl -sIL` step is how the owner checks it once. If GitHub adds a new CDN name, updates fail closed until a build with it is installed by hand.
- Replay/freeze (no signed `expires`) is still open, as in P3.
- A hook in this environment blocks any shell command whose text contains a release-publishing command, even inside a doc heredoc; the runbook was edited with the editor tool instead. Nothing was published.
