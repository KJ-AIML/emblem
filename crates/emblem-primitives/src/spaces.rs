//! `SpaceId`, `ProfileId` and `StoreKey`: which space, which profile and which WebKit data store
//! a tab belongs to (P5, spaces and profiles).
//!
//! A space is one named set of tabs inside a profile; a profile is one folder of data (its own
//! redb file) and one WebKit data store. `SpaceId` is a number the person's profile file keeps
//! (so it is stable across runs and is not made by `IdGen`); `ProfileId` is a checked word that
//! can be a folder name; `StoreKey` names a WebKit data store from the two.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The longest profile id, in characters.
const MAX_PROFILE_ID_LEN: usize = 32;

/// One space of a profile: a named set of tabs. The number is kept in the profile's file and
/// shown to nobody; it is never 0 and never changes while the space exists. Not made by `IdGen`:
/// `SpaceId::next_after` makes the next one from the ids a profile has.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct SpaceId(u64);

impl SpaceId {
    /// The first space of every profile: its home, which cannot be deleted.
    pub const FIRST: SpaceId = SpaceId(1);

    /// The id with this number, as a stored file or a script gave it.
    pub const fn from_raw(n: u64) -> SpaceId {
        SpaceId(n)
    }

    /// The number.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// An id for a new space: one above the highest of `existing`, so the id of a deleted space
    /// is not given again while a later one lives. Never 0 and never `FIRST` (the home space is
    /// there from the start, whatever `existing` says). At `u64::MAX` it stays there instead of
    /// wrapping to 0 (2^64 spaces cannot be made in practice; `Spaces::from_parts` mends a repeat).
    pub fn next_after(existing: impl IntoIterator<Item = SpaceId>) -> SpaceId {
        let top = existing
            .into_iter()
            .map(SpaceId::get)
            .fold(SpaceId::FIRST.get(), u64::max);
        SpaceId(top.saturating_add(1))
    }
}

impl fmt::Display for SpaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// One profile: a word of 1 to 32 characters of `a-z`, `0-9` and `-` (`personal`, then `p2`,
/// `p3`, ...). The only way to get one is `ProfileId::parse` (or `personal`, `next_after`, and
/// deserializing, which parses): the text is safe to be a folder name, and a bad one never gets in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProfileId(String);

/// Why a string is not a profile id.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileIdError {
    #[error("a profile id must have at least 1 character")]
    Empty,
    /// The number is the length of the text, in characters.
    #[error("a profile id must have at most 32 characters, this one has {0}")]
    TooLong(usize),
    #[error("a profile id may only use a-z, 0-9 and `-`, not {0:?}")]
    BadChar(char),
}

impl ProfileId {
    /// The profile that always exists: the person's own, in the world's own file.
    pub fn personal() -> ProfileId {
        ProfileId("personal".to_owned())
    }

    /// Is this the profile that always exists?
    pub fn is_personal(&self) -> bool {
        self.0 == "personal"
    }

    /// `s` as a profile id: 1 to 32 characters, each one of `a-z`, `0-9` or `-`.
    pub fn parse(s: &str) -> Result<ProfileId, ProfileIdError> {
        if s.is_empty() {
            return Err(ProfileIdError::Empty);
        }
        let len = s.chars().count();
        if len > MAX_PROFILE_ID_LEN {
            return Err(ProfileIdError::TooLong(len));
        }
        if let Some(c) = s
            .chars()
            .find(|c| !matches!(c, 'a'..='z' | '0'..='9' | '-'))
        {
            return Err(ProfileIdError::BadChar(c));
        }
        Ok(ProfileId(s.to_owned()))
    }

    /// The text, as `parse` checked it.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// An id for a new profile: `p<n>`, with `n` one above the highest number among the `p<n>`
    /// ids of `existing`, and at least 2 (`p2` after only `personal`; `p1` is never made). Ids
    /// that are not `p` and a number are ignored. A deleted profile's id is not given again while a
    /// higher one lives. At the largest number it makes the id it was given (2^64 profiles cannot
    /// be made in practice).
    pub fn next_after<'a>(existing: impl IntoIterator<Item = &'a ProfileId>) -> ProfileId {
        let top = existing
            .into_iter()
            .filter_map(|id| id.0.strip_prefix('p'))
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .filter_map(|digits| digits.parse::<u64>().ok())
            .fold(1_u64, u64::max);
        ProfileId(format!("p{}", top.saturating_add(1)))
    }
}

impl fmt::Display for ProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for ProfileId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ProfileId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        ProfileId::parse(&text).map_err(D::Error::custom)
    }
}

impl JsonSchema for ProfileId {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("ProfileId")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^[a-z0-9-]{1,32}$",
            "description": "A profile: 1 to 32 characters of a-z, 0-9 and `-` (`personal`, `p2`, ...).",
        })
    }
}

/// Which WebKit data store a view uses: the cookies, sign-ins and site data it sees. The web
/// engine keeps one store per key and never two for the same key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StoreKey {
    /// Today's store: the default one in the real world, the world's own in a test world. It is
    /// the Personal profile's spaces that share their sign-ins.
    World,
    /// The shared sign-ins of the spaces of another profile.
    Profile(ProfileId),
    /// One space that is signed out of everything (its own store).
    Space(ProfileId, SpaceId),
}

impl StoreKey {
    /// The text the WebKit data store's identifier is made from: `world`, `profile:p2` or
    /// `space:p2:3`. Equal keys give equal text and different keys different text.
    pub fn text(&self) -> String {
        match self {
            StoreKey::World => "world".to_owned(),
            StoreKey::Profile(profile) => format!("profile:{profile}"),
            StoreKey::Space(profile, space) => format!("space:{profile}:{space}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid(s: &str) -> ProfileId {
        ProfileId::parse(s).unwrap()
    }

    #[test]
    fn a_profile_id_is_a_checked_name() {
        for good in ["personal", "p2", "a-b", "0", "-", &"a".repeat(32)] {
            assert_eq!(ProfileId::parse(good).unwrap().as_str(), good);
        }
        assert_eq!(ProfileId::parse(""), Err(ProfileIdError::Empty));
        assert_eq!(
            ProfileId::parse(&"a".repeat(33)),
            Err(ProfileIdError::TooLong(33))
        );
        assert_eq!(ProfileId::parse("Upper"), Err(ProfileIdError::BadChar('U')));
        assert_eq!(ProfileId::parse("a b"), Err(ProfileIdError::BadChar(' ')));
        assert_eq!(ProfileId::parse("a/b"), Err(ProfileIdError::BadChar('/')));
        assert_eq!(ProfileId::parse(".."), Err(ProfileIdError::BadChar('.')));
        assert_eq!(
            ProfileId::parse("caf\u{e9}"),
            Err(ProfileIdError::BadChar('\u{e9}'))
        );
        // The length counts characters, so 33 two-byte characters are 33, not 66.
        assert_eq!(
            ProfileId::parse(&"\u{e9}".repeat(33)),
            Err(ProfileIdError::TooLong(33))
        );
    }

    #[test]
    fn personal_is_the_one_personal_profile() {
        assert_eq!(ProfileId::personal().as_str(), "personal");
        assert!(ProfileId::personal().is_personal());
        assert!(pid("personal").is_personal());
        assert!(!pid("p2").is_personal());
        assert_eq!(ProfileId::personal().to_string(), "personal");
    }

    #[test]
    fn a_profile_id_is_a_plain_string_in_serde_and_is_checked_coming_back() {
        let id = pid("p2");
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"p2\"");
        assert_eq!(serde_json::from_str::<ProfileId>(&json).unwrap(), id);
        for bad in ["\"\"", "\"Up\"", "\"a/b\"", "\"..\"", "7", "null"] {
            assert!(serde_json::from_str::<ProfileId>(bad).is_err(), "{bad}");
        }
        let long = format!("\"{}\"", "a".repeat(33));
        assert!(serde_json::from_str::<ProfileId>(&long).is_err());
        let schema = schemars::schema_for!(ProfileId);
        assert_eq!(schema.get("type").and_then(|t| t.as_str()), Some("string"));
    }

    #[test]
    fn the_next_profile_id_follows_the_highest_p_number() {
        let personal = ProfileId::personal();
        assert_eq!(ProfileId::next_after([&personal]).as_str(), "p2");
        assert_eq!(ProfileId::next_after([]).as_str(), "p2");
        let (p2, p5) = (pid("p2"), pid("p5"));
        assert_eq!(ProfileId::next_after([&personal, &p2]).as_str(), "p3");
        // The highest number counts, not how many there are: a gap is not filled.
        assert_eq!(ProfileId::next_after([&personal, &p5, &p2]).as_str(), "p6");
        // Ids that are not `p<number>` do not count.
        let (odd, big) = (pid("p-x"), pid("p99"));
        assert_eq!(ProfileId::next_after([&personal, &odd]).as_str(), "p2");
        assert_eq!(ProfileId::next_after([&personal, &big]).as_str(), "p100");
        // `p0` and `p1` give `p2`: never `p1`, which would look like the first profile.
        let (p0, p1) = (pid("p0"), pid("p1"));
        assert_eq!(ProfileId::next_after([&p0]).as_str(), "p2");
        assert_eq!(ProfileId::next_after([&p1]).as_str(), "p2");
        // The longest number there is still makes a valid id.
        let max = pid(&format!("p{}", u64::MAX - 1));
        assert!(ProfileId::parse(ProfileId::next_after([&max]).as_str()).is_ok());
    }

    #[test]
    fn the_first_space_is_one_and_ids_are_bare_numbers() {
        assert_eq!(SpaceId::FIRST.get(), 1);
        assert_eq!(SpaceId::from_raw(7).get(), 7);
        assert_eq!(SpaceId::from_raw(7).to_string(), "7");
        assert!(SpaceId::from_raw(2) > SpaceId::FIRST);
        let json = serde_json::to_string(&SpaceId::from_raw(7)).unwrap();
        assert_eq!(json, "7");
        assert_eq!(
            serde_json::from_str::<SpaceId>("7").unwrap(),
            SpaceId::from_raw(7)
        );
        let schema = schemars::schema_for!(SpaceId);
        assert_eq!(schema.get("type").and_then(|t| t.as_str()), Some("integer"));
    }

    #[test]
    fn the_next_space_id_is_above_the_highest_and_never_0_or_the_first() {
        let id = SpaceId::from_raw;
        assert_eq!(SpaceId::next_after([SpaceId::FIRST]), id(2));
        assert_eq!(SpaceId::next_after([id(1), id(2), id(3)]), id(4));
        // The highest counts, not how many there are: a deleted id is not reused.
        assert_eq!(SpaceId::next_after([id(1), id(9), id(4)]), id(10));
        // Nothing at all, or only 0: still not 0 and not the first space's id.
        assert_eq!(SpaceId::next_after([]), id(2));
        assert_eq!(SpaceId::next_after([id(0)]), id(2));
        // It stops at the top instead of wrapping to 0.
        assert_eq!(SpaceId::next_after([id(u64::MAX)]), id(u64::MAX));
        assert_ne!(SpaceId::next_after([id(u64::MAX)]).get(), 0);
    }

    #[test]
    fn a_store_key_has_the_text_the_data_store_is_named_from() {
        assert_eq!(StoreKey::World.text(), "world");
        assert_eq!(StoreKey::Profile(pid("p2")).text(), "profile:p2");
        assert_eq!(
            StoreKey::Space(pid("p2"), SpaceId::from_raw(3)).text(),
            "space:p2:3"
        );
        assert_eq!(
            StoreKey::Space(ProfileId::personal(), SpaceId::FIRST).text(),
            "space:personal:1"
        );
        // Equal keys are one key, so one store: a set of them has one member.
        let keys: std::collections::HashSet<StoreKey> = [
            StoreKey::World,
            StoreKey::World,
            StoreKey::Profile(pid("p2")),
            StoreKey::Profile(pid("p2")),
        ]
        .into_iter()
        .collect();
        assert_eq!(keys.len(), 2);
    }
}
