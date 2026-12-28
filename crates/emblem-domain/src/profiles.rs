//! Profiles: separate sign-ins, history and bookmarks (P5).
//!
//! A profile is a name and an id (`ProfileId`); its data is its own redb file and its own WebKit
//! data store. The list of profiles and which one is current live in the world's file. `Profiles`
//! is built only by `Profiles::default` and `Profiles::from_parts`, which repair what a file got
//! wrong, so Personal is always there, first, and the current profile is always one of the list.

use std::collections::BTreeMap;

use emblem_primitives::{DownloadId, ProfileId, SpaceId};
use serde::{Deserialize, Serialize};

use crate::bookmarks::BookmarkTree;
use crate::curtain::Curtain;
use crate::downloads::DownloadEntry;
use crate::downloads::Downloads;
use crate::history::History;
use crate::icons::{IconKey, IconRecency, Png};
use crate::spaces::{HOME_NAME, SPACE_ICONS, Space, Spaces, repair_name};
use crate::state::BrowserState;
use crate::vault::VaultState;
use crate::zoom::Zoom;

/// One profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: ProfileId,
    /// What the person called it: `spaces::clean_name` holds for it.
    pub name: String,
}

/// The person's profiles and which one is current.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profiles {
    /// Never empty: Personal is first. No id twice.
    list: Vec<Profile>,
    /// The id of a profile in `list`.
    current: ProfileId,
    /// The number of the next profile made (`p<next>`): above every `p<n>` in `list` and above the
    /// numbers of the profiles that were deleted (the stored mark), at least 2. Only grows.
    next: u64,
}

/// The number `n` of a profile id `p<n>`, when it is one.
fn p_number(id: &ProfileId) -> Option<u64> {
    let digits = id.as_str().strip_prefix('p')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()
}

/// The number the next profile gets when only `list` is known: one above the highest `p<n>`, at
/// least 2 (`p1` is never made).
fn next_after_list(list: &[Profile]) -> u64 {
    list.iter()
        .filter_map(|p| p_number(&p.id))
        .fold(1_u64, u64::max)
        .saturating_add(1)
}

/// The profile that always exists.
fn personal() -> Profile {
    Profile {
        id: ProfileId::personal(),
        name: HOME_NAME.to_owned(),
    }
}

impl Default for Profiles {
    /// Personal alone, and current.
    fn default() -> Profiles {
        Profiles {
            list: vec![personal()],
            current: ProfileId::personal(),
            next: 2,
        }
    }
}

impl Profiles {
    /// The profiles of `list`, the current one `current`, as a stored file may have left them.
    /// What is wrong is mended, nothing is refused:
    ///
    /// - a profile whose id an earlier one has is dropped;
    /// - a name is repaired (`spaces::repair_name`: control characters dropped, trimmed, cut to 40
    ///   characters; "Personal" for Personal and the id for another when nothing is left);
    /// - Personal is first: moved there when it is later in the list, added when there is none;
    /// - a `current` that is in no profile becomes Personal.
    ///
    /// Apart from Personal, the order is the order given.
    pub fn from_parts(list: Vec<Profile>, current: ProfileId) -> Profiles {
        let mut kept: Vec<Profile> = Vec::with_capacity(list.len() + 1);
        for mut profile in list {
            if kept.iter().any(|p| p.id == profile.id) {
                continue;
            }
            let fallback = if profile.id.is_personal() {
                HOME_NAME.to_owned()
            } else {
                profile.id.as_str().to_owned()
            };
            profile.name = repair_name(&profile.name, &fallback);
            kept.push(profile);
        }
        match kept.iter().position(|p| p.id.is_personal()) {
            Some(0) => {}
            Some(at) => {
                let me = kept.remove(at);
                kept.insert(0, me);
            }
            None => kept.insert(0, personal()),
        }
        let current = if kept.iter().any(|p| p.id == current) {
            current
        } else {
            ProfileId::personal()
        };
        let next = next_after_list(&kept);
        Profiles {
            list: kept,
            current,
            next,
        }
    }

    /// `self` with the high-water mark of profile numbers raised to at least `next` (never lowered):
    /// what a stored registry's `next` is put back with, so a deleted profile's id is not made again.
    /// A mark below what the list needs changes nothing.
    pub fn with_next(mut self, next: u64) -> Profiles {
        self.next = self.next.max(next);
        self
    }

    /// The number of the next profile (`p<n>`): the mark the registry is stored with.
    pub fn next_number(&self) -> u64 {
        self.next
    }

    /// The id the next profile gets, `p<next_number>`: above every profile this registry has ever
    /// had, so a deleted profile's folder and WebKit store (named after its id) are never given to a
    /// new one while a late erase or an old cookie could still reach them. Only grows.
    pub fn next_profile_id(&self) -> ProfileId {
        ProfileId::parse(&format!("p{}", self.next))
            .unwrap_or_else(|_| ProfileId::next_after(self.list.iter().map(|p| &p.id)))
    }

    /// The profiles, Personal first, then in the order they were made or put.
    pub fn list(&self) -> &[Profile] {
        &self.list
    }

    /// The id of the current profile.
    pub fn current(&self) -> &ProfileId {
        &self.current
    }

    /// The current profile.
    pub fn current_profile(&self) -> &Profile {
        // `list` is never empty and holds `current` (what `from_parts` makes sure of).
        self.get(&self.current).unwrap_or(&self.list[0])
    }

    /// The profile with this id.
    pub fn get(&self, id: &ProfileId) -> Option<&Profile> {
        self.list.iter().find(|p| p.id == *id)
    }

    /// Is there more than one profile? (With one, the sidebar shows no profile badge.)
    pub fn several(&self) -> bool {
        self.list.len() > 1
    }

    /// `ProfileAdded`: `profile` goes to the end of the list. An id that is there already (Personal
    /// included) changes nothing, so a replayed event cannot make two of one. The name is repaired
    /// as `from_parts` repairs one. It does not become current.
    pub(crate) fn add(&mut self, mut profile: Profile) {
        if self.get(&profile.id).is_some() {
            return;
        }
        profile.name = repair_name(&profile.name, profile.id.as_str());
        if let Some(n) = p_number(&profile.id) {
            self.next = self.next.max(n.saturating_add(1));
        }
        self.list.push(profile);
    }

    /// `ProfileRenamed`: the profile `id` is called `name` (repaired as `from_parts` repairs one:
    /// nothing left of it keeps the old name). One that is not there changes nothing.
    pub(crate) fn rename(&mut self, id: &ProfileId, name: &str) {
        if let Some(profile) = self.list.iter_mut().find(|p| p.id == *id) {
            profile.name = repair_name(name, &profile.name);
        }
    }

    /// `ProfileRemoved`: `id` leaves the list. Personal never does, and one that is not there
    /// changes nothing. When it was the current profile, Personal is.
    pub(crate) fn remove(&mut self, id: &ProfileId) {
        if id.is_personal() {
            return;
        }
        self.list.retain(|p| p.id != *id);
        if self.current == *id {
            self.current = ProfileId::personal();
        }
    }

    /// `ProfileSwitched`: `id` is the current profile, when it is one of the list.
    pub(crate) fn switch(&mut self, id: &ProfileId) {
        if self.get(id).is_some() {
            self.current = id.clone();
        }
    }
}

/// What a profile's own file holds, as the app read it (the store's loaders): everything of
/// `BrowserState` that belongs to one profile and not to the browser. `BrowserState::enter_profile`
/// puts it in a state. The tabs are not here: the session restore makes them, from the session the
/// same file holds.
#[derive(Debug, Clone)]
pub struct ProfileParts {
    pub spaces: Spaces,
    pub history: History,
    pub icons: BTreeMap<IconKey, Png>,
    /// The sites of `icons`, the least recently used first (the order the store ranked them in).
    pub icon_order: Vec<IconKey>,
    pub downloads: BTreeMap<DownloadId, DownloadEntry>,
    pub bookmarks: BookmarkTree,
    pub curtain: Curtain,
    /// The zoom of its sites (`Zoom::from_rows`: no tab in it).
    pub zoom: Zoom,
}

impl ProfileParts {
    /// The parts of a profile with nothing stored (a profile made a moment ago): its spaces are one
    /// home space named after the profile (`home_spaces`), and the rest is empty.
    pub fn empty(profile: &Profile) -> ProfileParts {
        ProfileParts {
            spaces: home_spaces(profile),
            history: History::default(),
            icons: BTreeMap::new(),
            icon_order: Vec::new(),
            downloads: BTreeMap::new(),
            bookmarks: BookmarkTree::new(),
            curtain: Curtain::default(),
            zoom: Zoom::default(),
        }
    }
}

/// The spaces a profile starts with when its file has none: one space, the first, named after the
/// profile (the person's own profile keeps "Personal"), with the house icon, sharing the profile's
/// sign-ins. Personal's is `Spaces::default()` exactly.
pub fn home_spaces(profile: &Profile) -> Spaces {
    if profile.id.is_personal() {
        return Spaces::default();
    }
    Spaces::from_parts(
        vec![Space {
            id: SpaceId::FIRST,
            name: profile.name.clone(),
            icon: SPACE_ICONS[0].to_owned(),
            shares_sign_ins: true,
            agent: false,
            accent: 0,
            new_tab: None,
        }],
        SpaceId::FIRST,
    )
}

impl BrowserState {
    /// The state of the browser after it has entered another profile (the app calls this when the
    /// person switches, with what it read from that profile's file): the browser's own fields stay
    /// as they were and everything that belonged to the profile you leave is dropped, so nothing of
    /// one profile can be seen from another.
    ///
    /// - **Kept:** the settings (global, the world's file), the id counters (a tab id is never
    ///   given twice in a run, so a late event of a view the old profile had destroyed names no tab
    ///   of this one), the pressure, the world and engine facts the app set at start (`world_is_test`,
    ///   `kill_for_test`, `sheets_missing`, `pip_missing`, `has_inspector`, `has_sign_in_forms`,
    ///   `reader_missing`, `content_rules_missing`, `can_clear_site_data`, `shield_test_extra`), the updater, the
    ///   sidebar fold, the count of failed loads, the profiles registry (with its current profile) and the world's vault (its
    ///   index, Never sites and last import; P4).
    /// - **Replaced by `parts`:** the spaces, the history, the icons and their order, the
    ///   downloads, the bookmarks, the Curtain's rules and the zoom of each site.
    /// - **Emptied:** the tabs and the parked strips (the session restore fills them), the other
    ///   windows (`Windows::emptied`: the one window stays where it is), what only
    ///   the tabs had (readers, picks, a private or bench tab's hidden rules, a tab's own zoom) and the
    ///   run's choices about sites (certificate bypasses, downloads allowed without a gesture).
    ///   `history_rev` and `bookmarks_rev` move on, so a view that shows them asks again.
    ///
    /// Every field of the state is named below with no `..`, so a field added to the state is a
    /// compile error here until someone decides which of these it is.
    pub fn enter_profile(self, parts: ProfileParts) -> BrowserState {
        let BrowserState {
            strip: _,
            spaces: _,
            profiles,
            parked: _,
            windows,
            settings,
            ids,
            pressure,
            history: _,
            cleared_at: _,
            history_rev,
            bookmarks: _,
            bookmarks_rev,
            world_is_test,
            kill_for_test,
            sheets_missing,
            pip_missing,
            has_inspector,
            has_sign_in_forms,
            reader_missing,
            content_rules_missing,
            can_clear_site_data,
            shield_test_extra,
            icons: _,
            icon_recency: _,
            icons_dropped: _,
            icons_cleared: _,
            icons_persisted: _,
            cert_bypass: _,
            downloads: _,
            downloads_dropped: _,
            download_allow: _,
            capture_allow: _,
            readers: _,
            curtain: _,
            curtain_tabs: _,
            picks: _,
            update,
            sidebar_folded,
            zoom: _,
            vault,
            load_failures,
        } = self;
        let ProfileParts {
            spaces,
            history,
            icons,
            icon_order,
            downloads,
            bookmarks,
            curtain,
            zoom,
        } = parts;
        BrowserState {
            spaces,
            profiles,
            windows: windows.emptied(),
            settings,
            ids,
            pressure,
            history,
            history_rev: history_rev.saturating_add(1),
            bookmarks,
            bookmarks_rev: bookmarks_rev.saturating_add(1),
            world_is_test,
            kill_for_test,
            sheets_missing,
            pip_missing,
            has_inspector,
            has_sign_in_forms,
            reader_missing,
            content_rules_missing,
            can_clear_site_data,
            shield_test_extra,
            // What the store gave back is on disk already.
            icons_persisted: icons.keys().cloned().collect(),
            icon_recency: IconRecency::seeded(&icon_order),
            icons,
            downloads: Downloads::restored(downloads),
            curtain,
            zoom,
            update,
            sidebar_folded,
            // The count of failed loads goes on, like the ids: a failure the window said before
            // the switch is never taken for one after it.
            load_failures,
            // One vault per world, shared by every profile (P4 decision 16): the index, the Never
            // sites and the last import stay; what belonged to a tab (the offer, the prompt, the
            // sign-ins in flight, a focused field) goes with the tabs.
            vault: VaultState {
                index: vault.index,
                never: vault.never,
                last_import: vault.last_import,
                ..VaultState::default()
            },
            ..BrowserState::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid(s: &str) -> ProfileId {
        ProfileId::parse(s).unwrap()
    }

    fn profile(id: &str, name: &str) -> Profile {
        Profile {
            id: pid(id),
            name: name.to_owned(),
        }
    }

    fn personal() -> Profile {
        profile("personal", "Personal")
    }

    fn ids(profiles: &Profiles) -> Vec<&str> {
        profiles.list().iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn the_default_is_the_personal_profile_alone() {
        let profiles = Profiles::default();
        assert_eq!(profiles.list(), [personal()]);
        assert_eq!(profiles.current(), &ProfileId::personal());
        assert_eq!(profiles.current_profile(), &personal());
        assert!(!profiles.several());
    }

    #[test]
    fn from_parts_keeps_what_is_right_as_it_is() {
        let list = vec![personal(), profile("p3", "Work"), profile("p2", "School")];
        let profiles = Profiles::from_parts(list.clone(), pid("p3"));
        assert_eq!(profiles.list(), list);
        assert_eq!(profiles.current(), &pid("p3"));
        assert_eq!(profiles.current_profile().name, "Work");
        assert!(profiles.several());
        assert_eq!(profiles.get(&pid("p2")).map(|p| &*p.name), Some("School"));
        assert_eq!(profiles.get(&pid("p9")), None);
        assert_eq!(profiles.get(&ProfileId::personal()), Some(&personal()));
    }

    #[test]
    fn from_parts_always_has_personal_and_puts_it_first() {
        // No list at all: Personal.
        assert_eq!(
            Profiles::from_parts(Vec::new(), pid("p2")),
            Profiles::default()
        );
        // A file that lost it: it comes back first, whatever the current one is.
        let profiles = Profiles::from_parts(vec![profile("p2", "Work")], pid("p2"));
        assert_eq!(ids(&profiles), ["personal", "p2"]);
        assert_eq!(profiles.current(), &pid("p2"));
        assert_eq!(profiles.list()[0], personal());
        // Personal listed later is moved to the front, with its name.
        let profiles = Profiles::from_parts(
            vec![profile("p2", "Work"), profile("personal", "Me")],
            ProfileId::personal(),
        );
        assert_eq!(ids(&profiles), ["personal", "p2"]);
        assert_eq!(profiles.list()[0].name, "Me");
    }

    #[test]
    fn from_parts_makes_the_current_profile_one_that_exists() {
        let profiles = Profiles::from_parts(vec![personal(), profile("p2", "W")], pid("p9"));
        assert_eq!(profiles.current(), &ProfileId::personal());
        assert_eq!(profiles.current_profile().id, ProfileId::personal());
    }

    #[test]
    fn from_parts_keeps_the_first_of_two_profiles_with_one_id() {
        let profiles = Profiles::from_parts(
            vec![
                personal(),
                profile("p2", "One"),
                profile("p2", "Two"),
                profile("personal", "Again"),
            ],
            ProfileId::personal(),
        );
        assert_eq!(ids(&profiles), ["personal", "p2"]);
        assert_eq!(profiles.list()[1].name, "One");
        assert_eq!(profiles.list()[0].name, "Personal");
    }

    #[test]
    fn from_parts_cleans_names() {
        let profiles = Profiles::from_parts(
            vec![
                profile("personal", "  Me \n"),
                profile("p2", "   "),
                profile("p3", &"x".repeat(60)),
                profile("p4", "Bad\u{7}name"),
            ],
            ProfileId::personal(),
        );
        let name = |i: usize| profiles.list()[i].name.clone();
        assert_eq!(name(0), "Me");
        // Nothing left of a name: the profile is called by its id.
        assert_eq!(name(1), "p2");
        assert_eq!(name(2), "x".repeat(40));
        assert_eq!(name(3), "Badname");
        let nameless = Profiles::from_parts(vec![profile("personal", "")], ProfileId::personal());
        assert_eq!(nameless.list()[0].name, "Personal");
    }

    #[test]
    fn the_next_profile_id_is_one_above_the_highest_ever_used_and_never_goes_back() {
        // From a list alone (a file written before the mark existed): `p<max + 1>`, at least p2.
        let mut profiles = Profiles::from_parts(
            vec![personal(), profile("p2", "A"), profile("p3", "B")],
            ProfileId::personal(),
        );
        assert_eq!(profiles.next_profile_id(), pid("p4"));
        assert_eq!(Profiles::default().next_profile_id(), pid("p2"));
        // Deleting the highest does not give its id back.
        profiles.remove(&pid("p3"));
        assert_eq!(ids(&profiles), ["personal", "p2"]);
        assert_eq!(profiles.next_profile_id(), pid("p4"));
        // Adding raises it, and deleting again does not lower it.
        profiles.add(profile("p4", "C"));
        profiles.remove(&pid("p4"));
        assert_eq!(profiles.next_profile_id(), pid("p5"));
        // An id that is not p and a number does not count.
        profiles.add(profile("work", "W"));
        assert_eq!(profiles.next_profile_id(), pid("p5"));
        // A profile added with a number far above the mark raises it.
        profiles.add(profile("p20", "Far"));
        assert_eq!(profiles.next_profile_id(), pid("p21"));
    }

    #[test]
    fn a_stored_mark_only_raises_the_next_profile_id() {
        let two = || Profiles::from_parts(vec![personal(), profile("p2", "A")], pid("p2"));
        assert_eq!(two().with_next(9).next_profile_id(), pid("p9"));
        assert_eq!(
            two().with_next(2).next_profile_id(),
            pid("p3"),
            "the list has p2"
        );
        assert_eq!(two().with_next(9).with_next(4).next_profile_id(), pid("p9"));
        assert_eq!(two().with_next(0).next_profile_id(), pid("p3"));
        let mut profiles = two().with_next(9);
        profiles.add(profile("p5", "E"));
        assert_eq!(profiles.next_profile_id(), pid("p9"));
        // The mark is the number of the next one, read back as written.
        assert_eq!(profiles.next_number(), 9);
    }

    // ---- the events (S3) --------------------------------------------------------------------

    fn state_with(profiles: &[(&str, &str)], current: &str) -> crate::BrowserState {
        let mut list = vec![personal()];
        list.extend(profiles.iter().map(|(id, name)| profile(id, name)));
        crate::BrowserState {
            profiles: Profiles::from_parts(list, pid(current)),
            ..crate::BrowserState::default()
        }
    }

    fn names(state: &crate::BrowserState) -> Vec<(String, String)> {
        state
            .profiles
            .list()
            .iter()
            .map(|p| (p.id.to_string(), p.name.clone()))
            .collect()
    }

    #[test]
    fn a_profile_added_goes_to_the_end_and_a_repeat_or_a_second_personal_changes_nothing() {
        let mut st = state_with(&[], "personal");
        st.apply(&crate::Event::ProfileAdded {
            profile: profile("p2", "Work"),
        });
        st.apply(&crate::Event::ProfileAdded {
            profile: profile("p3", "School"),
        });
        assert_eq!(ids(&st.profiles), ["personal", "p2", "p3"]);
        // Adding does not switch.
        assert_eq!(st.profiles.current(), &ProfileId::personal());
        // The same id twice, and a second Personal, are ignored (the first one stays).
        st.apply(&crate::Event::ProfileAdded {
            profile: profile("p2", "Other"),
        });
        st.apply(&crate::Event::ProfileAdded {
            profile: profile("personal", "Me"),
        });
        assert_eq!(
            names(&st),
            [
                ("personal".to_owned(), "Personal".to_owned()),
                ("p2".to_owned(), "Work".to_owned()),
                ("p3".to_owned(), "School".to_owned())
            ]
        );
    }

    #[test]
    fn a_profile_renamed_takes_the_new_name_and_one_that_is_not_there_changes_nothing() {
        let mut st = state_with(&[("p2", "Work")], "personal");
        st.apply(&crate::Event::ProfileRenamed {
            profile: pid("p2"),
            name: "  Office ".to_owned(),
        });
        assert_eq!(st.profiles.get(&pid("p2")).unwrap().name, "Office");
        // Personal can be renamed too (it is a name, not an id).
        st.apply(&crate::Event::ProfileRenamed {
            profile: ProfileId::personal(),
            name: "Me".to_owned(),
        });
        assert_eq!(st.profiles.list()[0].name, "Me");
        let before = names(&st);
        st.apply(&crate::Event::ProfileRenamed {
            profile: pid("p9"),
            name: "Nobody".to_owned(),
        });
        assert_eq!(names(&st), before);
    }

    #[test]
    fn a_profile_removed_leaves_the_list_and_personal_cannot_be_removed() {
        let mut st = state_with(&[("p2", "Work"), ("p3", "School")], "personal");
        st.apply(&crate::Event::ProfileRemoved { profile: pid("p2") });
        assert_eq!(ids(&st.profiles), ["personal", "p3"]);
        st.apply(&crate::Event::ProfileRemoved {
            profile: ProfileId::personal(),
        });
        assert_eq!(ids(&st.profiles), ["personal", "p3"]);
        // A profile that is not there: nothing.
        st.apply(&crate::Event::ProfileRemoved { profile: pid("p9") });
        assert_eq!(ids(&st.profiles), ["personal", "p3"]);
    }

    #[test]
    fn removing_the_current_profile_makes_personal_current() {
        let mut st = state_with(&[("p2", "Work"), ("p3", "School")], "p3");
        // Removing another one leaves the current one alone.
        st.apply(&crate::Event::ProfileRemoved { profile: pid("p2") });
        assert_eq!(st.profiles.current(), &pid("p3"));
        st.apply(&crate::Event::ProfileRemoved { profile: pid("p3") });
        assert_eq!(st.profiles.current(), &ProfileId::personal());
        assert_eq!(ids(&st.profiles), ["personal"]);
    }

    #[test]
    fn a_profile_switched_sets_the_current_one_only_if_it_exists() {
        let mut st = state_with(&[("p2", "Work")], "personal");
        st.apply(&crate::Event::ProfileSwitched { profile: pid("p2") });
        assert_eq!(st.profiles.current(), &pid("p2"));
        st.apply(&crate::Event::ProfileSwitched { profile: pid("p9") });
        assert_eq!(st.profiles.current(), &pid("p2"));
        st.apply(&crate::Event::ProfileSwitched {
            profile: ProfileId::personal(),
        });
        assert_eq!(st.profiles.current(), &ProfileId::personal());
    }

    #[test]
    fn the_events_of_a_new_profile_leave_the_tabs_and_the_history_alone() {
        use crate::{Event, Tab};
        use emblem_primitives::{Millis, SiteUrl, TabId};
        let mut st = state_with(&[], "personal");
        st.apply(&Event::TabOpened(Tab::new(TabId(1), Millis(0))));
        st.history
            .record(&SiteUrl::parse("https://a.test/").unwrap(), "A", Millis(5));
        let (tabs, history) = (st.strip.clone(), st.history.clone());
        st.apply(&Event::ProfileAdded {
            profile: profile("p2", "Work"),
        });
        st.apply(&Event::ProfileSwitched { profile: pid("p2") });
        assert_eq!(st.strip, tabs);
        assert_eq!(st.history, history);
    }

    // ---- entering a profile (S3) ------------------------------------------------------------

    fn parts_with_history(url: &str) -> ProfileParts {
        use emblem_primitives::{Millis, SiteUrl};
        let mut history = crate::History::default();
        history.record(&SiteUrl::parse(url).unwrap(), "Page", Millis(7));
        ProfileParts {
            history,
            ..ProfileParts::empty(&profile("p2", "Work"))
        }
    }

    #[test]
    fn a_profile_with_no_data_starts_with_one_home_space_named_after_it() {
        let parts = ProfileParts::empty(&profile("p2", "Work"));
        let spaces = &parts.spaces;
        assert_eq!(spaces.list().len(), 1);
        let home = spaces.current_space();
        assert_eq!(home.id, emblem_primitives::SpaceId::FIRST);
        assert_eq!(home.name, "Work");
        assert_eq!(home.icon, crate::spaces::SPACE_ICONS[0]);
        assert!(home.shares_sign_ins);
        // Personal's own is the plain default.
        assert_eq!(
            ProfileParts::empty(&personal()).spaces,
            crate::Spaces::default()
        );
    }

    #[test]
    fn entering_a_profile_swaps_what_is_the_profiles_and_keeps_what_is_the_browsers() {
        use crate::{Event, Tab};
        use emblem_primitives::{Millis, SiteUrl, TabId};
        let mut old = state_with(&[("p2", "Work")], "p2");
        old.settings.flags.spaces = true;
        old.world_is_test = true;
        old.sidebar_folded = true;
        old.kill_for_test = true;
        old.apply(&Event::TabOpened(Tab::new(TabId(1), Millis(0))));
        old.apply(&Event::TabOpened(Tab::new(TabId(2), Millis(0))));
        old.zoom.set_tab(TabId(1), 1100);
        old.zoom.set_site("old.test", 1100, Millis(1));
        old.history.record(
            &SiteUrl::parse("https://old.test/").unwrap(),
            "Old",
            Millis(1),
        );
        old.cert_bypass.insert((false, "old.test".to_owned()));
        old.download_allow.insert((false, "old.test".to_owned()));
        old.capture_allow
            .insert((crate::Device::Camera, "old.test".to_owned()));
        old.bookmarks
            .add(
                crate::BookmarkTree::BAR,
                "Old",
                &SiteUrl::parse("https://old.test/").unwrap(),
            )
            .unwrap();
        old.bookmarks_rev = 4;
        old.history_rev = 9;
        // Three ids were handed out; the fourth is the next one in the new profile too.
        for _ in 0..3 {
            old.ids.next_tab();
        }
        let next_tab = old.ids.clone().next_tab();
        assert_eq!(next_tab, TabId(4));

        let mut parts = parts_with_history("https://new.test/");
        parts.zoom.set_site("new.test", 1210, Millis(2));
        let new = old.enter_profile(parts);

        // The browser's own: settings, the world's flags, the registry (with the current profile),
        // the id counters (a tab id is never given twice, so a late event of a destroyed view
        // names no tab of the new profile).
        assert!(new.settings.flags.spaces);
        assert!(new.world_is_test && new.sidebar_folded && new.kill_for_test);
        assert_eq!(new.profiles.current(), &pid("p2"));
        assert_eq!(ids(&new.profiles), ["personal", "p2"]);
        assert_eq!(new.ids.clone().next_tab(), next_tab);
        // The profile's: no tab (the session restore makes them), its history, nothing carried.
        assert!(new.strip.tabs.is_empty() && new.strip.selected.is_none());
        assert!(new.parked.is_empty());
        assert!(
            new.history
                .entries
                .keys()
                .all(|k| k.contains("new.test") && !k.contains("old.test"))
                && new.history.entries.len() == 1
        );
        assert!(new.cert_bypass.is_empty() && new.download_allow.is_empty());
        assert!(
            new.capture_allow.is_empty(),
            "a private Allow stays with its profile"
        );
        // The zoom of its sites, and none of the old profile's sites or tabs.
        assert_eq!((new.zoom.site_count(), new.zoom.tab_count()), (1, 0));
        assert_eq!(new.zoom.of_site("new.test"), 1210);
        assert_eq!(new.bookmarks.len(), crate::BookmarkTree::new().len());
        // What a view of the history or the bookmarks asks "did it change" with has moved.
        assert_eq!(new.history_rev, 10);
        assert_eq!(new.bookmarks_rev, 5);
        // Its spaces are the ones it was given.
        assert_eq!(new.spaces.current_space().name, "Work");
    }

    #[test]
    fn a_profile_is_json_with_its_id_as_text() {
        let json = serde_json::to_string(&profile("p2", "Work")).unwrap();
        assert_eq!(json, r#"{"id":"p2","name":"Work"}"#);
        assert_eq!(
            serde_json::from_str::<Profile>(&json).unwrap(),
            profile("p2", "Work")
        );
        // An id that is no id is no profile.
        assert!(serde_json::from_str::<Profile>(r#"{"id":"../x","name":"W"}"#).is_err());
    }
}
