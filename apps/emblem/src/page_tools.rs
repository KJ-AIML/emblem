//! The app's half of the page tools (P3e): the save panel of Export as PDF… and Save Page As…
//! (`Effect::ChooseSavePath`: a sheet in the Downloads folder, then the same command with the
//! chosen `path`; a test world skips the panel and saves to `<world folder>/saved/<name>`, R9),
//! and the share picker (`Effect::Share`: `emblem_sys_mac::share::show` near the page card's
//! top-right corner; a test world shows nothing and logs, as `CopyText`).
//!
//! Stream A of P3e builds these; the skeleton only logs that they are not built yet.

use emblem_engine::SaveKind;
use emblem_primitives::{SiteUrl, TabId};
use gpui::Context;

use crate::app::Browser;
use crate::wiring::log;

/// `Effect::ChooseSavePath`: asks the person where to save tab `tab`'s page as `kind`, offering
/// `name`, then runs the command again with the path.
pub fn choose_save_path(
    browser: &mut Browser,
    tab: TabId,
    kind: SaveKind,
    name: &str,
    cx: &mut Context<Browser>,
) {
    let _ = (browser, tab, name, cx);
    log(&format!(
        "save the page as .{}: not built yet",
        kind.extension()
    ));
}

/// `Effect::Share`: shows the share picker for `url`.
pub fn share(browser: &mut Browser, url: &SiteUrl, cx: &mut Context<Browser>) {
    let _ = (browser, url, cx);
    log("share: not built yet");
}
