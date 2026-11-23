# ADR-008: Updates from GitHub Releases: an update request may follow GitHub's redirect to its download CDN

- **Status:** Proposed 2026-11-24
- **Date:** 2026-11-24
- **Decided by:** the release builder "R-upd" (an agent), under the owner's delegation for release 0.1.0 [decided-by-agent]. The owner accepts or rejects it.
- **Changes:** widens R2 (ADR-001 section 4) for ONE purpose, `Purpose::Update`, by one rule: its redirects. Nothing else in ADR-001 F15 changes: the feed URL and every zip URL in the signed feed stay on the feed's own host, over https, and the feed's signature and the zip's SHA-256 and signature are checked exactly as before.

## Context

The owner will publish Emblem's releases on GitHub Releases of `KJ-AIML/emblem`. GitHub serves a release asset in two steps:

1. `https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json` answers `302` to `https://github.com/KJ-AIML/emblem/releases/download/v0.1.0/appcast.json` (the same host);
2. that answers `302` to a signed, short-lived address on GitHub's download CDN: `https://release-assets.githubusercontent.com/...?...&sig=...` today (older: `objects.githubusercontent.com`, `github-releases.githubusercontent.com`).

The updater's rule until now (P3 Task 15) was "every request and every redirect on the feed's own host and port; a CDN on another name is refused". That rule refuses step 2, so updates from GitHub Releases could never work.

## Decision

1. **The feed and the zip stay on the feed's host.** `FEED_URL` is `https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json`; the feed's `url` is `https://github.com/KJ-AIML/emblem/releases/download/v<version>/Emblem-<version>.zip`. Both: https, no user name or password, no query, no fragment, on the feed's host and port (`emblem-domain::update`, unchanged, and `emblem-net::allowed` for `Update`, which now also refuses a query or a fragment in the first address).
2. **Only the `Update` purpose may leave its host, and only by redirect** (`emblem-net::follow_update_redirect`, one pure function, one table `UpdateRedirects`):
   - status `301`, `302`, `307` or `308` only (a `303`, `300`, `304`... is refused);
   - at most `MAX_REDIRECTS` (3) hops for one request; the 4th is refused, and so is any address already asked in the same request (a loop);
   - the target must be `https` (never down from https), carry no user name or password, and have no fragment;
   - its host is either the feed's (same port, no query) or one of `emblem_blueprint::UPDATE_ASSET_HOSTS`, compared WHOLE (ASCII case aside), never as a suffix, on port 443 only. A query is allowed there only: it is the CDN's own signed token;
   - a relative `Location` is read against the current address and judged as the result; a missing or unusable one is refused.
   Every refusal is `ErrorCode::EgressDenied` (`NetError::Denied`), with a fixed reason (`RedirectDenied::message`), and nothing is asked of the refused target.
3. **The allow-list is one constant next to the feed's**: `emblem_blueprint::UPDATE_ASSET_HOSTS = ["release-assets.githubusercontent.com", "objects.githubusercontent.com", "github-releases.githubusercontent.com"]`. A later move of the feed changes `FEED_URL` and this list, and nothing else. The app passes it into `Purpose::Update { feed_host, asset_hosts }`; `emblem-net` has no host name of its own.
4. **A hop carries nothing.** Each hop is a new request on a new agent (no cookie jar: ureq's `cookies` feature is off; no connection reuse) with only `Accept` and `User-Agent`. No `Cookie` the previous answer set, no `Authorization`, no credentials from the address (refused, point 2).
5. **What is trusted does not depend on the CDN.** The feed is accepted only if its minisign (ed25519) signature by the compiled-in `UPDATE_KEY` verifies over its exact bytes; the zip only if its SHA-256 equals the signed feed's and its own `.minisig` verifies; the unpacked bundle only if its id, version and build are the feed's and `codesign --verify` passes. A CDN (or anyone who controls one of its names) can at most refuse to serve, or serve bytes that are then refused.
6. **Updates stay OFF in this build.** `FEED_URL` and `UPDATE_KEY` are still empty; the owner fills both together after `minisign -G` (`docs/emblem/updates.md`).

## Why it is safe

- R2's point is that Emblem asks only hosts that a fixed rule names. It still does: the rule names exactly three more hosts, for one purpose, only as a redirect target from the feed host, over https.
- The asset hosts are GitHub's, not a page's or a person's: nothing a website does can make Emblem ask them (no other purpose may), and the feed or zip URL can never name them (the domain refuses another host).
- Integrity never rested on the host: the P3 updater already treated the feed host as untrusted transport. Signature first, then parse; hash and signature of the zip as it is streamed; the bundle's identity after unpacking.
- Privacy: a request to the CDN tells GitHub what a request to `github.com` already told it (that this address checks for an Emblem update), with the same user agent and no cookie.

## Alternatives refused

- **Our own update host or CDN.** Costs money and upkeep, adds a server to keep patched and a domain to keep, and buys no security: the signature already makes the host untrusted. It remains possible later: change `FEED_URL` and `UPDATE_ASSET_HOSTS`.
- **GitHub Pages** (`kj-aiml.github.io/emblem/appcast.json`, no redirect). Needs a second publishing flow (a `gh-pages` branch or Actions, the repo public or a paid plan for Pages), a 100 MB file limit and a soft bandwidth limit for the zips, and either the zips in git history or the zips still on Releases (and then the redirect is back). Two places to keep in step for every release.
- **Pinning the CDN's IP addresses.** GitHub's ranges change without notice (they are published in `api.github.com/meta`, which would itself be a network request), so a pin breaks updates silently; and an IP literal is weaker than a name checked by TLS. Refused.
- **A suffix rule (`*.githubusercontent.com`).** It would also allow `raw.githubusercontent.com` and `user-images.githubusercontent.com`, where anyone can put files. Content is still verified, but R2 is an allow-list of names, not a pattern; exact names only.
- **Following every redirect for updates.** Turns R2 into "any host the server names". Refused.

## Consequences

- If GitHub moves its download CDN to a new name, updates fail closed (`Denied`: Settings says "Emblem refused to contact that address.") until a build with the new name in `UPDATE_ASSET_HOSTS` is installed BY HAND. The runbook says how to tell (`curl -sI` on the asset shows the `Location`).
- `releases/latest/download/` follows only the latest release that is not a draft and not a pre-release; publishing a pre-release does not reach anyone, which is the way to stage one.
- Mutation-tested: widening the list to a suffix match, allowing http, dropping the hop limit, and sending `Authorization` on a hop each fail a test (`log/checklist-rel-upd.md`).
