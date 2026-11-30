//! The command line: `--world NAME` (R9).
//!
//! - `--world NAME` runs the test world `NAME` (`World::parse`: 1 to 32 of `a-z`, `0-9`, `-`),
//!   with a profile folder, settings and WebKit data store of its own.
//! - No `--world`: the real profile only for an installed app, a release build whose executable
//!   is in a macOS app bundle (`….app/Contents/MacOS/`) or a Windows install folder
//!   (`Emblem/emblem.exe`) that is not under a `target/` folder. Anything
//!   else (a debug build, a binary run from `target/`, a bundle built into `target/`) runs the
//!   world `dev`, so a build never opens the person's real profile (R9).
//! - `--update-feed URL --update-key KEY --update-build N [--update-version V]`: a test world's own
//!   update feed, for the updater's tests (F15). Only with `--world NAME` and only in a debug build:
//!   the real world has no override of any kind (no flag, no environment variable, no setting
//!   changes the feed or the key: they are the blueprint's constants), and a release build refuses
//!   the flags outright. `URL` may be plain `http` on a loopback host (a `TcpListener` of a test).
//! - Anything else on the line is left alone (macOS and tools add their own arguments, such as
//!   `-NSDocumentRevisionsDebugMode YES`).

use std::ffi::OsStr;
use std::path::Path;

use emblem_primitives::{World, WorldError};

/// The world a debug build runs when no `--world` is given (R9).
pub const DEBUG_WORLD: &str = "dev";

/// A test world's own update feed (`--update-feed`, `--update-key`, `--update-build`,
/// `--update-version`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInjection {
    pub feed: String,
    pub key: String,
    /// The build the test world pretends to run.
    pub build: u32,
    /// The version it pretends to run (default `0.0.0`).
    pub version: String,
}

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub world: World,
    /// A test world's own update feed; always `None` for the real world and for a release build.
    pub update: Option<UpdateInjection>,
    /// Positional URL or local file arguments passed on the command line (used on Windows when
    /// another app opens a link or HTML file in Emblem via the shell; macOS uses `on_open_urls`).
    pub links: Vec<String>,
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
    #[error("{0} needs a value")]
    MissingUpdateValue(&'static str),
    #[error("{0} is given more than once")]
    UpdateTwice(&'static str),
    #[error(
        "--update-* are for a test world only: add --world NAME (the real world has no override)"
    )]
    UpdateNeedsTestWorld,
    #[error(
        "--update-* are not in this build (the feed and the key are the blueprint's constants)"
    )]
    UpdateNotInThisBuild,
    #[error("--update-feed, --update-key and --update-build go together")]
    UpdateIncomplete,
    #[error("--update-build must be a whole number from 1 to 4294967295")]
    BadUpdateBuild,
}

/// The `--update-*` flags as they were given, before they are checked.
#[derive(Default)]
struct UpdateFlags {
    feed: Option<String>,
    key: Option<String>,
    build: Option<String>,
    version: Option<String>,
}

impl UpdateFlags {
    fn any(&self) -> bool {
        self.feed.is_some() || self.key.is_some() || self.build.is_some() || self.version.is_some()
    }

    /// The flag `name` with its value, if `arg` is one (`--update-feed URL` or `--update-feed=URL`).
    fn take(
        &mut self,
        arg: &str,
        rest: &mut impl Iterator<Item = String>,
    ) -> Result<bool, ArgsError> {
        for (name, slot) in [
            ("--update-feed", &mut self.feed),
            ("--update-key", &mut self.key),
            ("--update-build", &mut self.build),
            ("--update-version", &mut self.version),
        ] {
            let value = if arg == name {
                Some(rest.next().ok_or(ArgsError::MissingUpdateValue(name))?)
            } else {
                arg.strip_prefix(name)
                    .and_then(|r| r.strip_prefix('='))
                    .map(str::to_owned)
            };
            if let Some(value) = value {
                if slot.is_some() {
                    return Err(ArgsError::UpdateTwice(name));
                }
                *slot = Some(value);
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The injection, checked: a test world (named), a debug build, all three parts.
    fn finish(self, named: bool, debug: bool) -> Result<Option<UpdateInjection>, ArgsError> {
        if !self.any() {
            return Ok(None);
        }
        if !named {
            return Err(ArgsError::UpdateNeedsTestWorld);
        }
        if !debug {
            return Err(ArgsError::UpdateNotInThisBuild);
        }
        let (Some(feed), Some(key), Some(build)) = (self.feed, self.key, self.build) else {
            return Err(ArgsError::UpdateIncomplete);
        };
        let build = build
            .parse::<u32>()
            .ok()
            .filter(|b| *b > 0)
            .ok_or(ArgsError::BadUpdateBuild)?;
        Ok(Some(UpdateInjection {
            feed,
            key,
            build,
            version: self.version.unwrap_or_else(|| "0.0.0".to_owned()),
        }))
    }
}

/// Is `exe` an installed app's executable: inside `<name>.app/Contents/MacOS/` (macOS) or
/// `Emblem/emblem.exe` (Windows), with no `target` folder anywhere on its path (R9)?
pub fn is_installed_app(exe: &Path) -> bool {
    let parts: Vec<&OsStr> = exe.components().map(|c| c.as_os_str()).collect();
    if parts
        .iter()
        .any(|p| p.to_str().is_some_and(|s| s.eq_ignore_ascii_case("target")))
    {
        return false;
    }
    let in_macos_bundle = parts.windows(4).any(|w| {
        matches!(w, [app, contents, macos, _exe]
            if Path::new(app).extension() == Some(OsStr::new("app"))
                && *contents == "Contents"
                && *macos == "MacOS")
    });
    let in_windows_install = matches!(
        parts.last_chunk::<2>(),
        Some([dir, file])
            if *dir == "Emblem"
                && file
                    .to_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("emblem.exe"))
    );
    in_macos_bundle || in_windows_install
}

/// Reads the arguments after the program name. `debug` is whether this is a debug build
/// (`cfg!(debug_assertions)`) and `exe` the running executable (`std::env::current_exe`); they
/// decide the world when none is named (see the module docs).
pub fn parse<I>(args: I, debug: bool, exe: Option<&Path>) -> Result<Args, ArgsError>
where
    I: IntoIterator<Item = String>,
{
    let mut named: Option<World> = None;
    let mut update = UpdateFlags::default();
    let mut links = Vec::new();
    let mut literal_only = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if literal_only {
            links.push(arg);
            continue;
        }
        if arg == "--" {
            literal_only = true;
            continue;
        }
        if update.take(&arg, &mut args)? {
            continue;
        }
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
            continue;
        }
        if !arg.starts_with('-') {
            links.push(arg);
        }
    }
    let was_named = named.is_some();
    let world = match named {
        Some(world) => world,
        None if !debug && exe.is_some_and(is_installed_app) => World::Real,
        None => World::parse(DEBUG_WORLD)?,
    };
    // The flags are for a world the person named: the `dev` world a debug build falls back to is
    // not one (nothing asked for it), and neither is the real one.
    let update = update.finish(was_named, debug)?;
    Ok(Args {
        world,
        update,
        links,
    })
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
    fn windows_installed_exe_resolves_the_real_world() {
        let dev = World::parse("dev").unwrap();
        for exe in [
            "C:/Users/me/AppData/Local/Programs/Emblem/emblem.exe",
            "C:/Program Files/Emblem/emblem.exe",
            "D:/src/emblem/dist/Emblem/emblem.exe",
            "C:/Users/me/AppData/Local/Programs/Emblem/Emblem.EXE",
        ] {
            assert_eq!(world_of(false, exe), World::Real, "{exe}");
            // A debug build is `dev` wherever it lives (R9).
            assert_eq!(world_of(true, exe), dev, "debug {exe}");
        }
        // Build outputs, stray copies, and the lowercase repo root stay `dev` (R9).
        for exe in [
            "C:/Users/me/src/emblem/target/release/emblem.exe",
            "C:/Users/me/src/emblem/target/debug/emblem.exe",
            "C:/Users/me/src/emblem/target/bench/Emblem/emblem.exe",
            "C:/Users/me/src/emblem/Target/Emblem/emblem.exe",
            "C:/Users/me/Downloads/emblem.exe",
            "C:/Users/me/src/emblem/emblem.exe",
            "C:/Users/me/AppData/Local/Programs/Emblem/other.exe",
        ] {
            assert_eq!(world_of(false, exe), dev, "{exe}");
        }
        // Named `--world` still overrides an installed Windows copy.
        let named = parse(
            ["--world".to_owned(), "smoke".to_owned()],
            false,
            Some(Path::new(
                "C:/Users/me/AppData/Local/Programs/Emblem/emblem.exe",
            )),
        )
        .unwrap();
        assert_eq!(named.world, World::parse("smoke").unwrap());
    }

    #[test]
    #[cfg(windows)]
    fn windows_backslash_and_extended_paths_resolve_correctly() {
        let dev = World::parse("dev").unwrap();
        assert_eq!(
            world_of(
                false,
                r"C:\Users\me\AppData\Local\Programs\Emblem\emblem.exe"
            ),
            World::Real
        );
        assert_eq!(
            world_of(
                false,
                r"\\?\C:\Users\me\AppData\Local\Programs\Emblem\emblem.exe"
            ),
            World::Real
        );
        assert_eq!(
            world_of(false, r"D:\KJ\expriments\emblem\target\release\emblem.exe"),
            dev
        );
        assert_eq!(
            world_of(
                false,
                r"D:\KJ\expriments\emblem\target\bench\Emblem\emblem.exe"
            ),
            dev
        );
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
    #[test]
    fn a_test_worlds_own_feed_is_a_debug_build_flag_and_never_the_real_worlds() {
        fn line<'a>(extra: &[&'a str]) -> Vec<&'a str> {
            let mut v: Vec<&str> = vec!["--world", "t1"];
            v.extend_from_slice(extra);
            v
        }
        let all = [
            "--update-feed",
            "http://127.0.0.1:8123/appcast.json",
            "--update-key",
            "RWQkey",
            "--update-build",
            "7",
        ];
        // A named world in a debug build: parsed, the version defaulting.
        let got = args(&line(&all), true).unwrap();
        assert_eq!(got.world, World::parse("t1").unwrap());
        assert_eq!(
            got.update,
            Some(UpdateInjection {
                feed: "http://127.0.0.1:8123/appcast.json".to_owned(),
                key: "RWQkey".to_owned(),
                build: 7,
                version: "0.0.0".to_owned(),
            })
        );
        let with_version = [&all[..], &["--update-version=0.0.7"]].concat();
        assert_eq!(
            args(&line(&with_version), true)
                .unwrap()
                .update
                .map(|u| u.version),
            Some("0.0.7".to_owned())
        );
        // The `=` form works too.
        let eq = [
            "--update-feed=http://127.0.0.1:1/a",
            "--update-key=k",
            "--update-build=3",
        ];
        assert!(args(&line(&eq), true).unwrap().update.is_some());
        // No flag, no injection.
        assert_eq!(args(&["--world", "t1"], true).unwrap().update, None);
        // A release build refuses them outright, named or not.
        assert_eq!(
            args(&line(&all), false),
            Err(ArgsError::UpdateNotInThisBuild)
        );
        // The real world and the unnamed `dev` world have no override: no flag is accepted without
        // `--world`.
        assert_eq!(args(&all, true), Err(ArgsError::UpdateNeedsTestWorld));
        assert_eq!(args(&all, false), Err(ArgsError::UpdateNeedsTestWorld));
        assert_eq!(
            args(&["--update-feed", "https://x.test/a"], false),
            Err(ArgsError::UpdateNeedsTestWorld)
        );
        // Parts missing, a bad build, a repeated flag, a flag with no value.
        assert_eq!(
            args(&line(&["--update-feed", "http://127.0.0.1:1/a"]), true),
            Err(ArgsError::UpdateIncomplete)
        );
        for build in ["0", "-1", "x", "4294967296", ""] {
            let bad = [
                "--update-feed",
                "http://127.0.0.1:1/a",
                "--update-key",
                "k",
                "--update-build",
                build,
            ];
            assert_eq!(
                args(&line(&bad), true),
                Err(ArgsError::BadUpdateBuild),
                "{build:?}"
            );
        }
        assert_eq!(
            args(&line(&["--update-feed", "a", "--update-feed", "b"]), true),
            Err(ArgsError::UpdateTwice("--update-feed"))
        );
        assert_eq!(
            args(&line(&["--update-key"]), true),
            Err(ArgsError::MissingUpdateValue("--update-key"))
        );
    }

    #[test]
    fn positional_links_and_double_dash_separator_prevent_flag_injection() {
        let plain = args(
            &[
                "--world",
                "t1",
                "https://example.com/a",
                r"C:\Users\me\page.html",
            ],
            true,
        )
        .unwrap();
        assert_eq!(plain.world, World::parse("t1").unwrap());
        assert_eq!(
            plain.links,
            vec![
                "https://example.com/a".to_owned(),
                r"C:\Users\me\page.html".to_owned(),
            ]
        );

        // Windows shell opens URLs/files via `"emblem.exe" -- "%1"`: anything after `--` is a
        // literal link/path argument and can never inject `--world` or `--update-*` flags.
        let escaped = args(&["--", "--world", "https://safe.example/"], false).unwrap();
        assert_eq!(escaped.world, World::Real);
        assert_eq!(
            escaped.links,
            vec!["--world".to_owned(), "https://safe.example/".to_owned()]
        );
    }
}
