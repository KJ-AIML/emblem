//! `emblem-bench`: a CLI on the script socket. Drives a test world for benches and demos.

/// What `emblem-bench help` prints: every command a script may call (the commands on the SCRIPT
/// surface), one per line. `cargo xtask verify` (gate `commands-complete`) reads this constant and
/// fails when a SCRIPT command of the registry is not named in it. No command is registered yet:
/// Tasks 13 and 14 add them, and the script socket (Task 18) makes this a real CLI.
pub const HELP: &str = "";

fn main() {
    if std::env::args().any(|a| a == "help" || a == "--help") {
        println!("{HELP}");
    }
}
