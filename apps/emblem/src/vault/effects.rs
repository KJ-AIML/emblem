//! What the app does for each vault effect (P4): load the index, fill, compare, save, edit,
//! delete, reveal, copy, import, and the Trash offer. Run off the main thread where a keychain or
//! Touch ID is involved, with the answers given to the engine through the internal commands
//! (`vault.indexLoaded`, `vault.compared`, `vault.imported`).
//!
//! P4 Task 0: `run` does nothing (Stream A).

use emblem_engine::Effect;

use super::backend::VaultBackend;
use super::clip::Clip;
use super::import::Import;
use super::pad::Pads;
use super::reveal::Reveal;

/// What the vault effects work with: the backend and the secrets held for a moment.
#[allow(dead_code, reason = "P4 skeleton: A removes this")]
pub struct VaultCtx {
    pub backend: VaultBackend,
    pub pads: Pads,
    pub clip: Clip,
    pub reveal: Reveal,
    pub import: Import,
}

impl VaultCtx {
    pub fn new(backend: VaultBackend) -> VaultCtx {
        VaultCtx {
            backend,
            pads: Pads::default(),
            clip: Clip::default(),
            reveal: Reveal::default(),
            import: Import::default(),
        }
    }
}

/// Runs one vault effect (`wiring::Owed::vault`, after the call that made it). Task 0: nothing.
pub fn run(effect: &Effect, _ctx: &mut VaultCtx) {
    match effect {
        Effect::VaultLoadIndex
        | Effect::VaultFill { .. }
        | Effect::VaultCheckSignIn { .. }
        | Effect::VaultCompare { .. }
        | Effect::VaultSave { .. }
        | Effect::VaultDropHold { .. }
        | Effect::VaultDropPad { .. }
        | Effect::VaultReveal { .. }
        | Effect::VaultCopyPassword { .. }
        | Effect::VaultEdit { .. }
        | Effect::VaultDelete { .. }
        | Effect::VaultImport { .. }
        | Effect::VaultTrashFile => {}
        // Not the vault's: `wiring::AppWeb` never puts another effect here.
        _ => {}
    }
}
