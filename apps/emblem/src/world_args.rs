//! The command line: `--world NAME` (R9).
//!
//! - `--world NAME` runs the test world `NAME` (`World::parse`: 1 to 32 of `a-z`, `0-9`, `-`),
//!   with a profile folder, settings and WebKit data store of its own.
//! - No `--world`: a debug build runs the world `dev`, so a build from `target/` never opens the
//!   person's real profile; a release build runs the real one.
//! - Anything else on the line is left alone (macOS and tools add their own arguments, such as
//!   `-NSDocumentRevisionsDebugMode YES`).

use emblem_primitives::{World, WorldError};

/// The world a debug build runs when no `--world` is given (R9).
pub const DEBUG_WORLD: &str = "dev";

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub world: World,
}

/// Why the command line was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArgsError {
    #[error("--world needs a name: --world NAME")]
    MissingWorld,
    #[error("--world is given more than once")]
    WorldTwice,
    #[error("--world: {0}")]
    BadWorld(#[from] WorldError),
}

/// Reads the arguments after the program name. `debug` is whether this is a debug build
/// (`cfg!(debug_assertions)`), which decides the world when none is named.
pub fn parse<I>(args: I, debug: bool) -> Result<Args, ArgsError>
where
    I: IntoIterator<Item = String>,
{
    let mut named: Option<World> = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let value = if arg == "--world" {
            Some(args.next().ok_or(ArgsError::MissingWorld)?)
        } else {
            arg.strip_prefix("--world=").map(str::to_owned)
        };
        if let Some(name) = value {
            if named.is_some() {
                return Err(ArgsError::WorldTwice);
            }
            named = Some(World::parse(&name)?);
        }
    }
    let world = match named {
        Some(world) => world,
        None if debug => World::parse(DEBUG_WORLD)?,
        None => World::Real,
    };
    Ok(Args { world })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &[&str], debug: bool) -> Result<Args, ArgsError> {
        parse(line.iter().map(|s| (*s).to_owned()), debug)
    }

    #[test]
    fn world_args_parse() {
        // `--world t1`, in either build.
        for debug in [true, false] {
            assert_eq!(
                args(&["--world", "t1"], debug).unwrap().world,
                World::parse("t1").unwrap()
            );
            assert_eq!(
                args(&["--world=t1"], debug).unwrap().world,
                World::parse("t1").unwrap()
            );
        }
        // None in a debug build is `dev`; in a release build the real profile.
        assert_eq!(args(&[], true).unwrap().world, World::parse("dev").unwrap());
        assert_eq!(args(&[], false).unwrap().world, World::Real);
        // A bad name is an error, never a fallback to another world.
        assert!(matches!(
            args(&["--world", "Bad Name"], true),
            Err(ArgsError::BadWorld(WorldError::BadChar('B')))
        ));
        assert!(matches!(
            args(&["--world", "../x"], false),
            Err(ArgsError::BadWorld(_))
        ));
        assert!(matches!(
            args(&["--world="], true),
            Err(ArgsError::BadWorld(WorldError::Empty))
        ));
        assert_eq!(args(&["--world"], true), Err(ArgsError::MissingWorld));
        assert_eq!(
            args(&["--world", "a", "--world", "b"], true),
            Err(ArgsError::WorldTwice)
        );
        // Arguments the OS adds are ignored.
        assert_eq!(
            args(
                &["-NSDocumentRevisionsDebugMode", "YES", "--world", "t2"],
                false
            )
            .unwrap()
            .world,
            World::parse("t2").unwrap()
        );
    }
}
