//! `World`: which profile a run uses (R9, a test run never touches a real profile).

/// The longest world name, in characters.
const MAX_NAME_LEN: usize = 32;

/// The real profile, or a named test world with a profile folder of its own.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum World {
    /// The person's own profile, in the folder `Emblem`.
    Real,
    /// A test world (`--world NAME`), in the folder `Emblem (NAME)`. Build it with
    /// `World::parse`, which checks the name.
    Named(String),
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
        Ok(World::Named(s.to_owned()))
    }

    /// The profile folder: `Emblem` for the real world, `Emblem (<name>)` for a named one.
    pub fn folder_name(&self) -> String {
        match self {
            World::Real => "Emblem".to_owned(),
            World::Named(name) => format!("Emblem ({name})"),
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

    #[test]
    fn world_folder_names() {
        assert_eq!(World::Real.folder_name(), "Emblem");
        assert_eq!(World::Named("t1".into()).folder_name(), "Emblem (t1)");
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
        assert_eq!(World::parse("t1"), Ok(World::Named("t1".into())));
        assert_eq!(World::parse("dev"), Ok(World::Named("dev".into())));
        assert_eq!(World::parse("a-b-0"), Ok(World::Named("a-b-0".into())));
        assert!(World::parse(&"a".repeat(32)).is_ok());
        assert!(World::parse("a").is_ok());
    }

    #[test]
    fn only_named_worlds_are_test_worlds() {
        assert!(!World::Real.is_test());
        assert!(World::parse("t1").unwrap().is_test());
    }
}
