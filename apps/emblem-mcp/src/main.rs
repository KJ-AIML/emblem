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
//! Exit status: 0 at the end of stdin (or after `--help`); 64 for a command line that is refused;
//! 2 when it cannot start (no `HOME`); 1 when stdin or stdout fails.

#[cfg(test)]
mod fakes;
mod link;
mod rpc;
mod server;
mod tools;
mod untrusted;
mod world;

use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use emblem_primitives::World;

/// The socket of `world` and its profile folder, the way the app and `emblem-bench` find them.
fn locate(world: &World) -> Result<(PathBuf, PathBuf), String> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".to_owned())?;
    let profile = emblem_store::profile_dir(&home, world);
    let socket = emblem_store::client_socket_path(
        &profile,
        world,
        std::env::var_os("TMPDIR").as_deref(),
        emblem_sys_mac::user_temp_dir,
    )?;
    Ok((socket, profile))
}

fn say(text: &str) {
    // Nowhere to report a closed stderr.
    let _ignored = writeln!(io::stderr(), "emblem-mcp: {text}");
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // First of all, before anything is looked for: which world, and refusing the ones it must not
    // drive.
    let (name, world) = match world::choose(&args) {
        Ok(world::Choice::Drive(name, world)) => (name, world),
        Ok(world::Choice::Help) => {
            let _ignored = writeln!(io::stdout(), "{}", world::USAGE);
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
