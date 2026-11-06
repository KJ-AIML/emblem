# 2026-11-06: emblem-blueprint (L1)

Settings with their defaults, feature flags (all off), budgets and the default keymap. Task 5 of the P0 to P2 plan. Pure: no IO, no wall clock, no threads.

## What landed

- **`Settings`** (`settings.rs`): `tabs_position` (`Top`), `sleep_after_ms` (900 000), `pressure_warning_ms` (300 000), `shield` (true), `shield_paused_hosts` (empty `BTreeSet`), `search_engine` (`DuckDuckGo`), `script_socket` (false), `keep_awake_hosts` (empty `BTreeSet`). `Serialize + Deserialize + JsonSchema`. Reading is tolerant: a missing field takes its default, an unknown field is ignored (no `deny_unknown_fields`), and a field with an unknown or wrongly typed value (a newer version's `"yandex"`, `"shield":"yes"`) takes its own default while every other field, host sets included, is still read.
- **`SearchEngine::query_url`**: DuckDuckGo, Google, Bing, Kagi, Brave, Ecosia, Startpage, each with its public search URL; the query goes through `url::form_urlencoded::byte_serialize` (`"a b&c"` gives `https://duckduckgo.com/?q=a+b%26c`).
- **`Flags`** (`flags.rs`): `search_suggest`, `bookmarks_bar`, `easylist`, `lite_tabs`, all `false` (`Default` is derived). `Flags::all()` returns `(field name, getter)` pairs for the commands-complete gate (Task 12). A test keeps the list in step with the struct: the names equal the serialised field names, and each getter reads only its own flag.
- **`Budgets`** (`budgets.rs`): `const DEFAULT`: own process 60 MB, idle CPU 0 % (measured under 0.5 over 30 s), cold start 200 ms, new tab 10 ms, app size 20 MB.
- **`Keymap`** (`keymap.rs`): the 20 bindings of the design, `tab.selectIndex` nine times for `cmd-1` to `cmd-9`. `bindings()` lists them; `command_for(accelerator)` looks one up.
- **Dependencies**: `serde`, `schemars`, `url` (workspace); `serde_json` added to `[workspace.dependencies]` (already in the tree through `schemars` and `xtask`, so `Cargo.lock` and `THIRD_PARTY_NOTICES.md` did not change) and used as a dev-dependency.

## Numbers

- 26 unit tests in `emblem-blueprint`. RED first (17 of 19 failed on `todo!()` and zeroed stubs; the other 2 passed on an empty keymap and were then given a non-empty check), then GREEN. Fix round 1 added 7 tests and fix round 2 changed the not-an-object test (adds `[]`, `[1,2,3]`, `[[],{}]`, `null`, `true`) (RED: 4 of the new ones failed with `unknown variant` / `invalid type`; the accelerator and not-an-object tests pass by design; the schema test was added at GREEN), then GREEN.
- `scripts/ci-local.sh`: exit 0 (fmt, clippy, `cargo xtask verify` with layers, purity, unsafe, tests ok, deny, notices).

## Decided by agent

- `[decided-by-agent]` **Tolerant reading through a private `Stored` mirror.** `Settings::deserialize` reads `Stored` (every field an `Option`, read with an untagged `Known(T) | Unknown(IgnoredAny)` helper) and `From<Stored>` fills the `None`s from `Settings::default()`. A bad value costs only its own field. `Deserialize` is hand-written because `#[serde(from)]` makes `JsonSchema` describe `Stored`; a test checks the schema still lists all 8 fields as optional. A new `Settings` field missing from `Stored` or from `From<Stored>` does not compile, and so does a misspelt field name in `From`. What the compiler cannot see is serde-level drift (a `Stored` field renamed, or a key that no longer matches `Settings`): the round-trip test catches that, because it sets every field to a non-default value. `Deserialize` asks for a map (`deserialize_map` with a small `Visitor`), so a JSON array, which a derived struct would read field by field, is an error like any other non-object. The helper needs a self-describing format (JSON), which settings are. A set with one non-string element resets that whole set to empty (not per element).
- `[decided-by-agent]` **`#[serde(default)]` is on the struct, not on each field.** Each missing field gets the value from `Settings::default()`, which is the same result as a per-field default, with the defaults written once.
- `[decided-by-agent]` **Wire names: fields are `snake_case`, enum values are lowercase** (`"top"`, `"left"`, `"duckduckgo"`). The brief gives no wire format; lowercase avoids `duck_duck_go`.
- `[decided-by-agent]` **`Settings`, the enums and `Flags` also derive `JsonSchema`**, because ADR-001 F11 generates the Settings page from the schema.
- `[decided-by-agent]` **`Keymap` is a struct** (private `Vec`), because `Keymap::default()` as an inherent function trips `clippy::should_implement_trait`. `Keymap::default()` returns the `Keymap`; `bindings()` gives the `(id, accelerator)` slice the brief names.
- `[decided-by-agent]` **`Flags::all()` returns `&'static [(&'static str, FlagGetter)]`**, with `pub type FlagGetter = fn(&Flags) -> bool`, the same type as the brief's, named so clippy's `type_complexity` passes.
- `[decided-by-agent]` **`Budgets` fields are `u32`**; `idle_cpu_percent` is 0, as the brief says, and the doc comment records the 0.5 % measure.
- `[decided-by-agent]` **No dependency on `emblem-primitives` yet**: nothing in this crate uses it. Add it with the first type that does (the layers gate allows the edge).

## Still open

- `Settings` has no `flags` field. R6 wants a Settings switch for every flag; the page is generated from the schema, so embedding `Flags` (or generating the switches from `Flags::all()`) is for the Settings task.
- Unknown keys from newer versions are dropped on the next save: `Settings` does not keep them, so a downgrade-then-save loses a newer version's settings (an unknown enum value is lost the same way).
- `idle_cpu_percent: 0` is a target, not a limit a measurement can be compared with `<=`; the bench must use "under 0.5".
