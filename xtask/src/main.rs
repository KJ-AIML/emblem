//! `xtask`: the repo's gates. A stub until Task 2 builds `verify` (layers, purity, unsafe, tests,
//! commands-complete). Run as `cargo xtask <command>` (alias in `.cargo/config.toml`).

use std::process::ExitCode;

const USAGE: &str = "\
usage: cargo xtask <command>

commands (not built yet; Task 2 adds verify):
  verify   run the gates: layers, purity, unsafe, tests, commands-complete

`cargo xtask help` prints this text.";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        None | Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("xtask: `{other}` is not built yet\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
