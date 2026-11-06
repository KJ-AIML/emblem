# ADR-003: The store is `redb`, not SQLite

- **Status:** Accepted 2026-11-06
- **Date:** 2026-11-06
- **Decided by:** the designer, under the owner's delegation ("up to your call", ADR-001 section 5). The owner may overturn it.
- **Changes:** ADR-001 section 5 already replaces the owner's baseline store (Postgres, `sqlx`, RLS, `TenantTx`) with `redb`. This record gives the reason for `redb` over SQLite, the nearer alternative, and fixes the rules that follow from it.

Labels as in ADR-001: **[call]** is the designer's choice, open to change.

## Context

Emblem is one person on one machine. The store holds the session (tabs and windows), history, settings and, in later phases, bookmarks, downloads and site records. There are no tenants, no other writers and no server. The baseline's reasons for SQL (many tenants, row-level security, joins across many tables) do not apply. What does apply: a crash or power cut must not lose or corrupt the session, a second launch of the same profile must not open the store, and a Clear command must really clear.

## Decision [call]

1. **The store is `redb`,** a pure-Rust embedded key-value database with ACID transactions. **One file per profile,** inside the profile folder (R9 gives every test world its own folder).
2. **`redb` is used only by `emblem-store`** (L3). `xtask verify[layers]` forbids it elsewhere. Profile isolation is the store's type, `ProfileTx`, as `TenantTx` was in Mesh: no store function takes anything else.
3. **`compact()` runs after every clear.** `redb` keeps deleted data in free pages of the file, so deleting is not erasing. Clear History, removing a site's data and deleting a profile each end with a `compact()` of that profile's file. That makes the Clear commands true on disk and not only in the API, and it keeps R4 (private means nothing on disk) from being undone by a later delete.
4. **A second open of the same file fails with `StoreError::Locked`.** The second launch brings the first to the front and exits.
5. **Table layout, key encoding and migrations are the builder's call** (ADR-001 section 9), made where the store is written.

## Why `redb` over SQLite [call]

- **A Rust-only stack.** SQLite is C. Using it means a C build step and an FFI crate, which puts `unsafe` into a place where ADR-002 says there is none. `redb` brings no C and no FFI of ours, so `emblem-store` stays under `unsafe_code = "forbid"`.
- **One file, no sidecars.** A `redb` database is a single file. SQLite's write-ahead log adds `-wal` and `-shm` files, so "one file per profile" would need care when copying, deleting and compacting.
- **The data is key-value shaped.** Records are read by key or scanned in order. Ranking for the address field is pure code, and its index is built in memory from the store (ADR-001 F3), so the store needs no query language.
- **Light.** No SQL parser or planner in the process. The app has a 60 MB budget (ADR-001 section 3).
- **Crash safety without a mode to pick.** Writes are copy-on-write and atomic per transaction.

## What it costs

- **No SQL tooling.** A profile cannot be opened with the `sqlite3` shell. Debugging uses a dump in a test helper or `emblem-bench`, not ad hoc queries.
- **Secondary indexes are ours.** Anything searched by more than its key is a second table that the store keeps in step inside the same transaction.
- **`compact()` needs exclusive access to the database** and costs time on a big file. It runs only after clears, never on a timer.
- **A younger project than SQLite.** The mitigation is the narrow surface: one crate and one transaction type, so a change of store is a change of one crate.

## Alternatives considered

- **SQLite (`rusqlite`).** Richer queries, full-text search, universal tooling. Rejected for the reasons above. It stays the fallback if history search outgrows an in-memory index.
- **Plain JSON files.** Simple, but there is no transaction across files and no atomic multi-record write, so "a command can't half-happen" would rest on rename tricks. Rejected.
