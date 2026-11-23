//! The forms script of the vault (P4, decisions 8, 11 and 12): which content world it runs in, the
//! name of its message handler, its source, and when a view gets it.
//!
//! The script and its handler live in a content world of their own (`WORLD`), not the `Emblem`
//! world that `page.text`, find and eval use, so neither a page nor a script-socket command can
//! reach them. A private view never gets them (R4), and nor does any view while the `passwords`
//! flag is off (R6).
//!
//! P4 Task 0: the names and the shape; the script is empty and `scripts_for` says no (Stream C).

use emblem_domain::vault::Site;
use emblem_engine::WebError;
use emblem_primitives::{HoldId, Secret, TabId, Username};

use crate::WkEngine;

/// The content world of the forms script and its handler.
pub const WORLD: &str = "EmblemVault";

/// The name of the message handler, in `WORLD` only.
pub const HANDLER: &str = "emblemVault";

/// The forms script's source (at most 16 KB, decision 22).
pub const SCRIPT: &str = include_str!("forms.js");

/// Does a view get the forms script and its handler? Never a private one, never with the flag off.
/// Task 0: no view does.
pub fn scripts_for(_private: bool, _flag_on: bool) -> bool {
    false
}

/// What every Task 0 call that can fail answers.
const NOT_BUILT_YET: &str = "not built yet";

impl WkEngine {
    /// The `passwords` flag changed (`Effect::SetFormsEnabled`): on, new views get the script and
    /// its handler (and a live view its next document); off, the handler goes from every live view
    /// and the holds are dropped. Task 0: nothing.
    pub fn set_forms_enabled(&mut self, _on: bool) {}

    /// Fills `tab`'s page on `site`: `user` into an empty name box, and `secret` into the password
    /// box (`None`: a first step, the name only). The script checks the origin once more when it
    /// writes; `done` gets whether it wrote. Task 0: `Err`.
    pub fn vault_fill(
        &self,
        _tab: TabId,
        _site: &Site,
        _user: &Username,
        _secret: Option<&Secret>,
        _done: Box<dyn FnOnce(bool)>,
    ) -> Result<(), WebError> {
        Err(WebError::new(NOT_BUILT_YET))
    }

    /// Runs `f` on the password a page sent, held as `hold` (at most 5 minutes), if it is still
    /// held. The secret never leaves this call. Task 0: none is held.
    pub fn vault_with_hold<R>(&self, _hold: HoldId, _f: impl FnOnce(&Secret) -> R) -> Option<R> {
        None
    }

    /// Forgets the password held as `hold`. Task 0: nothing is held.
    pub fn vault_drop_hold(&mut self, _hold: HoldId) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_and_the_empty_script() {
        assert_eq!(WORLD, "EmblemVault");
        assert_eq!(HANDLER, "emblemVault");
        assert!(SCRIPT.len() <= 16 * 1024);
        assert!(SCRIPT.contains("(() => {})();"));
        // A private view never gets it, whatever the flag.
        assert!(!scripts_for(true, true));
        assert!(!scripts_for(true, false));
    }
}
