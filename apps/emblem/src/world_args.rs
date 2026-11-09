//! The command line: `--world NAME` (R9).
//!
//! - `--world NAME` runs the test world `NAME` (`World::parse`: 1 to 32 of `a-z`, `0-9`, `-`),
//!   with a profile folder, settings and WebKit data store of its own.
//! - No `--world`: the real profile only for an installed app, a release build whose executable
//!   is in an app bundle (`….app/Contents/MacOS/`) that is not under a `target/` folder. Anything
//!   else (a debug build, a binary run from `target/`, a bundle built into `target/`) runs the
//!   world `dev`, so a build never opens the person's real profile (R9).
//! - Anything else on the line is left alone (macOS and tools add their own arguments, such as
//!   `-NSDocumentRevisionsDebugMode YES`).

use std::ffi::OsStr;
use std::path::Path;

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

/// Is `exe` an installed app's executable: inside `<name>.app/Contents/MacOS/`, with no `target`
/// folder anywhere on its path?
pub fn is_installed_app(exe: &Path) -> bool {
    let parts: Vec<&OsStr> = exe.components().map(|c| c.as_os_str()).collect();
    let in_bundle = parts.windows(4).any(|w| {
        matches!(w, [app, contents, macos, _exe]
            if Path::new(app).extension() == Some(OsStr::new("app"))
                && *contents == "Contents"
                && *macos == "MacOS")
    });
    in_bundle && !parts.iter().any(|p| *p == "target")
}

/// Reads the arguments after the program name. `debug` is whether this is a debug build
/// (`cfg!(debug_assertions)`) and `exe` the running executable (`std::env::current_exe`); they
/// decide the world when none is named (see the module docs).
pub fn parse<I>(args: I, debug: bool, exe: Option<&Path>) -> Result<Args, ArgsError>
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
        None if !debug && exe.is_some_and(is_installed_app) => World::Real,
        None => World::parse(DEBUG_WORLD)?,
    };
    Ok(Args { world })
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTALLED: &str = "/Applications/Emblem.app/Contents/MacOS/emblem";

    fn args(line: &[&str], debug: bool) -> Result<Args, ArgsError> {
        parse(
            line.iter().map(|s| (*s).to_owned()),
            debug,
            Some(Path::new(INSTALLED)),
        )
    }

    fn world_of(debug: bool, exe: &str) -> World {
        parse(Vec::new(), debug, Some(Path::new(exe)))
            .unwrap()
            .world
    }

    #[test]
    fn release_binary_outside_bundle_is_dev_world() {
        let dev = World::parse("dev").unwrap();
        for exe in [
            "/Users/me/src/emblem/target/release/emblem",
            "/Users/me/src/emblem/target/debug/emblem",
            "/usr/local/bin/emblem",
            // A bundle built into `target/` is still a build.
            "/Users/me/src/emblem/target/release/bundle/osx/Emblem.app/Contents/MacOS/emblem",
            "/tmp/Emblem.app/Contents/Resources/emblem",
        ] {
            assert_eq!(world_of(false, exe), dev, "{exe}");
        }
        assert_eq!(parse(Vec::new(), false, None).unwrap().world, dev);
    }

    #[test]
    fn bundled_exe_is_real_world() {
        assert_eq!(world_of(false, INSTALLED), World::Real);
        assert_eq!(
            world_of(
                false,
                "/Users/me/Applications/Emblem Beta.app/Contents/MacOS/emblem"
            ),
            World::Real
        );
        // A debug build is `dev` wherever it is.
        assert_eq!(world_of(true, INSTALLED), World::parse("dev").unwrap());
        assert!(is_installed_app(Path::new(INSTALLED)));
        assert!(!is_installed_app(Path::new(
            "/target/Emblem.app/Contents/MacOS/emblem"
        )));
    }

    /// The installable bundle (`cargo xtask bundle` writes `dist/Emblem.app`, copied to
    /// `/Applications`) runs the real profile when no `--world` is given; the throwaway bundle
    /// the bench writes under `target/` never does.
    #[test]
    fn installed_bundle_resolves_the_real_world() {
        for exe in [
            "/Applications/Emblem.app/Contents/MacOS/emblem",
            "/Users/me/src/emblem/dist/Emblem.app/Contents/MacOS/emblem",
        ] {
            assert_eq!(world_of(false, exe), World::Real, "{exe}");
        }
        assert_eq!(
            world_of(
                false,
                "/Users/me/src/emblem/target/bench/Emblem.app/Contents/MacOS/emblem"
            ),
            World::parse("dev").unwrap()
        );
        // Named, the same bundle is a test world (what `cargo xtask bundle --smoke` runs).
        let named = parse(
            ["--world".to_owned(), "bundle-smoke".to_owned()],
            false,
            Some(Path::new(
                "/Users/me/src/emblem/dist/Emblem.app/Contents/MacOS/emblem",
            )),
        )
        .unwrap();
        assert_eq!(named.world, World::parse("bundle-smoke").unwrap());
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
        // None in a debug build is `dev`; in an installed release build the real profile.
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
