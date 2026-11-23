//! A password shown on the Passwords page (P4 decision 18): `REVEAL_MS` (15 s), then hidden by a
//! one-shot timer. The secret lives only here; leaving the page hides it (`hide`).
//!
//! **Drawing it (V-L10).** GPUI draws only a `SharedString`, so the one text the row draws is made
//! ONCE per reveal (`Shown::text`), and every frame draws that same shared text, never a fresh
//! heap `String` of the password per frame (a long one is one shared buffer under a reference
//! count; GPUI keeps a short one, up to 23 bytes, inline in the `SharedString` value itself, so a
//! frame's clone of it is a copy inside that value, on no heap). It goes with the reveal. Neither
//! it nor GPUI's own shaped-text cache can be zeroed (best effort, as the threat model says); the
//! `Secret` it came from is, at once.

use emblem_primitives::{LoginId, Millis, Secret};
use gpui::SharedString;

/// The password shown now.
pub struct Shown {
    pub login: LoginId,
    /// What the row draws: made once from the secret when it is shown (the `Secret` is dropped,
    /// and so zeroed, right then).
    text: SharedString,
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
        let text = SharedString::from(secret.expose().to_owned());
        drop(secret);
        self.shown = Some(Shown {
            login,
            text,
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

    /// The text the row of `login` draws, if its password is the one shown: the same shared text
    /// every frame (no copy of the password per frame).
    pub fn shown_text(&self, login: LoginId) -> Option<SharedString> {
        self.shown
            .as_ref()
            .filter(|s| s.login == login)
            .map(|s| s.text.clone())
    }

    /// The password shown for `login`, if it is the one shown (the tests' check).
    #[cfg(test)]
    pub fn shown_for(&self, login: LoginId) -> Option<&str> {
        self.shown
            .as_ref()
            .filter(|s| s.login == login)
            .map(|s| s.text.as_str())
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

    /// V-L10: every frame draws the one text made when it was shown, never a fresh copy.
    #[test]
    fn the_shown_text_is_made_once_not_per_frame() {
        let mut r = Reveal::default();
        // Longer than GPUI's 23 inline bytes: one shared heap buffer, so a copy would show.
        let long = "Throwaway-Pass-1-long-enough-for-the-heap";
        r.show(LoginId(1), Secret::new(long.to_owned()), Millis(15));
        let first = r.shown_text(LoginId(1)).unwrap();
        let again = r.shown_text(LoginId(1)).unwrap();
        assert_eq!(first.as_str(), long);
        assert_eq!(first.as_ptr(), again.as_ptr(), "the same text, not a copy");
        assert!(r.shown_text(LoginId(2)).is_none());
        r.hide();
        assert!(r.shown_text(LoginId(1)).is_none());
    }
}
