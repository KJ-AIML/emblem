# Checklist: R-upd, updates from GitHub Releases (release 0.1.0, ADR-008)

## Built

- [x] `emblem_blueprint::UPDATE_ASSET_HOSTS` (the three CDN names), next to `FEED_URL`; `FEED_URL` and `UPDATE_KEY` still empty (updates OFF).
- [x] `Purpose::Update { feed_host, asset_hosts }`, `Purpose::UpdateTestLoopback { port, asset_hosts }` (debug only).
- [x] `emblem_net::follow_update_redirect` + `UpdateRedirects` (one table) + `RedirectDenied` (reason, `code()` = `EgressDenied`, fixed `message()`); `fetch::open` uses it for update purposes; `redirect_allowed` delegates to it for them.
- [x] `allowed(Update, …)` also refuses a query or a fragment in the first address.
- [x] The app passes the blueprint list (`Runtime::purpose`); the seam uses `TEST_ASSET_HOSTS = ["localhost"]`.

## Tests (all loopback, no real network)

- [x] `emblem-net` `purpose::tests::the_update_redirect_decision_table`: allowed hosts, case and `:443`, 301/302/307/308, relative Location (feed host and CDN), `…githubusercontent.com.evil.example`, `evilgithubusercontent.com`, a subdomain of an allowed name, the bare parent, `raw.githubusercontent.com`, a trailing dot, `api.github.com`, IPv4/IPv6/loopback literals, two IDN look-alikes, http (downgrade), http start (wrong scheme), ports 8443 on CDN and feed host, userinfo (both forms), a fragment, a query on the feed host, `file:`/`ftp:`, missing/empty/blank Location, 300/303/304/305/200, the 4th hop, two loops.
- [x] `purpose::tests::only_the_update_purpose_may_leave_its_host_and_only_for_its_list`: favicon never goes to the CDN; an empty list keeps the feed host; the GitHub feed/zip/signature shapes are allowed, the CDN as a first address and `?`/`#` are not.
- [x] `emblem-net` `tests/file.rs::an_update_redirect_to_the_asset_host_is_followed_and_carries_nothing`: feed host -> itself -> asset host, body and SHA-256 are the asset host's, no `Cookie` (two were set), no `Authorization`, no `Proxy-Authorization`; the same through `get`.
- [x] `tests/file.rs::an_update_redirect_the_rule_refuses_downloads_nothing`: another host, credentials, another port, a 303, a loop, a 4th hop: `Denied` / `EgressDenied`, the target never asked, no file; an empty list refuses the redirect that works with the list.
- [x] `emblem-domain` `feed::tests::github_release_url_shapes` and `state::tests::the_github_releases_feed_address_is_usable`: GitHub feed and zip shapes accepted, `?query`/`#frag` malformed, a zip on the CDN / `api.github.com` / a look-alike / http / another port refused as wrong host, another repo's path accepted (the signature covers it).
- [x] `emblem` `update_flow_tests::a_release_served_through_githubs_redirects_is_staged`: the real engine and bridge, every file 1-2 redirects away, staged; the exact request list.
- [x] `update_flow_tests::a_zip_from_the_cdn_that_is_not_the_feeds_is_refused_after_the_redirect`: the CDN serves another valid zip: `BadHash`, nothing staged.
- [x] `emblem-blueprint` `updates::tests::the_asset_hosts_are_exact_names_on_githubs_cdn`.

## Mutations (each applied alone, `cargo test -p emblem-net`, then restored; all killed)

| Mutation | Where | Killed by |
|---|---|---|
| Widen the list to a suffix match (`host.ends_with(allowed)`) | `purpose.rs` `follow_update_redirect` | `the_update_redirect_decision_table` (`x.release-assets.githubusercontent.com`) |
| Allow http (downgrade and scheme checks off) | `purpose.rs` | `the_update_redirect_decision_table` (`http://release-assets…` expected `Downgrade`) |
| Drop the hop limit (`visited.len() > max_hops` off) | `purpose.rs` | `the_update_redirect_decision_table` (4th hop) |
| Send `Authorization` on every hop after the first | `fetch.rs` `open` | `an_update_redirect_to_the_asset_host_is_followed_and_carries_nothing` |

## Gates

- [x] `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`
- [x] `cargo xtask verify --only layers | never-abort | purity | unsafe | commands-complete` (128 commands, none added)
- [x] `cargo test -p emblem-net -p emblem-blueprint -p emblem-domain -p emblem-engine -p emblem`
- [x] No gate file edited, no `#[allow(` added, no Accepted ADR edited (ADR-008 is new, Proposed).

## Owner

- [ ] `brew install minisign`; `minisign -G` (password); fill `FEED_URL` and `UPDATE_KEY` together; run `the_blueprints_constants_are_both_empty_or_both_usable`.
- [ ] The two signing commands by hand (runbook, "GitHub Releases, end to end", step 5); `gh release create v0.1.0` with FOUR files (the zip's `.minisig` too).
- [ ] Make the repo public (a private repo answers 404 to Emblem, which sends no token).
- [ ] Accept or reject ADR-008.
