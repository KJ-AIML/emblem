//! `World`: which profile a run uses (R9, a test run never touches a real profile).

/// The longest world name, in characters.
const MAX_NAME_LEN: usize = 32;

/// The real profile, or a named test world with a profile folder of its own.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum World {
    /// The person's own profile, in the folder `Emblem`.
    Real,
    /// A test world (`--world NAME`), in the folder `Emblem (NAME)`. Build it with
    /// `World::parse`, which checks the name: a `WorldName` cannot be made any other way, so
    /// `folder_name` can only ever produce a safe folder.
    ///
    /// ```compile_fail,E0277
    /// use emblem_primitives::World;
    /// // A plain string is not a `WorldName`, so the check cannot be skipped.
    /// let _ = World::Named("../x".into());
    /// ```
    ///
    /// ```compile_fail,E0423
    /// use emblem_primitives::{World, WorldName};
    /// // The field is private, so a `WorldName` cannot be built outside this module either.
    /// let _ = World::Named(WorldName("../x".to_owned()));
    /// ```
    ///
    /// ```
    /// use emblem_primitives::World;
    /// assert_eq!(World::parse("t1").unwrap().folder_name(), "Emblem (t1)");
    /// ```
    Named(WorldName),
}

/// The name of a test world: 1 to 32 characters of `a-z`, `0-9` and `-`. The only way to get
/// one is `World::parse`.
// If `World` ever gains serde, `WorldName` needs a manual `Deserialize` that goes through `parse`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorldName(String);

impl WorldName {
    /// The name, as `parse` checked it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a string is not a world name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorldError {
    #[error("a world name must have at least 1 character")]
    Empty,
    /// The number is the length of the name, in characters.
    #[error("a world name must have at most 32 characters, this one has {0}")]
    TooLong(usize),
    #[error("a world name may only use a-z, 0-9 and `-`, not {0:?}")]
    BadChar(char),
}

impl World {
    /// A named world: 1 to 32 characters, each one of `a-z`, `0-9` or `-`. Such a name is safe
    /// to put in a folder name. Never returns `World::Real`.
    pub fn parse(s: &str) -> Result<World, WorldError> {
        if s.is_empty() {
            return Err(WorldError::Empty);
        }
        let len = s.chars().count();
        if len > MAX_NAME_LEN {
            return Err(WorldError::TooLong(len));
        }
        if let Some(c) = s
            .chars()
            .find(|c| !matches!(c, 'a'..='z' | '0'..='9' | '-'))
        {
            return Err(WorldError::BadChar(c));
        }
        Ok(World::Named(WorldName(s.to_owned())))
    }

    /// The profile folder: `Emblem` for the real world, `Emblem (<name>)` for a named one.
    pub fn folder_name(&self) -> String {
        match self {
            World::Real => "Emblem".to_owned(),
            World::Named(name) => format!("Emblem ({})", name.as_str()),
        }
    }

    /// True for every named world: those are the runs that must not touch the real profile.
    pub fn is_test(&self) -> bool {
        matches!(self, World::Named(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name inside a `Named` world; fails the test for `Real`.
    fn name_of(w: &World) -> &str {
        match w {
            World::Named(n) => n.as_str(),
            World::Real => "<real>",
        }
    }

    #[test]
    fn world_folder_names() {
        assert_eq!(World::Real.folder_name(), "Emblem");
        assert_eq!(World::parse("t1").unwrap().folder_name(), "Emblem (t1)");
    }

    #[test]
    fn world_rejects_bad_names() {
        assert_eq!(World::parse(""), Err(WorldError::Empty));
        assert_eq!(World::parse("Upper"), Err(WorldError::BadChar('U')));
        assert_eq!(World::parse("a b"), Err(WorldError::BadChar(' ')));
        assert_eq!(World::parse("x/y"), Err(WorldError::BadChar('/')));
        assert_eq!(World::parse(&"a".repeat(33)), Err(WorldError::TooLong(33)));
        // Non-ASCII lowercase letters are not [a-z].
        assert_eq!(
            World::parse("caf\u{e9}"),
            Err(WorldError::BadChar('\u{e9}'))
        );
        // `..` and path separators can never reach a folder name.
        assert!(World::parse("..").is_err());
        assert!(World::parse("a\\b").is_err());
    }

    #[test]
    fn world_accepts_good_names() {
        for good in ["t1", "dev", "a-b-0", "a", &"a".repeat(32)] {
            let w = World::parse(good).unwrap();
            assert_eq!(name_of(&w), good);
        }
    }

    #[test]
    fn world_name_is_what_parse_checked() {
        let World::Named(name) = World::parse("t1").unwrap() else {
            panic!("a named world was expected");
        };
        assert_eq!(name.as_str(), "t1");
        assert_eq!(World::parse("t1").unwrap(), World::parse("t1").unwrap());
        assert_ne!(World::parse("t1").unwrap(), World::parse("t2").unwrap());
        assert_ne!(World::parse("t1").unwrap(), World::Real);
    }

    #[test]
    fn only_named_worlds_are_test_worlds() {
        assert!(!World::Real.is_test());
        assert!(World::parse("t1").unwrap().is_test());
    }
}
