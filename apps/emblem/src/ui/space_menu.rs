//! The space menu (P6): what the bottom bar's chevron, its "…" and a right click on a dot open.
//!
//! Top to bottom, in one `Popover` menu (`popover`, drawn by the bar, `foot`):
//!
//! - **the spaces**: each with its emoji, its name, a check on the current one and `⌃1` to `⌃9` for
//!   the first nine (the keys `app.rs` binds while the `spaces` flag is on); a click enters it;
//! - a rule, then the actions for the space the menu is about (the current one from the chevron,
//!   the dot's own from a right click): **New Space…** (not at the 32-space limit: a line says so
//!   instead), a status line (**Signed in** or **Signed out**: whether the space shares the profile's
//!   cookies, which decides what Delete erases), **Rename “X”…**, **Icon…**, **Colour…** (the Colour card: eight swatches), **Move Left**
//!   and **Move Right** where there is room, **Delete “X”…** (never on the first space);
//! - a rule, a **Profile** line, then the profiles with a check on the current one (only with two or
//!   more), **New Profile…** (not at the 16-profile limit: a line says so instead), **Rename
//!   Profile…** and **Delete Profile…** (never on Personal).
//!
//! Everything under the spaces is `pinned` (`popover::Row::pinned`): with a long list of spaces they
//! stay in reach, and in a window too low to hold them the whole menu scrolls as one list
//! (`popover::pinning`). Every row asks for an `Action`; the bar runs it the way a menu item runs a
//! command (`Foot::run`, which calls `Browser::ui`) or opens the card it names. This module is pure:
//! it builds rows from a `BrowserState`, no window, no GPUI.
//!
//! The profile menu the new-tab page's chip opens (`foot::open_profile_menu`) is `profile_rows`.

use emblem_domain::BrowserState;
use emblem_primitives::SpaceId;

use crate::ui::popover::{Lead, Row};
use crate::ui::space_forms::{
    Action, Card, SIGNED_IN, SIGNED_OUT, SPACE_CAP, at_profile_cap, at_space_cap, profile_menu,
    profiles_full_line,
};

/// The hint of the space at `index` of the list: `⌃1`..`⌃9` on macOS and `Alt+1`..`Alt+9` on
/// Windows/PC (`Keymap::for_pc`), for the first nine spaces.
pub(crate) fn key_hint_for(index: usize, pc: bool) -> Option<String> {
    (index < 9).then(|| {
        if pc {
            format!("Alt+{}", index + 1)
        } else {
            format!("\u{2303}{}", index + 1)
        }
    })
}

/// The hint of the space at `index` of the list for the current platform.
fn key_hint(index: usize) -> Option<String> {
    key_hint_for(index, cfg!(windows))
}

/// The rows of the space menu for a menu about `about` (the current space when it is gone). The
/// first space is index 0 of `state.spaces.list()`.
pub fn rows(state: &BrowserState, about: SpaceId) -> Vec<Row<Action>> {
    let current = state.spaces.current();
    let about = if state.spaces.get(about).is_some() {
        about
    } else {
        current
    };
    let mut rows: Vec<Row<Action>> = state
        .spaces
        .list()
        .iter()
        .enumerate()
        .map(|(index, space)| {
            let row = Row::item(space.name.clone(), Action::Enter(space.id))
                .lead(if crate::agent_session::has_agent_mark(space) {
                    Lead::Agent
                } else {
                    Lead::Emoji(space.icon.clone())
                })
                .checked(space.id == current);
            match key_hint(index) {
                Some(hint) => row.hint(hint),
                None => row,
            }
        })
        .collect();
    // From here down the rows are pinned: the actions stay in reach under a long list.
    rows.push(Row::rule().pinned());
    if at_space_cap(state) {
        rows.push(Row::status(format!("You have {SPACE_CAP} spaces.")).pinned());
    } else {
        rows.push(Row::item("New Space\u{2026}", Action::Open(Card::NewSpace)).pinned());
    }
    if let (Some(at), Some(this)) = (state.spaces.index_of(about), state.spaces.get(about)) {
        let last = state.spaces.list().len().saturating_sub(1);
        // P5's status line, back (P6 review M1): whether this space shares the profile's sign-ins
        // decides what Delete erases and nothing else on screen says it. The words are P5's.
        rows.push(
            Row::status(if this.shares_sign_ins {
                SIGNED_IN
            } else {
                SIGNED_OUT
            })
            .pinned(),
        );
        rows.push(
            Row::item(
                format!("Rename \u{201c}{}\u{201d}\u{2026}", this.name),
                Action::Open(Card::RenameSpace(about)),
            )
            .pinned(),
        );
        rows.push(Row::item("Icon\u{2026}", Action::Open(Card::Icons(about))).pinned());
        rows.push(Row::item("Colour\u{2026}", Action::Open(Card::SpaceColour(about))).pinned());
        if at > 0 {
            rows.push(
                Row::item(
                    "Move Left",
                    Action::Move {
                        space: about,
                        to: at.saturating_sub(1),
                    },
                )
                .pinned(),
            );
        }
        if at < last {
            rows.push(
                Row::item(
                    "Move Right",
                    Action::Move {
                        space: about,
                        to: at.saturating_add(1),
                    },
                )
                .pinned(),
            );
        }
        if about != SpaceId::FIRST {
            rows.push(
                Row::item(
                    format!("Delete \u{201c}{}\u{201d}\u{2026}", this.name),
                    Action::Open(Card::DeleteSpace(about)),
                )
                .pinned(),
            );
        }
    }
    rows.push(Row::rule().pinned());
    rows.push(Row::status("Profile").pinned());
    let profiles = &state.profiles;
    if profiles.several() {
        rows.extend(profiles.list().iter().map(|p| {
            Row::item(p.name.clone(), Action::SwitchProfile(p.id.clone()))
                .checked(&p.id == profiles.current())
                .pinned()
        }));
    }
    if at_profile_cap(state) {
        rows.push(Row::status(profiles_full_line()).pinned());
    } else {
        rows.push(Row::item("New Profile\u{2026}", Action::Open(Card::NewProfile)).pinned());
    }
    rows.push(
        Row::item(
            "Rename Profile\u{2026}",
            Action::Open(Card::RenameProfile(profiles.current().clone())),
        )
        .pinned(),
    );
    if !profiles.current().is_personal() {
        rows.push(
            Row::item(
                "Delete Profile\u{2026}",
                Action::Open(Card::DeleteProfile(profiles.current().clone())),
            )
            .pinned(),
        );
    }
    rows
}

/// The profile menu the new-tab page's chip opens: the profiles with a check on the current one,
/// then New Profile…, Rename Profile… and Delete Profile… (`space_forms::profile_menu`, whose
/// actions are pinned under a long list).
pub fn profile_rows(state: &BrowserState) -> Vec<Row<Action>> {
    profile_menu(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{Profile, Profiles, Space, Spaces};
    use emblem_primitives::ProfileId;

    use crate::ui::popover::{RowKind, fit, max_height, pinning, scroll_index};
    use crate::ui::space_forms::action_is_current;

    fn space(id: u64, name: &str, icon: &str, accent: u8) -> Space {
        Space {
            id: SpaceId::from_raw(id),
            name: name.to_owned(),
            icon: icon.to_owned(),
            shares_sign_ins: true,
            agent: false,
            accent,
            new_tab: None,
        }
    }

    /// A state with `n` spaces (Personal, then Space 2 ...), `current` (1-based) entered, and
    /// `profiles` as (id, name) with the first current.
    fn state(n: u64, current: u64, profiles: &[(&str, &str)]) -> BrowserState {
        let mut st = BrowserState::default();
        st.settings.flags.spaces = true;
        let mut list = vec![space(1, "Personal", "\u{1f3e0}", 0)];
        list.extend((2..=n).map(|k| space(k, &format!("Space {k}"), "\u{1f4bc}", 0)));
        st.spaces = Spaces::from_parts(list, SpaceId::from_raw(current));
        st.profiles = Profiles::from_parts(
            profiles
                .iter()
                .map(|(id, name)| Profile {
                    id: ProfileId::parse(id).unwrap(),
                    name: (*name).to_owned(),
                })
                .collect(),
            ProfileId::parse(profiles.first().map_or("personal", |p| p.0)).unwrap(),
        );
        st
    }

    fn labels(rows: &[Row<Action>]) -> Vec<String> {
        rows.iter()
            .map(|r| match r.kind {
                RowKind::Rule => "-".to_owned(),
                _ => r.label.clone(),
            })
            .collect()
    }

    fn sid(n: u64) -> SpaceId {
        SpaceId::from_raw(n)
    }

    #[test]
    fn the_menu_of_three_spaces_and_one_profile_from_the_chevron() {
        let st = state(3, 2, &[]);
        let rows = rows(&st, st.spaces.current());
        assert_eq!(
            labels(&rows),
            [
                "Personal",
                "Space 2",
                "Space 3",
                "-",
                "New Space\u{2026}",
                "Signed in",
                "Rename \u{201c}Space 2\u{201d}\u{2026}",
                "Icon\u{2026}",
                "Colour\u{2026}",
                "Move Left",
                "Move Right",
                "Delete \u{201c}Space 2\u{201d}\u{2026}",
                "-",
                "Profile",
                "New Profile\u{2026}",
                "Rename Profile\u{2026}",
            ]
        );
    }

    #[test]
    fn the_spaces_have_their_emoji_a_check_on_the_current_and_ctrl_n_on_the_first_nine() {
        let st = state(11, 3, &[]);
        let rows = rows(&st, st.spaces.current());
        let spaces = &rows[..11];
        assert!(spaces.iter().all(|r| r.kind == RowKind::Item && !r.pinned));
        let checked: Vec<usize> = spaces
            .iter()
            .enumerate()
            .filter(|(_, r)| r.checked)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(checked, [2]);
        assert_eq!(
            spaces[0].lead,
            Some(Lead::Emoji("\u{1f3e0}".to_owned())),
            "the first space's own icon"
        );
        assert_eq!(spaces[1].lead, Some(Lead::Emoji("\u{1f4bc}".to_owned())));
        let hints: Vec<Option<&str>> = spaces.iter().map(|r| r.hint.as_deref()).collect();
        let expected: [Option<&str>; 11] = if cfg!(windows) {
            [
                Some("Alt+1"),
                Some("Alt+2"),
                Some("Alt+3"),
                Some("Alt+4"),
                Some("Alt+5"),
                Some("Alt+6"),
                Some("Alt+7"),
                Some("Alt+8"),
                Some("Alt+9"),
                None,
                None,
            ]
        } else {
            [
                Some("\u{2303}1"),
                Some("\u{2303}2"),
                Some("\u{2303}3"),
                Some("\u{2303}4"),
                Some("\u{2303}5"),
                Some("\u{2303}6"),
                Some("\u{2303}7"),
                Some("\u{2303}8"),
                Some("\u{2303}9"),
                None,
                None,
            ]
        };
        assert_eq!(hints, expected);
        // Both platform hint formats stay covered on every OS and match their Keymap (B-04).
        let mac_km = emblem_blueprint::Keymap::default();
        let pc_km = mac_km.for_pc();
        for idx in 0..9_usize {
            let expected_params = format!("{{\"index\":{}}}", idx + 1);
            let mac_b = mac_km
                .bindings()
                .iter()
                .find(|b| b.id == "space.enterIndex" && b.params == Some(expected_params.as_str()))
                .expect("mac space.enterIndex binding");
            assert_eq!(mac_b.accel, format!("ctrl-{}", idx + 1));
            assert_eq!(
                key_hint_for(idx, false).as_deref(),
                Some(format!("\u{2303}{}", idx + 1).as_str())
            );
            let pc_b = pc_km
                .bindings()
                .iter()
                .find(|b| b.id == "space.enterIndex" && b.params == Some(expected_params.as_str()))
                .expect("pc space.enterIndex binding");
            assert_eq!(
                key_hint_for(idx, true),
                Some(crate::ui::win_menu::format_pc_accel(pc_b.accel))
            );
        }
        assert_eq!(key_hint_for(9, false), None);
        assert_eq!(key_hint_for(9, true), None);
        // Each asks to enter its own space.
        assert_eq!(spaces[4].action, Some(Action::Enter(SpaceId::from_raw(5))));
    }

    /// The actions are about the space the menu is about: the current one from the chevron, the
    /// dot's own from a right click; the check stays on the current one.
    #[test]
    fn a_right_click_menu_is_about_its_own_space_and_the_check_stays_on_the_current() {
        let st = state(4, 1, &[]);
        let rows = rows(&st, sid(3));
        let l = labels(&rows);
        assert!(l.contains(&"Rename \u{201c}Space 3\u{201d}\u{2026}".to_owned()));
        assert!(l.contains(&"Delete \u{201c}Space 3\u{201d}\u{2026}".to_owned()));
        let by = |label: &str| {
            rows.iter()
                .find(|r| r.label == label)
                .and_then(|r| r.action.clone())
        };
        assert_eq!(
            by("Rename \u{201c}Space 3\u{201d}\u{2026}"),
            Some(Action::Open(Card::RenameSpace(sid(3))))
        );
        assert_eq!(by("Icon\u{2026}"), Some(Action::Open(Card::Icons(sid(3)))));
        assert_eq!(
            by("Colour\u{2026}"),
            Some(Action::Open(Card::SpaceColour(sid(3)))),
            "Colour… opens the Colour card (eight swatches), not a list in the menu"
        );
        assert_eq!(
            by("Move Left"),
            Some(Action::Move {
                space: sid(3),
                to: 1
            })
        );
        assert_eq!(
            by("Move Right"),
            Some(Action::Move {
                space: sid(3),
                to: 3
            })
        );
        assert_eq!(rows.iter().filter(|r| r.checked).count(), 1);
        assert!(rows[0].checked, "Personal is the current space");
        // A space that is gone falls back to the current one.
        let gone = super::rows(&st, sid(99));
        assert!(labels(&gone).contains(&"Rename \u{201c}Personal\u{201d}\u{2026}".to_owned()));
    }

    /// P6 review M1: the menu says whether the space it is about shares the profile's sign-ins (P5's
    /// status line, its exact words): it decides what Delete erases and nothing else in the sidebar
    /// shows it. It is about the right-clicked space, not the current one.
    #[test]
    fn the_menu_says_whether_its_space_is_signed_in_or_signed_out() {
        use crate::ui::space_forms::{SIGNED_IN, SIGNED_OUT};
        assert_eq!((SIGNED_IN, SIGNED_OUT), ("Signed in", "Signed out"));
        let mut st = state(3, 1, &[]);
        let mut list = st.spaces.list().to_vec();
        list[2].shares_sign_ins = false; // Space 3 has its own cookies
        st.spaces = Spaces::from_parts(list, sid(1));
        let status = |about: u64| -> Vec<String> {
            rows(&st, sid(about))
                .iter()
                .filter(|r| {
                    r.kind == RowKind::Status && (r.label == SIGNED_IN || r.label == SIGNED_OUT)
                })
                .map(|r| r.label.clone())
                .collect()
        };
        // Exactly one line, about the space the menu is about (the current space is Personal).
        assert_eq!(status(1), [SIGNED_IN]);
        assert_eq!(status(2), [SIGNED_IN]);
        assert_eq!(status(3), [SIGNED_OUT]);
        // It is a pinned status line that cannot be chosen, above that space's own actions.
        let rows = rows(&st, sid(3));
        let at = rows.iter().position(|r| r.label == SIGNED_OUT).unwrap();
        assert!(rows[at].pinned && !rows[at].selectable());
        let rename = rows
            .iter()
            .position(|r| r.label.starts_with("Rename \u{201c}"))
            .unwrap();
        assert!(at < rename, "the line leads the space's own actions");
        // A space that is gone falls back to the current one's line.
        assert_eq!(status(99), [SIGNED_IN]);
    }

    /// The first space has no Move Left and cannot be deleted; the last has no Move Right; one
    /// space alone has neither move.
    #[test]
    fn the_ends_have_no_move_past_them_and_the_first_space_cannot_be_deleted() {
        let st = state(3, 1, &[]);
        let first = labels(&rows(&st, sid(1)));
        assert!(!first.contains(&"Move Left".to_owned()));
        assert!(first.contains(&"Move Right".to_owned()));
        assert!(
            !first.iter().any(|l| l.starts_with("Delete \u{201c}")),
            "{first:?}"
        );
        let last = labels(&rows(&st, sid(3)));
        assert!(last.contains(&"Move Left".to_owned()));
        assert!(!last.contains(&"Move Right".to_owned()));
        assert!(last.iter().any(|l| l.starts_with("Delete \u{201c}")));
        let alone = state(1, 1, &[]);
        let one = labels(&rows(&alone, sid(1)));
        assert!(!one.contains(&"Move Left".to_owned()));
        assert!(!one.contains(&"Move Right".to_owned()));
    }

    #[test]
    fn the_profile_section_lists_profiles_only_with_two_or_more_and_never_deletes_personal() {
        let st = state(1, 1, &[("personal", "Personal")]);
        let l = labels(&rows(&st, sid(1)));
        let at = l.iter().position(|l| l == "Profile").unwrap();
        assert_eq!(
            &l[at..],
            ["Profile", "New Profile\u{2026}", "Rename Profile\u{2026}"]
        );
        // Two profiles, Personal current: both are listed, Personal checked, still no delete.
        let two = state(1, 1, &[("personal", "Personal"), ("p2", "Work")]);
        let rows_two = rows(&two, sid(1));
        let l = labels(&rows_two);
        let at = l.iter().position(|l| l == "Profile").unwrap();
        assert_eq!(
            &l[at..],
            [
                "Profile",
                "Personal",
                "Work",
                "New Profile\u{2026}",
                "Rename Profile\u{2026}"
            ]
        );
        assert!(rows_two[at + 1].checked && !rows_two[at + 2].checked);
        assert_eq!(
            rows_two[at + 2].action,
            Some(Action::SwitchProfile(ProfileId::parse("p2").unwrap()))
        );
        // Work current: it is checked and can be renamed and deleted.
        let mut on_work = two.clone();
        on_work.profiles = Profiles::from_parts(
            on_work.profiles.list().to_vec(),
            ProfileId::parse("p2").unwrap(),
        );
        let rows_work = rows(&on_work, sid(1));
        let l = labels(&rows_work);
        assert!(l.contains(&"Delete Profile\u{2026}".to_owned()), "{l:?}");
        let at = l.iter().position(|l| l == "Profile").unwrap();
        assert!(!rows_work[at + 1].checked && rows_work[at + 2].checked);
        assert_eq!(
            rows_work
                .iter()
                .find(|r| r.label == "Delete Profile\u{2026}")
                .and_then(|r| r.action.clone()),
            Some(Action::Open(Card::DeleteProfile(
                ProfileId::parse("p2").unwrap()
            )))
        );
    }

    /// P5's caps: at 32 spaces there is no "New Space…" row and a line says why; at 16 profiles the
    /// same for "New Profile…". One short of either, the row is there and no line.
    #[test]
    fn at_the_caps_the_entry_is_hidden_and_a_line_says_why() {
        let full = state(32, 1, &[]);
        let rows_full = rows(&full, sid(1));
        let l = labels(&rows_full);
        assert!(!l.contains(&"New Space\u{2026}".to_owned()), "{l:?}");
        let line = rows_full
            .iter()
            .find(|r| r.label == "You have 32 spaces.")
            .unwrap();
        assert_eq!(line.kind, RowKind::Status);
        assert!(!line.selectable() && line.pinned);
        // Rename and the rest are still there.
        assert!(l.contains(&"Icon\u{2026}".to_owned()));
        let room = state(31, 1, &[]);
        let l = labels(&rows(&room, sid(1)));
        assert!(l.contains(&"New Space\u{2026}".to_owned()));
        assert!(!l.contains(&"You have 32 spaces.".to_owned()));

        let profiles: Vec<(String, String)> = (1..=16)
            .map(|n| {
                (
                    if n == 1 {
                        "personal".to_owned()
                    } else {
                        format!("p{n}")
                    },
                    format!("Profile {n}"),
                )
            })
            .collect();
        let pairs: Vec<(&str, &str)> = profiles
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let many = state(1, 1, &pairs);
        let rows_many = rows(&many, sid(1));
        let l = labels(&rows_many);
        assert!(!l.contains(&"New Profile\u{2026}".to_owned()), "{l:?}");
        assert!(l.contains(&"You have 16 profiles.".to_owned()));
        assert!(l.contains(&"Rename Profile\u{2026}".to_owned()));
        let fifteen = state(1, 1, &pairs[..15]);
        let l = labels(&rows(&fifteen, sid(1)));
        assert!(l.contains(&"New Profile\u{2026}".to_owned()));
        assert!(!l.contains(&"You have 16 profiles.".to_owned()));
    }

    /// The spaces scroll, and everything under them is pinned in one run at the end; with 32 spaces
    /// in a window that holds the actions they stay in reach, and in the smallest window the whole
    /// menu scrolls as one list.
    #[test]
    fn the_actions_are_pinned_under_the_list_and_give_way_in_a_small_window() {
        let st = state(32, 5, &[]);
        let rows = rows(&st, st.spaces.current());
        let first_pinned = rows.iter().position(|r| r.pinned).unwrap();
        assert_eq!(first_pinned, 32, "the 32 spaces scroll");
        assert!(rows[..first_pinned].iter().all(|r| !r.pinned));
        assert!(
            rows[first_pinned..].iter().all(|r| r.pinned),
            "pinned rows are the last ones, in one run"
        );
        // A tall window pins the actions and the list scrolls in what is left.
        let tall = max_height(1000., 42.);
        assert!(pinning(&rows, tall));
        assert_eq!(fit(&rows, tall).scrolling_rows, 32);
        assert_eq!(scroll_index(&rows, 34, tall), None);
        // The smallest window cannot hold them: the whole menu scrolls and every row has a place.
        let small = max_height(360., 42.);
        assert!(!pinning(&rows, small));
        assert_eq!(fit(&rows, small).scrolling_rows, rows.len());
        assert_eq!(
            scroll_index(&rows, rows.len() - 1, small),
            Some(rows.len() - 1)
        );
    }

    #[test]
    fn the_chips_profile_menu_is_the_profile_menu_with_the_same_picks() {
        let st = state(1, 1, &[("personal", "Personal"), ("p2", "Work")]);
        let rows = profile_rows(&st);
        assert_eq!(
            labels(&rows),
            [
                "Personal",
                "Work",
                "-",
                "New Profile\u{2026}",
                "Rename Profile\u{2026}"
            ]
        );
        assert!(rows[0].checked);
        assert_eq!(
            rows[1].action,
            Some(Action::SwitchProfile(ProfileId::parse("p2").unwrap()))
        );
    }

    /// P6 review L4: the chip's profile menu says why "New Profile…" is not there at 16 profiles, with
    /// the same dim line as the chevron's menu (one sentence, one place), and offers it at 15.
    #[test]
    fn the_chips_profile_menu_says_why_new_profile_is_missing_at_the_cap() {
        let profiles: Vec<(String, String)> = (1..=16)
            .map(|n| {
                (
                    if n == 1 {
                        "personal".to_owned()
                    } else {
                        format!("p{n}")
                    },
                    format!("Profile {n}"),
                )
            })
            .collect();
        let pairs: Vec<(&str, &str)> = profiles
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let full = profile_rows(&state(1, 1, &pairs));
        let l = labels(&full);
        assert!(!l.contains(&"New Profile\u{2026}".to_owned()), "{l:?}");
        let line = full
            .iter()
            .find(|r| r.label == "You have 16 profiles.")
            .expect("the chip's menu says why");
        assert_eq!(line.kind, RowKind::Status);
        assert!(!line.selectable() && line.pinned);
        // The chevron's menu has the very same line.
        let chevron = rows(&state(1, 1, &pairs), sid(1));
        assert!(
            chevron
                .iter()
                .any(|r| r.label == line.label && r.kind == line.kind)
        );
        // One short of the cap: the entry, no line.
        let room = profile_rows(&state(1, 1, &pairs[..15]));
        let l = labels(&room);
        assert!(l.contains(&"New Profile\u{2026}".to_owned()));
        assert!(!l.contains(&"You have 16 profiles.".to_owned()));
    }

    /// Every command a row runs is registered on the window's surface and its params pass the
    /// command's own check, with the ids and params the contract names. (The colour is not set from
    /// the menu: the Colour card runs `space.setAccent` itself.)
    #[test]
    fn every_command_a_row_runs_is_registered_and_its_params_pass_its_schema() {
        let registry = emblem_engine::Registry::build(emblem_engine::cmds::all()).unwrap();
        let st = state(4, 2, &[("personal", "Personal"), ("p2", "Work")]);
        let mut picks: Vec<Action> = Vec::new();
        for about in [sid(1), sid(2), sid(4)] {
            picks.extend(rows(&st, about).into_iter().filter_map(|r| r.action));
        }
        picks.extend(profile_rows(&st).into_iter().filter_map(|r| r.action));
        let mut ids = std::collections::BTreeSet::new();
        for pick in &picks {
            let Some(command) = pick.command() else {
                continue;
            };
            ids.insert(command.id);
            let Some(spec) = registry.get(command.id) else {
                panic!("{command:?} is not registered");
            };
            assert!(
                spec.surfaces().contains(emblem_engine::Surface::Ui),
                "{} is not on the window's surface",
                command.id
            );
            assert!(
                spec.check_params(&command.params).is_ok(),
                "{} {}: {:?}",
                command.id,
                command.params,
                spec.check_params(&command.params)
            );
        }
        assert_eq!(
            ids.into_iter().collect::<Vec<_>>(),
            ["profile.switch", "space.enter", "space.move"]
        );
        // The ones that only open a card run nothing.
        assert_eq!(Action::Open(Card::NewSpace).command(), None);
        assert_eq!(Action::Open(Card::SpaceColour(sid(1))).command(), None);
    }

    /// A row for a space or a profile that has gone since the menu opened runs nothing.
    #[test]
    fn a_row_is_current_only_while_what_it_names_is_there() {
        let st = state(3, 1, &[("personal", "Personal"), ("p2", "Work")]);
        let enter = Action::Enter(sid(3));
        assert!(action_is_current(&enter, &st));
        assert!(action_is_current(
            &Action::Open(Card::SpaceColour(sid(2))),
            &st
        ));
        let smaller = state(2, 1, &[("personal", "Personal")]);
        assert!(!action_is_current(&enter, &smaller));
        assert!(!action_is_current(
            &Action::Open(Card::SpaceColour(sid(3))),
            &smaller
        ));
        assert!(!action_is_current(
            &Action::SwitchProfile(ProfileId::parse("p2").unwrap()),
            &smaller
        ));
        assert!(!action_is_current(
            &Action::Open(Card::DeleteSpace(sid(3))),
            &smaller
        ));
    }

    /// The destructive entries open cards (a question that defaults to Cancel), never run: no row
    /// of the menu deletes anything by itself.
    #[test]
    fn no_row_deletes_by_itself() {
        let st = state(3, 2, &[("personal", "Personal"), ("p2", "Work")]);
        let mut on_work = st.clone();
        on_work.profiles = Profiles::from_parts(
            on_work.profiles.list().to_vec(),
            ProfileId::parse("p2").unwrap(),
        );
        for state in [&st, &on_work] {
            for about in [sid(1), sid(2), sid(3)] {
                for row in rows(state, about) {
                    if row.label.starts_with("Delete") {
                        let Some(Action::Open(card)) = row.action else {
                            panic!("{} does not open a card", row.label);
                        };
                        assert!(card.destructive(), "{}", row.label);
                        assert_eq!(
                            crate::ui::space_forms::default_button(&card),
                            crate::ui::space_forms::Button::Cancel
                        );
                    }
                }
            }
        }
    }
}
