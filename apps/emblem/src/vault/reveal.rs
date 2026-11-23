//! A password shown on the Passwords page (P4 decision 18): `REVEAL_MS` (15 s), then hidden by a
//! one-shot timer. The secret lives only here; leaving the page hides it (`hide`).

use emblem_primitives::{LoginId, Millis, Secret};

/// The password shown now.
pub struct Shown {
    pub login: LoginId,
    pub secret: Secret,
    pub until: Millis,
    /// Which showing this is: a timer hides only its own.
    pub serial: u64,
}

/// The password shown now, if any.
#[derive(Default)]
pub struct Reveal {
    shown: Option<Shown>,
    serial: u64,
}

impl std::fmt::Debug for Reveal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reveal")
            .field("login", &self.shown.as_ref().map(|s| s.login))
            .field("until", &self.shown.as_ref().map(|s| s.until))
            .finish_non_exhaustive()
    }
}

impl Reveal {
    /// Shows `secret` for `login` until `until`, in place of any other; answers the serial its
    /// timer hides.
    pub fn show(&mut self, login: LoginId, secret: Secret, until: Millis) -> u64 {
        self.serial = self.serial.saturating_add(1);
        self.shown = Some(Shown {
            login,
            secret,
            until,
            serial: self.serial,
        });
        self.serial
    }

    /// The timer of showing `serial` ran out: it is hidden if it is still the one shown. Answers
    /// whether something was hidden.
    pub fn due(&mut self, serial: u64) -> bool {
        if self.shown.as_ref().is_some_and(|s| s.serial == serial) {
            self.shown = None;
            return true;
        }
        false
    }

    /// Hides whatever is shown (Hide, the page went, the flag went off). Answers whether
    /// something was.
    pub fn hide(&mut self) -> bool {
        self.shown.take().is_some()
    }

    /// The password shown for `login`, if it is the one shown.
    pub fn shown_for(&self, login: LoginId) -> Option<&str> {
        self.shown
            .as_ref()
            .filter(|s| s.login == login)
            .map(|s| s.secret.expose())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_its_own_timer_hides_a_showing() {
        let mut r = Reveal::default();
        let first = r.show(
            LoginId(1),
            Secret::new("Throwaway-Pass-1".to_owned()),
            Millis(15),
        );
        let second = r.show(
            LoginId(2),
            Secret::new("Throwaway-Pass-2".to_owned()),
            Millis(20),
        );
        assert!(!r.due(first), "an older timer leaves the newer showing");
        assert_eq!(r.shown_for(LoginId(2)), Some("Throwaway-Pass-2"));
        assert_eq!(r.shown_for(LoginId(1)), None);
        assert!(r.due(second));
        assert!(r.shown_for(LoginId(2)).is_none());
        r.show(
            LoginId(3),
            Secret::new("Throwaway-Pass-3".to_owned()),
            Millis(9),
        );
        assert!(!format!("{r:?}").contains("Throwaway"));
        assert!(r.hide());
        assert!(!r.hide());
    }
}
