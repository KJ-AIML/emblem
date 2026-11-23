//! The passwords typed into the Passwords page (Add, Edit), held by the app under a `PadId` until
//! `vault.add` or `vault.edit` saves them (the effect takes the pad), or `Effect::VaultDropPad`
//! drops them (P4 decision 5). The engine only ever sees the id.
//!
//! At most `MAX_PADS` are held: a pad the page put that no command took (a refused command) is
//! dropped by the page itself, and the oldest goes first past the cap.

use std::collections::BTreeMap;

use emblem_primitives::{PadId, Secret};

/// The most pads held at once.
pub const MAX_PADS: usize = 8;

/// The pads of this run.
#[derive(Default)]
pub struct Pads {
    next: u64,
    held: BTreeMap<PadId, Secret>,
}

impl std::fmt::Debug for Pads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pads")
            .field("held", &self.held.len())
            .finish_non_exhaustive()
    }
}

impl Pads {
    /// Holds `secret`; answers its new id.
    pub fn put(&mut self, secret: Secret) -> PadId {
        self.next = self.next.saturating_add(1);
        let pad = PadId(self.next);
        self.held.insert(pad, secret);
        while self.held.len() > MAX_PADS {
            self.held.pop_first();
        }
        pad
    }

    /// Takes the pad out (it is no longer held).
    pub fn take(&mut self, pad: PadId) -> Option<Secret> {
        self.held.remove(&pad)
    }

    /// Drops the pad (the secret is zeroed as it drops).
    pub fn drop_pad(&mut self, pad: PadId) {
        self.held.remove(&pad);
    }

    /// How many are held.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.held.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Drops every pad (the flag went off, the page went).
    pub fn clear(&mut self) {
        self.held.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pad_is_taken_once_and_the_cap_holds() {
        let mut pads = Pads::default();
        let a = pads.put(Secret::new("Throwaway-Pass-1".to_owned()));
        assert!(
            pads.take(a)
                .is_some_and(|s| s.expose() == "Throwaway-Pass-1")
        );
        assert!(pads.take(a).is_none());
        for _ in 0..(MAX_PADS + 3) {
            pads.put(Secret::new("Throwaway-Pass-1".to_owned()));
        }
        assert_eq!(pads.len(), MAX_PADS);
        assert!(!format!("{pads:?}").contains("Throwaway"));
        pads.clear();
        assert!(pads.is_empty());
    }
}
