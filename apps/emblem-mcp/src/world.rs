//! Which world this server drives, and the refusal of every one it must not.
//!
//! `--world NAME` is required and has no default. The world named is a test world (`World::parse`:
//! 1 to 32 of `a-z`, `0-9`, `-`), which has a profile folder, a socket and a WebKit data store of
//! its own (R9). Refused, before any socket is looked for:
//! - no `--world`, an empty name, `--world` twice, any other argument;
//! - `dev`: the world a debug build of Emblem runs in when it is given no `--world`, which is a
//!   developer's working profile, not a throwaway one;
//! - any name `World::parse` refuses: path separators, `..`, a space, a NUL, upper case (a different
//!   spelling of `dev` or of the real profile's folder name `Emblem`), more than 32 characters.
//!
//! The real profile is not a named world at all: it is `World::Real`, which `World::parse` never
//! returns, and its folder (`Emblem`) differs from every named world's (`Emblem (NAME)`), so no
//! spelling of a name reaches it. The real world's own script socket (`script_socket` on) is out of
//! reach of this server too: it never builds that path.

use std::fmt;

use emblem_primitives::{World, WorldError};

/// The world a debug build of the app runs in without `--world`.
pub const DEV_WORLD: &str = "dev";

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Choice {
    /// Drive this world (its name, and the world it names).
    Drive(String, World),
    /// Print the usage and stop.
    Help,
}

/// Why the command line is refused.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    NoWorld,
    Twice,
    Dev,
    BadName(WorldError),
    Unknown(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NoWorld => f.write_str(
                "--world NAME is required: this server drives a test world only, and there is no default",
            ),
            Refusal::Twice => f.write_str("--world is given more than once"),
            Refusal::Dev => write!(
                f,
                "refusing the world `{DEV_WORLD}`: it is where a debug build of Emblem runs without --world, a working profile and not a test world. Use a world made for the test"
            ),
            Refusal::BadName(e) => write!(f, "--world: {e}"),
            Refusal::Unknown(arg) => write!(f, "unknown argument {arg}"),
        }
    }
}

/// What `--help` prints.
pub const USAGE: &str = "usage: emblem-mcp --world NAME

An MCP server (JSON-RPC 2.0 over stdio) that lets an agent drive a running test world of Emblem
(`emblem --world NAME`) through its script socket. It refuses the real profile and `dev`.";

/// Reads the arguments after the program name.
pub fn choose(args: &[String]) -> Result<Choice, Refusal> {
    let mut name: Option<&str> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let given = if arg == "--world" {
            Some(it.next().map_or("", String::as_str))
        } else {
            arg.strip_prefix("--world=")
        };
        match given {
            Some(given) => {
                if name.is_some() {
                    return Err(Refusal::Twice);
                }
                name = Some(given);
            }
            None if arg == "--help" || arg == "-h" => return Ok(Choice::Help),
            None => {
                let shown: String = arg.chars().take(40).collect();
                return Err(Refusal::Unknown(format!("{shown:?}")));
            }
        }
    }
    let name = name.ok_or(Refusal::NoWorld)?;
    if name == DEV_WORLD {
        return Err(Refusal::Dev);
    }
    let world = World::parse(name).map_err(Refusal::BadName)?;
    Ok(Choice::Drive(name.to_owned(), world))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &[&str]) -> Vec<String> {
        line.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The plan's `mcp_refuses_real_world`: every spelling that is not a test world made for the
    /// purpose is refused, before any socket is looked for (this is the function `main` calls first).
    #[test]
    fn mcp_refuses_real_world() {
        let long = "a".repeat(33);
        let refused: Vec<(Vec<String>, &str)> = vec![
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
            let Ok(Choice::Drive(given, world)) = choose(&args(&["--world", name])) else {
                panic!("{name} was refused");
            };
            assert_eq!(given, name);
            assert!(world.is_test());
            assert_eq!(world.folder_name(), format!("Emblem ({name})"));
            assert_ne!(world.folder_name(), World::Real.folder_name());
        }
        assert_eq!(
            choose(&args(&["--world=t1"])),
            Ok(Choice::Drive("t1".to_owned(), World::parse("t1").unwrap()))
        );
        assert_eq!(choose(&args(&["--help"])), Ok(Choice::Help));
    }
}
