//! `emblem-mcp`: an MCP server (JSON-RPC 2.0 over stdio, newline-delimited) that lets an agent
//! drive a running **test world** of Emblem through its script socket (ADR-001 F13, R9).
//!
//! ```text
//! emblem-mcp --world NAME [--mode observe|act|dev]
//! emblem-mcp --real-profile [--mode observe|act|dev]
//! ```
//!
//! - It refuses the `dev` world and every name that is not a test world, before it touches any
//!   socket (`world`). The real profile only with `--real-profile` (MCP 3g, ADR-010), and then only
//!   through an agent session the person approves in Emblem's window (`session`, `tools`).
//! - It talks to the world's socket the way `emblem-bench` does (`emblem_store::client_socket_path`
//!   over the world's profile folder), and only to a server run by the same user (`link`).
//! - It exposes fixed tools and no way to run a command by name (`tools`). Page text and tab
//!   titles come back marked as untrusted (`untrusted`).
//! - It opens no network connection: a Unix socket, stdin and stdout.
//! - stdout carries protocol lines only; diagnostics go to stderr.
//!
//! Exit status: 0 at the end of stdin (or after `--help`, which prints its usage on stderr); 64 for a
//! command line that is refused (a non-UTF-8 argument too); 2 when it cannot start (no `HOME`, or no
//! `TMPDIR` when the socket is not in the profile folder: it says what to set); 1 when stdin or
//! stdout fails.

#[cfg(test)]
#[cfg(unix)]
mod fakes;
#[cfg(unix)]
mod link;
#[cfg(unix)]
mod rpc;
#[cfg(unix)]
mod server;
#[cfg(unix)]
mod session;
#[cfg(unix)]
mod tools;
#[cfg(unix)]
mod untrusted;
mod world;

#[cfg(unix)]
use std::ffi::{OsStr, OsString};
#[cfg(unix)]
use std::io::{self, Write as _};
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::ExitCode;

#[cfg(unix)]
use emblem_primitives::World;

/// The socket of `world` and its profile folder, the way the app and `emblem-bench` find them
/// (`HOME`, and `TMPDIR` when the socket does not fit in the profile folder).
#[cfg(unix)]
fn locate(world: &World) -> Result<(PathBuf, PathBuf), String> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".to_owned())?;
    locate_in(&home, std::env::var_os("TMPDIR").as_deref(), world)
}

/// `locate` for the given `HOME` and `TMPDIR`. It does not ask the system for a folder when there is
/// no `TMPDIR` (that would link the window stack into a headless server): it says what to set.
#[cfg(unix)]
fn locate_in(
    home: &Path,
    tmpdir: Option<&OsStr>,
    world: &World,
) -> Result<(PathBuf, PathBuf), String> {
    let profile = emblem_store::profile_dir(home, world);
    let socket = emblem_store::client_socket_path(&profile, world, tmpdir)?;
    Ok((socket, profile))
}

#[cfg(unix)]
fn say(text: &str) {
    // Nowhere to report a closed stderr.
    let _ignored = writeln!(io::stderr(), "emblem-mcp: {text}");
}

#[cfg(unix)]
fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // First of all, before anything is looked for: which world, and refusing the ones it must not
    // drive.
    let target = match world::choose(&args) {
        Ok(world::Choice::Drive(target)) => target,
        Ok(world::Choice::Help) => {
            // On stderr: stdout is for protocol lines only, in every run of this program.
            let _ignored = writeln!(io::stderr(), "{}", world::USAGE);
            return ExitCode::SUCCESS;
        }
        Err(refusal) => {
            say(&refusal.to_string());
            return ExitCode::from(64);
        }
    };
    let (socket, profile) = match locate(&target.world) {
        Ok(found) => found,
        Err(why) => {
            say(&why);
            return ExitCode::from(2);
        }
    };
    let real = target.is_real();
    let mut tools = tools::Tools::with_access(
        link::Link::new(socket),
        profile,
        target.name,
        real,
        target.access,
        tools::Limits::default(),
    );
    let stdin = io::stdin();
    match server::serve(stdin.lock(), io::stdout().lock(), &mut tools) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            say(&format!("stdio: {e}"));
            ExitCode::FAILURE
        }
    }
}

/// Windows has no script socket yet (parity `G-05`, #17): the command line is read and refused as
/// on the Mac, and anything it accepts is answered that neither a test world nor the real profile
/// can be driven here.
#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    match world::choose(&args) {
        Ok(world::Choice::Help) => {
            eprintln!("{}", world::USAGE);
            std::process::ExitCode::SUCCESS
        }
        Ok(world::Choice::Drive(target)) => {
            let what = if target.is_real() {
                "the real profile".to_owned()
            } else {
                format!("the test world `{}`", target.name)
            };
            let how = match target.access {
                world::Access::Plain => String::new(),
                world::Access::Session(mode) => format!(" in {} mode", mode.as_str()),
            };
            eprintln!(
                "emblem-mcp: Emblem has no script socket on Windows yet (it comes with P7 W1b), so {what} cannot be driven{how} here"
            );
            std::process::ExitCode::from(2)
        }
        Err(refusal) => {
            eprintln!("emblem-mcp: {refusal}");
            std::process::ExitCode::from(64)
        }
    }
}
