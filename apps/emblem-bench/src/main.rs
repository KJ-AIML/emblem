//! `emblem-bench`: a CLI on the script socket. Drives a test world for benches and demos.

/// What `emblem-bench help` prints: every command a script may call (the commands on the SCRIPT
/// surface), one per line. `cargo xtask verify` (gate `commands-complete`) reads this constant and
/// fails when a SCRIPT command of the registry is not named in it. The script socket (Task 18)
/// makes this a real CLI.
pub const HELP: &str = "\
tab.new
tab.newPrivate
tab.close
tab.reopen
tab.select
tab.selectIndex
tab.selectNext
tab.selectPrev
tab.move
tab.pin
tab.navigate
tab.reload
tab.back
tab.forward
tab.wait
tab.crashForTest
tabs.pressureForTest
window.probe
field.suggest
field.submit
page.text
page.screenshot
";

fn main() {
    if std::env::args().any(|a| a == "help" || a == "--help") {
        println!("{HELP}");
    }
}
