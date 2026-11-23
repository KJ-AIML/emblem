//! The Passwords page (`emblem://passwords`, P4 decision 19), opened with ⌥⌘L or the App menu's
//! Passwords….
//!
//! P4 Task 0: a placeholder, its title and one line that says where the switch is (or, with the
//! flag on, that nothing is listed yet). Stream A draws the list, search, Add, Edit, Delete,
//! Show, Copy, the Never list and Import here.

use emblem_domain::{BrowserState, InternalPage};
use gpui::{AnyElement, IntoElement};

use super::PageView;

/// What the page says with the `passwords` flag off.
pub const OFF: &str =
    "Turn on Passwords in Settings to save sign-ins and offer them under sign-in fields.";

/// What the page says with the flag on and nothing to list.
pub const EMPTY: &str = "The passwords you save will be listed here.";

/// The page's one line for `state`.
pub fn line(state: &BrowserState) -> &'static str {
    if state.settings.flags.passwords {
        EMPTY
    } else {
        OFF
    }
}

/// The page as the slot draws it.
pub fn page(state: &BrowserState) -> AnyElement {
    PageView {
        title: InternalPage::Passwords.title(),
        empty: line(state),
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_follows_the_flag() {
        let mut st = BrowserState::default();
        assert_eq!(line(&st), OFF);
        st.settings.flags.passwords = true;
        assert_eq!(line(&st), EMPTY);
        assert_eq!(InternalPage::Passwords.title(), "Passwords");
    }
}
