# 2026-11-06: emblem-primitives, serde and a checked world name

Follow-up to the primitives entry, ahead of Task 6 (tabs, events and sessions persist as JSON). Pure: no IO, no wall clock, no threads.

## What landed

- **`Millis`**: `Serialize + Deserialize + JsonSchema`, `serde(transparent)`: a bare number on the wire.
- **`ErrorCode`**: `Serialize + Deserialize + JsonSchema` with `rename_all = "kebab-case"`. A test checks every code serialises to exactly `as_str()` and reads back, and that an unknown string is an error.
- **`SiteUrl`**: serialises as its `as_str()` string; deserialising goes through `SiteUrl::parse`, so `javascript:`, `data:`, `ftp:`, `blob:` and garbage are errors (the message names the scheme). `JsonSchema` by hand: `{"type":"string","format":"uri"}`.
- **`World::Named(WorldName)`** (R9): `WorldName` has a private `String` field and `as_str()`; `World::parse` is the only way to make one. `folder_name` and the tests are updated. Two `compile_fail` doc tests (on `World::Named`) pin it: `World::Named("../x".into())` fails with E0277 and `World::Named(WorldName("../x".to_owned()))` with E0423 (checked by hand, the error codes in the attribute are only enforced on nightly), next to one that compiles.
- `serde_json` is a dev-dependency (already in the tree; `Cargo.lock` gains one line, `THIRD_PARTY_NOTICES.md` is unchanged).

## Numbers

- 29 unit tests and 3 doc tests in `emblem-primitives` (was 20). RED first: the new tests did not compile (17 errors: no `Serialize`/`Deserialize`/`JsonSchema` on `Millis`, `ErrorCode`, `SiteUrl`); for the `World` guarantee the old enum failed the `compile_fail` doc test ("compile fail ... FAILED"), then GREEN.
- `scripts/ci-local.sh`: exit 0.

## Decided by agent

- `[decided-by-agent]` **`SiteUrl` serialises with its credentials** (`as_str()`), because the wire form must round-trip and navigation needs them. A record that must not hold a password has to scrub the URL before it is written; `Debug` and `display_without_credentials` still hide them.
- `[decided-by-agent]` **`ErrorCode` serde is derived with `rename_all = "kebab-case"`** instead of hand-written from `as_str()`; the test that compares the two is the guard against drift.
- `[decided-by-agent]` **`World` itself has no serde yet**; nothing needs it.

## Still open

- `EgressDenied` is still missing from `ErrorCode` (P3, `emblem-net`).
