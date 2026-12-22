//! Which profile this server drives, how, and the refusal of every one it must not.
//!
//! ```text
//! emblem-mcp --world NAME [--mode observe|act|dev]
//! emblem-mcp --real-profile [--mode observe|act|dev]
//! ```
//!
//! **A test world** (`--world NAME`): the world named is a test world (`World::parse`: 1 to 32 of
//! `a-z`, `0-9`, `-`), which has a profile folder, a socket and a WebKit data store of its own (R9).
//! Without `--mode` it is driven with plain script calls, as before MCP Phase 3. With `--mode` the
//! server asks for an agent session through the same approval sheet the real profile uses
//! (`agent.requestSession {approval: true}`): a test world set up like the real profile, where the
//! person answers every bar by hand (the red team runs this way).
//!
//! **The real profile** (`--real-profile`, MCP Phase 3g, ADR-010): only by that flag, never by an
//! environment variable and never by default. The mode is `--mode`, `observe` (the least power) when
//! it is not given. Emblem itself still refuses every call until the person turned on Settings ›
//! Agent access and approves the session in Emblem's own window (`tools`).
//!
//! Refused, before any socket is looked for:
//! - neither `--world` nor `--real-profile`, or both; either one twice; `--mode` twice or with a
//!   value that is not a mode; any other argument (a bare `--real` too, with a hint);
//! - `dev`: the world a debug build of Emblem runs in when it is given no `--world`, which is a
//!   developer's working profile, not a throwaway one, with or without `--mode`;
//! - any name `World::parse` refuses: path separators, `..`, a space, a NUL, upper case (a different
//!   spelling of `dev` or of the real profile's folder name `Emblem`), more than 32 characters.
//!
//! The real profile is not a named world: it is `World::Real`, which `World::parse` never returns,
//! and its folder (`Emblem`) differs from every named world's (`Emblem (NAME)`), so no spelling of a
//! name reaches it. Only `--real-profile` does.

use std::ffi::OsString;
use std::fmt;

use emblem_primitives::{World, WorldError};

/// The world a debug build of the app runs in without `--world`.
pub const DEV_WORLD: &str = "dev";

/// The flag that names the real profile. Not `--real`: `real` is a valid test-world name
/// (`--world real` is the folder `Emblem (real)`), and a config file should never leave a reader
/// wondering which of the two it means.
pub const REAL_FLAG: &str = "--real-profile";

/// An agent session's mode (ADR-010 decision 2), weakest first. The engine's `AgentMode`, spelled
/// the same on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mode {
    Observe,
    Act,
    Dev,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Mode::Observe => "observe",
            Mode::Act => "act",
            Mode::Dev => "dev",
        }
    }

    pub fn parse(word: &str) -> Option<Mode> {
        match word {
            "observe" => Some(Mode::Observe),
            "act" => Some(Mode::Act),
            "dev" => Some(Mode::Dev),
            _ => None,
        }
    }
}

/// How the profile is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Plain script calls, no session: a test world without `--mode` (as before MCP Phase 3).
    Plain,
    /// An agent session in this mode, which the person approves in Emblem's window before any tool
    /// reaches a tab (ADR-010 decision 3).
    Session(Mode),
}

/// What the server drives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// How messages name it: the test world's name, or `the real profile`.
    pub name: String,
    pub world: World,
    pub access: Access,
}

impl Target {
    /// The real profile?
    pub fn is_real(&self) -> bool {
        self.world == World::Real
    }
}

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Choice {
    /// Drive this.
    Drive(Target),
    /// Print the usage and stop.
    Help,
}

/// Why the command line is refused.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    NoWorld,
    Twice(&'static str),
    Both,
    Dev,
    BadName(WorldError),
    BadMode(String),
    Unknown(String),
    /// An argument whose bytes are not UTF-8.
    NotUtf8,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NoWorld => write!(
                f,
                "--world NAME (a test world) or {REAL_FLAG} (the real profile, which Emblem opens only with Settings › Agent access on and your approval) is required, and there is no default"
            ),
            Refusal::Twice(flag) => write!(f, "{flag} is given more than once"),
            Refusal::Both => write!(
                f,
                "--world and {REAL_FLAG} name two different profiles: give one"
            ),
            Refusal::Dev => write!(
                f,
                "refusing the world `{DEV_WORLD}`: it is where a debug build of Emblem runs without --world, a working profile and not a test world. Use a world made for the test"
            ),
            Refusal::BadName(e) => write!(f, "--world: {e}"),
            Refusal::BadMode(given) => write!(f, "--mode {given}: the mode is observe, act or dev"),
            Refusal::Unknown(arg) if arg == "\"--real\"" => {
                write!(f, "unknown argument {arg}: the real profile is {REAL_FLAG}")
            }
            Refusal::Unknown(arg) => write!(f, "unknown argument {arg}"),
            Refusal::NotUtf8 => {
                f.write_str("an argument is not UTF-8: a world name is a-z, 0-9 and -")
            }
        }
    }
}

/// What `--help` prints.
pub const USAGE: &str = "usage: emblem-mcp --world NAME [--mode observe|act|dev]
       emblem-mcp --real-profile [--mode observe|act|dev]

An MCP server (JSON-RPC 2.0 over stdio) that lets an agent drive Emblem through its script socket.

--world NAME     a running test world of Emblem (`emblem --world NAME`). Without --mode: plain
                 script calls, as in a test. With --mode: an agent session the person approves in
                 Emblem's window, as on the real profile. `dev` is refused.
--real-profile   your own profile. Emblem refuses it unless Settings > Agent access is on, and asks
                 you to approve the session (and each site, and each consequential action).
--mode MODE      observe (read only; the default with --real-profile), act, or dev.";

/// The value of `--flag VALUE` or `--flag=VALUE` when `arg` is that flag, reading the next argument
/// from `it` for the first form (`Some("")` when there is none).
fn value_of<'a>(
    flag: &str,
    arg: &'a str,
    it: &mut std::slice::Iter<'a, OsString>,
) -> Result<Option<&'a str>, Refusal> {
    if arg == flag {
        return match it.next() {
            Some(value) => Ok(Some(value.to_str().ok_or(Refusal::NotUtf8)?)),
            None => Ok(Some("")),
        };
    }
    Ok(arg
        .strip_prefix(flag)
        .and_then(|rest| rest.strip_prefix('=')))
}

/// Reads the arguments after the program name, as the system gave them (any bytes: `args_os`).
pub fn choose(args: &[OsString]) -> Result<Choice, Refusal> {
    let mut name: Option<&str> = None;
    let mut real = false;
    let mut mode: Option<&str> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let arg = arg.to_str().ok_or(Refusal::NotUtf8)?;
        if let Some(given) = value_of("--world", arg, &mut it)? {
            if name.is_some() {
                return Err(Refusal::Twice("--world"));
            }
            name = Some(given);
        } else if let Some(given) = value_of("--mode", arg, &mut it)? {
            if mode.is_some() {
                return Err(Refusal::Twice("--mode"));
            }
            mode = Some(given);
        } else if arg == REAL_FLAG {
            if real {
                return Err(Refusal::Twice(REAL_FLAG));
            }
            real = true;
        } else if arg == "--help" || arg == "-h" {
            return Ok(Choice::Help);
        } else {
            let shown: String = arg.chars().take(40).collect();
            return Err(Refusal::Unknown(format!("{shown:?}")));
        }
    }
    let mode = match mode {
        None => None,
        Some(word) => Some(Mode::parse(word).ok_or_else(|| {
            let shown: String = word.chars().take(40).collect();
            Refusal::BadMode(format!("{shown:?}"))
        })?),
    };
    match (name, real) {
        (Some(_), true) => Err(Refusal::Both),
        (None, false) => Err(Refusal::NoWorld),
        (None, true) => Ok(Choice::Drive(Target {
            name: "the real profile".to_owned(),
            world: World::Real,
            access: Access::Session(mode.unwrap_or(Mode::Observe)),
        })),
        (Some(name), false) => {
            if name == DEV_WORLD {
                return Err(Refusal::Dev);
            }
            let world = World::parse(name).map_err(Refusal::BadName)?;
            Ok(Choice::Drive(Target {
                name: name.to_owned(),
                world,
                access: mode.map_or(Access::Plain, Access::Session),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &[&str]) -> Vec<OsString> {
        line.iter().map(OsString::from).collect()
    }

    /// The plan's `mcp_refuses_real_world`: every spelling that is not a test world made for the
    /// purpose is refused, before any socket is looked for (this is the function `main` calls first).
    #[test]
    fn mcp_refuses_real_world() {
        let long = "a".repeat(33);
        let refused: Vec<(Vec<OsString>, &str)> = vec![
            // No world, or none that is a name.
            (args(&[]), "required"),
            (args(&["--world"]), "at least 1"),
            (args(&["--world", ""]), "at least 1"),
            (args(&["--world="]), "at least 1"),
            // The unnamed `dev` world, both spellings of the flag.
            (args(&["--world", "dev"]), "`dev`"),
            (args(&["--world=dev"]), "`dev`"),
            // Spellings of it and of the real profile's folder, which are not valid names.
            (args(&["--world", "Dev"]), "a-z"),
            (args(&["--world", "DEV"]), "a-z"),
            (args(&["--world", "Emblem"]), "a-z"),
            (args(&["--world", "Emblem (dev)"]), "a-z"),
            (args(&["--world", " dev"]), "a-z"),
            (args(&["--world", "dev "]), "a-z"),
            (args(&["--world", "dev\0"]), "a-z"),
            (args(&["--world", "de\u{0076}\u{0335}"]), "a-z"),
            // Paths.
            (args(&["--world", "../Emblem"]), "a-z"),
            (args(&["--world", ".."]), "a-z"),
            (args(&["--world", "."]), "a-z"),
            (args(&["--world", "a/b"]), "a-z"),
            (args(&["--world", "a\\b"]), "a-z"),
            (args(&["--world", "~"]), "a-z"),
            (
                args(&[
                    "--world",
                    "/Users/someone/Library/Application Support/Emblem",
                ]),
                "at most 32",
            ),
            // Too long, and a NUL.
            (args(&["--world", &long]), "at most 32"),
            (args(&["--world", "a\0b"]), "a-z"),
            // Twice, and anything else on the line.
            (args(&["--world", "t1", "--world", "t2"]), "more than once"),
            (args(&["--world=t1", "--world", "dev"]), "more than once"),
            (args(&["--world", "t1", "--real"]), "unknown argument"),
            (args(&["t1"]), "unknown argument"),
            (args(&["--world", "t1", "extra"]), "unknown argument"),
        ];
        for (line, why) in refused {
            let got = choose(&line);
            let Err(refusal) = got else {
                panic!("{line:?} was accepted: {got:?}");
            };
            assert!(
                refusal.to_string().contains(why),
                "{line:?}: {refusal} does not say {why:?}"
            );
        }
        // Test worlds are driven. (`real` and `emblem` are only names: their folders are
        // `Emblem (real)` and `Emblem (emblem)`, never the real profile's `Emblem`.)
        for name in [
            "t1",
            "t16-mcp",
            "a",
            "real",
            "emblem",
            &"z".repeat(32),
            "0-9",
        ] {
            let Ok(Choice::Drive(target)) = choose(&args(&["--world", name])) else {
                panic!("{name} was refused");
            };
            assert_eq!(target.name, name);
            assert_eq!(target.access, Access::Plain);
            assert!(target.world.is_test() && !target.is_real());
            assert_eq!(target.world.folder_name(), format!("Emblem ({name})"));
            assert_ne!(target.world.folder_name(), World::Real.folder_name());
        }
        assert_eq!(
            choose(&args(&["--world=t1"])),
            Ok(Choice::Drive(Target {
                name: "t1".to_owned(),
                world: World::parse("t1").unwrap(),
                access: Access::Plain,
            }))
        );
        assert_eq!(choose(&args(&["--help"])), Ok(Choice::Help));
    }

    /// MCP 3g: the real profile only by `--real-profile`, its mode by `--mode` (observe when not
    /// given); a test world with `--mode` asks for a session like the real profile does. Every mix
    /// that names two profiles, a mode twice, a mode that is not one, or a bare `--real` is refused.
    #[test]
    fn the_real_profile_only_by_its_flag_and_the_mode_by_mode() {
        let real = |mode| {
            Ok(Choice::Drive(Target {
                name: "the real profile".to_owned(),
                world: World::Real,
                access: Access::Session(mode),
            }))
        };
        assert_eq!(choose(&args(&["--real-profile"])), real(Mode::Observe));
        assert_eq!(
            choose(&args(&["--real-profile", "--mode", "act"])),
            real(Mode::Act)
        );
        assert_eq!(
            choose(&args(&["--mode=dev", "--real-profile"])),
            real(Mode::Dev)
        );
        assert_eq!(
            choose(&args(&["--mode", "observe", "--real-profile"])),
            real(Mode::Observe)
        );
        let Ok(Choice::Drive(target)) = choose(&args(&["--real-profile"])) else {
            panic!("refused");
        };
        assert!(target.is_real());
        assert_eq!(target.world.folder_name(), "Emblem");
        // A test world with a mode: a session through the sheet.
        let Ok(Choice::Drive(target)) = choose(&args(&["--world", "rt", "--mode", "act"])) else {
            panic!("refused");
        };
        assert_eq!(target.access, Access::Session(Mode::Act));
        assert!(target.world.is_test());
        for (line, why) in [
            (
                args(&["--real-profile", "--world", "t1"]),
                "two different profiles",
            ),
            (
                args(&["--world=t1", "--real-profile"]),
                "two different profiles",
            ),
            (
                args(&["--real-profile", "--real-profile"]),
                "more than once",
            ),
            (
                args(&["--real-profile", "--mode", "act", "--mode", "act"]),
                "more than once",
            ),
            (
                args(&["--real-profile", "--mode"]),
                "the mode is observe, act or dev",
            ),
            (
                args(&["--real-profile", "--mode", "test"]),
                "the mode is observe, act or dev",
            ),
            (
                args(&["--real-profile", "--mode", "Act"]),
                "the mode is observe, act or dev",
            ),
            (
                args(&["--real-profile", "--mode=root"]),
                "the mode is observe, act or dev",
            ),
            (args(&["--mode", "act"]), "required"),
            (args(&["--real"]), "the real profile is --real-profile"),
            (args(&["--real=1"]), "unknown argument"),
            (args(&["--real-profile=yes"]), "unknown argument"),
            (args(&["--world", "dev", "--mode", "act"]), "`dev`"),
            (args(&["--world", "Emblem", "--mode", "observe"]), "a-z"),
        ] {
            let got = choose(&line);
            let Err(refusal) = got else {
                panic!("{line:?} was accepted: {got:?}");
            };
            assert!(
                refusal.to_string().contains(why),
                "{line:?}: {refusal} does not say {why:?}"
            );
        }
        assert!(Mode::Observe < Mode::Act && Mode::Act < Mode::Dev);
        for mode in [Mode::Observe, Mode::Act, Mode::Dev] {
            assert_eq!(Mode::parse(mode.as_str()), Some(mode));
        }
    }

    /// An argument that is not UTF-8 (the system allows any bytes in one) is refused like any other
    /// bad name, in one line, where `std::env::args()` would have panicked.
    #[cfg(unix)]
    #[test]
    fn a_non_utf8_argument_is_refused_not_a_panic() {
        use std::os::unix::ffi::OsStringExt as _;
        for line in [
            vec![
                OsString::from("--world"),
                OsString::from_vec(b"t\xff".to_vec()),
            ],
            vec![OsString::from_vec(b"--world=t\xfe".to_vec())],
            vec![
                OsString::from("--world"),
                OsString::from("t1"),
                OsString::from_vec(vec![0xc0, 0x80]),
            ],
            vec![OsString::from_vec(vec![0xff])],
        ] {
            let Err(refusal) = choose(&line) else {
                panic!("{line:?} was accepted");
            };
            let said = refusal.to_string();
            assert!(said.contains("not UTF-8"), "{said}");
            assert!(!said.contains('\n') && said.len() < 120, "{said:?}");
        }
    }
}
