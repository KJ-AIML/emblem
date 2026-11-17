//! Profiles: separate sign-ins, history and bookmarks (P5).
//!
//! A profile is a name and an id (`ProfileId`); its data is its own redb file and its own WebKit
//! data store. The list of profiles and which one is current live in the world's file. `Profiles`
//! is built only by `Profiles::default` and `Profiles::from_parts`, which repair what a file got
//! wrong, so Personal is always there, first, and the current profile is always one of the list.

use emblem_primitives::ProfileId;
use serde::{Deserialize, Serialize};

use crate::spaces::{HOME_NAME, repair_name};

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
        Profiles {
            list: kept,
            current,
        }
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
