//! `emblem-mcp`: an MCP server (JSON-RPC 2.0 over stdio, newline-delimited) that lets an agent
//! drive a running **test world** of Emblem through its script socket (ADR-001 F13, R9).
//!
//! ```text
//! emblem-mcp --world NAME
//! ```
//!
//! - It refuses the real profile, the `dev` world and every name that is not a test world, before
//!   it touches any socket (`world`).
//! - It talks to the world's socket the way `emblem-bench` does (`emblem_store::client_socket_path`
//!   over the world's profile folder), and only to a server run by the same user (`link`).
//! - It exposes eight tools and no way to run a command by name (`tools`). Page text and tab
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
mod tools;
#[cfg(unix)]
mod untrusted;
#[cfg(unix)]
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
    let (name, world) = match world::choose(&args) {
        Ok(world::Choice::Drive(name, world)) => (name, world),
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
    let (socket, profile) = match locate(&world) {
        Ok(found) => found,
        Err(why) => {
            say(&why);
            return ExitCode::from(2);
        }
    };
    let mut tools = tools::Tools::new(
        link::Link::new(socket),
        profile,
        name,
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

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    eprintln!("emblem-mcp: the Windows script pipe comes with P7 W1b");
    std::process::ExitCode::from(2)
}
