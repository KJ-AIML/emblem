//! The import's I/O (P4 decision 20): the file panel (CSV only), a read of at most 16 MiB, the
//! domain's `parse_csv` and `plan`, the writes, `vault.imported`, then the Trash offer; and the
//! Search keychain import (`keychain::list_foreign("Search")`).
//!
//! P4 Task 0: nothing is in flight (Stream A).

/// The import in flight, if any.
#[derive(Debug, Default)]
pub struct Import {}
