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
//! - It talks to the world's socket the way `emblem-bench` does (`sock`: a Unix socket on the
//!   Mac, a named pipe on Windows), and only to a server run by the same user (`link`).
//! - It exposes fixed tools and no way to run a command by name (`tools`). Page text and tab
//!   titles come back marked as untrusted (`untrusted`).
//! - It opens no network connection: a local socket or pipe, stdin and stdout.
//! - stdout carries protocol lines only; diagnostics go to stderr.
//!
//! Exit status: 0 at the end of stdin (or after `--help`, which prints its usage on stderr); 64 for a
//! command line that is refused (a non-UTF-8 argument too); 2 when it cannot start (no `HOME`, or
//! `LOCALAPPDATA` on Windows, or no `TMPDIR` when the socket is not in the profile folder: it says
//! what to set); 1 when stdin or stdout fails.

#[cfg(test)]
mod fakes;
mod link;
mod rpc;
mod server;
mod session;
mod sock;
mod tools;
mod untrusted;
mod world;

use std::ffi::OsString;
use std::io::{self, Write as _};
use std::process::ExitCode;

fn say(text: &str) {
    // Nowhere to report a closed stderr.
    let _ignored = writeln!(io::stderr(), "emblem-mcp: {text}");
}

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
    let (socket, profile) = match sock::locate(&target.world) {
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
