# 2026-11-06: emblem-primitives (L0)

Typed ids, `SiteUrl`, `ErrorCode`, `Millis` and `Clock`, and `World`. Task 4 of the P0 to P2 plan. Pure: no IO, no wall clock, no threads.

## What landed

- **Ids** (`ids.rs`): `TabId`, `WindowId`, `SurfaceId`, `ReplyId`, each a `pub u64` newtype with `Copy + Eq + Hash + Ord + Serialize + Deserialize + JsonSchema` (`serde(transparent)`, so a bare number on the wire). `IdGen` keeps one counter per type; each starts at 1, so 0 is never issued.
- **`SiteUrl`** (`url.rs`): wraps `url::Url`. `parse` accepts `http`, `https`, `about`, `file` and returns `UrlError::SchemeNotAllowed` for anything else (`javascript:`, `data:`, `blob:`, `ftp:`, `view-source:`), `UrlError::Invalid` for non-URLs. `as_str`, `host_str`, `display_without_credentials`.
- **`ErrorCode`** and **`DisabledReason`** (`error.rs`): nine codes, `as_str()` is kebab-case, plus `Display`.
- **`Millis(u64)`** and **`trait Clock`** (`clock.rs`).
- **`World`** (`world.rs`): `Real` or `Named(String)`; `parse` takes 1 to 32 characters of `[a-z0-9-]`; `folder_name` is `Emblem` or `Emblem (<name>)`; `is_test` is true for every named world.
- **Dependencies** (root `[workspace.dependencies]`): `serde` (derive), `schemars` 1, `thiserror` 2, `url` 2. `THIRD_PARTY_NOTICES.md` regenerated; `cargo deny check licenses bans` passes (the `url` tree brings the `icu_*` crates, all Unicode-3.0, which is already allowed).

## Numbers

- 20 unit tests in `emblem-primitives`. RED first (18 of 19 failed on `todo!()` stubs), then GREEN.
- `scripts/ci-local.sh`: exit 0 (fmt, clippy, `cargo xtask verify` with layers, purity, unsafe, tests all ok, deny, notices).

## Decided by agent

- `[decided-by-agent]` **`SiteUrl` has no `Display`, and its `Debug` prints the URL without credentials.** `as_str()` keeps them (navigation needs them), so the only ways to leak a password into a log by accident are closed. The cost: a failed `assert_eq!` on two `SiteUrl`s that differ only in credentials shows two equal-looking values.
- `[decided-by-agent]` **`UrlError::Invalid` holds the parser's message as a `String`**, so `url::ParseError` is not part of this crate's public API.
- `[decided-by-agent]` **`WorldError` has `Empty`, `TooLong(len)` and `BadChar(char)`**, so a message can say what is wrong. Length is checked before characters; `len` counts characters.
- `[decided-by-agent]` **`World::is_test` is true for every `Named` world**, `dev` included (R9: any named world has its own profile folder and must not touch the real one).
- `[decided-by-agent]` **`IdGen` counters saturate at `u64::MAX`** instead of wrapping to 0 (which would break "never 0"); unreachable in practice.
- `[decided-by-agent]` **Only the ids derive serde and `JsonSchema`**, as the brief says. `SiteUrl`, `ErrorCode`, `Millis` and `World` do not yet.

## Still open

- `World::Named(String)` is a public variant, as the brief gives it, so `World::Named("../x".into())` skips validation and `folder_name` would build a bad path. Make the field private (or add a newtype) when the first caller outside this crate needs it.
- `ErrorCode` has no `EgressDenied`; AGENTS.md R2 names it. Add it with `emblem-net` (P3).
- No serde on `SiteUrl`, `ErrorCode`, `Millis`, `World`: add (through `parse` for `SiteUrl` and `World`, so deserialising validates) when the store or the script socket needs them.
- `url` pulls in `idna` and about 20 `icu_*`/`zero*` crates. Fine for now; revisit if build time or binary size matters.
