//! The app's half of the page tools (P3e): the save panel of Export as PDF… and Save Page As…
//! (`Effect::ChooseSavePath`), and the share picker (`Effect::Share`).
//!
//! - **Where to save.** The person picks the place in a save panel shown as a sheet, in the
//!   Downloads folder, with the suggested name and only the kind's extension
//!   (`emblem_sys_mac::panels::choose_save_path`); on OK the same command runs again with the
//!   chosen `path`, and the web engine writes the file. A cancel does nothing. **A test world shows
//!   no panel** (R9: a test run never asks the person anything): it saves to
//!   `<world folder>/saved/<name>`, making the folder, and never anywhere else (`test_world_path`
//!   refuses a name that is not a plain file name).
//! - **Share.** The picker for the address, anchored `INSET` points in from the page's top-right
//!   corner, under the toolbar (`share_point`, from the window's `layout::plan`), shown by
//!   `emblem_sys_mac::share::show`. **A test world shows nothing** and logs one line, as it does
//!   for `CopyText` (R9; never the address: it may be a private tab's, R4).
//!
//! Both run after the call that asked (a GPUI task), never inside it: a panel or a picker is
//! AppKit's, and the second command must not run inside the first's `settle`.

use std::path::{Path, PathBuf};

use emblem_engine::{Call, EngineError, Outcome, SaveKind};
use emblem_primitives::{SiteUrl, TabId};
use emblem_sys_mac::panels::PanelError;
use gpui::{AsyncApp, Context, WeakEntity};
use serde_json::{Value, json};

use crate::app::{Browser, with_weak_browser};
use crate::ui::layout::{self, Plan};
use crate::ui::notice::Notice;
use crate::wiring::log;

/// The folder under the world's that a test world's saves go to.
pub const SAVED: &str = "saved";

/// How far in from the page's top-right corner the share picker points (Search's 12 points).
pub const INSET: f32 = 12.0;

/// The command that writes a page as `kind`.
fn save_command(kind: SaveKind) -> &'static str {
    match kind {
        SaveKind::Pdf => "page.exportPdf",
        SaveKind::WebArchive => "page.savePage",
    }
}

/// What the person is told when a save could not start.
fn could_not(kind: SaveKind) -> &'static str {
    match kind {
        SaveKind::Pdf => "Couldn't export page",
        SaveKind::WebArchive => "Couldn't save page",
    }
}

/// Where a test world saves `name`: `<world>/saved/<name>`, the folder made. `name` must be a
/// plain file name (no `/`, not `.` or `..`, no NUL), so nothing lands outside `saved` (R9).
pub fn test_world_path(world: &Path, name: &str) -> Result<PathBuf, String> {
    let plain = !name.is_empty()
        && !name.contains('/')
        && !name.contains('\0')
        && name != "."
        && name != ".."
        && Path::new(name).file_name() == Some(std::ffi::OsStr::new(name));
    if !plain {
        return Err("the suggested name is not a plain file name".to_owned());
    }
    let folder = world.join(SAVED);
    std::fs::create_dir_all(&folder).map_err(|e| format!("cannot make the saved folder: {e}"))?;
    Ok(folder.join(name))
}

/// `Effect::ChooseSavePath`: asks the person where to save tab `tab`'s page as `kind`, offering
/// `name`, then runs the command again with the path (see the module docs).
pub fn choose_save_path(
    browser: &mut Browser,
    tab: TabId,
    kind: SaveKind,
    name: &str,
    cx: &mut Context<Browser>,
) {
    if browser.state().world_is_test {
        match test_world_path(browser.wk().profile_dir(), name) {
            Ok(path) => {
                log(&format!(
                    "{} (test world, no panel): {}/{name}",
                    save_command(kind),
                    SAVED
                ));
                save_later(tab, kind, path, cx);
            }
            Err(why) => {
                log(&format!("{}: {why}", save_command(kind)));
                browser.show_notice(Notice::problem(could_not(kind)), cx);
            }
        }
        return;
    }
    let weak = cx.entity().downgrade();
    let async_cx = cx.to_async();
    emblem_sys_mac::panels::choose_save_path(name, kind.extension(), None, move |chosen| {
        async_cx
            .spawn(async move |cx: &mut AsyncApp| {
                with_weak_browser(&weak, cx, |browser, cx| {
                    chosen_path(browser, tab, kind, chosen, cx)
                });
            })
            .detach();
    });
}

/// The panel closed: on a path, the save runs; on a cancel nothing happens.
fn chosen_path(
    browser: &mut Browser,
    tab: TabId,
    kind: SaveKind,
    chosen: Result<Option<PathBuf>, PanelError>,
    cx: &mut Context<Browser>,
) {
    match chosen {
        Ok(Some(path)) => save(browser, tab, kind, &path, cx),
        Ok(None) => {}
        Err(e) => {
            log(&format!("{}: the save panel: {e}", save_command(kind)));
            browser.show_notice(Notice::problem(could_not(kind)), cx);
        }
    }
}

/// Runs the save once the call that asked is over.
fn save_later(tab: TabId, kind: SaveKind, path: PathBuf, cx: &mut Context<Browser>) {
    cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
        with_weak_browser(&this, cx, |browser, cx| save(browser, tab, kind, &path, cx));
    })
    .detach();
}

/// `page.exportPdf` / `page.savePage` with `{id, path}`: the web engine writes the file. The
/// answer comes later (`Outcome::Pending`): the browser keeps its reply (`Browser::watch_save`) and
/// says "Saved <name>" or why not when it comes (`saved_notice`). A refusal now says why at once.
fn save(browser: &mut Browser, tab: TabId, kind: SaveKind, path: &Path, cx: &mut Context<Browser>) {
    let Some(text) = path.to_str() else {
        browser.show_notice(Notice::problem(could_not(kind)), cx);
        return;
    };
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_owned();
    let id = save_command(kind);
    match browser.run(id, json!({ "id": tab.0, "path": text }), Call::ui(), cx) {
        Ok(Outcome::Pending(reply)) => browser.watch_save(reply, kind, name, cx),
        Ok(Outcome::Ready(_)) => {}
        Err(e) => {
            log(&format!("{id}: {e}"));
            browser.show_notice(Notice::problem(could_not(kind)), cx);
        }
    }
}

/// What the person is told when save `kind` of file `name` has answered: "Saved <name>", or the
/// kind's "Couldn't …" (the reason is logged, never shown: it may hold more than the name).
pub fn saved_notice(kind: SaveKind, name: &str, answer: &Result<Value, EngineError>) -> Notice {
    match answer {
        Ok(_) => Notice::info(format!("Saved {name}")),
        Err(_) => Notice::problem(could_not(kind)),
    }
}

/// Where the share picker points, in window points from the top-left: `INSET` in from the page's
/// top-right corner. In Left mode the page is under the card's toolbar already; in Top mode the
/// window lays its strip and toolbar over the top of the page's rect, so the point is a traffic row
/// lower (`[decided-by-agent]`: the strip's own height is the window's, and a row is close enough
/// for a picker's arrow).
pub fn share_point(plan: &Plan, left: bool) -> (f32, f32) {
    let page = plan.page;
    let top = if left {
        page.y
    } else {
        page.y + layout::TRAFFIC_ROW_H
    };
    ((page.x + page.w - INSET).max(0.), top + INSET)
}

/// `Effect::Share`: shows the share picker for `url` (see the module docs).
pub fn share(browser: &mut Browser, url: &SiteUrl, cx: &mut Context<Browser>) {
    let state = browser.state();
    if state.world_is_test {
        log(&format!(
            "share (test world, no picker): an address of {} bytes",
            url.as_str().len()
        ));
        return;
    }
    let left = state.settings.tabs_position == emblem_blueprint::TabsPosition::Left;
    let folded = state.sidebar_folded;
    let sidebar_w =
        u16::try_from(state.settings.sidebar_width).map_or(layout::SIDEBAR_W, f32::from);
    let url = url.as_str().to_owned();
    cx.spawn(async move |_: WeakEntity<Browser>, cx: &mut AsyncApp| {
        let shown = cx.update(|cx| {
            let window = cx
                .active_window()
                .or_else(|| cx.windows().into_iter().next())?;
            window
                .update(cx, |_, window, _| {
                    let viewport = window.viewport_size();
                    let plan = layout::plan(layout::Input {
                        window: (f32::from(viewport.width), f32::from(viewport.height)),
                        left,
                        folded,
                        full_screen: emblem_sys_mac::is_full_screen(window),
                        sidebar_w,
                    });
                    let (x, y) = share_point(&plan, left);
                    let anchor =
                        emblem_sys_mac::share::screen_rect(window, x, y).unwrap_or_default();
                    emblem_sys_mac::share::show(&url, anchor)
                })
                .ok()
        });
        if shown != Some(true) {
            log("share: no window to show the picker in");
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_world_saves_into_its_saved_folder_and_nowhere_else() {
        let world = tempfile::tempdir().unwrap();
        let path = test_world_path(world.path(), "The Quiet Lighthouse.pdf").unwrap();
        assert_eq!(
            path,
            world.path().join("saved").join("The Quiet Lighthouse.pdf")
        );
        assert!(world.path().join("saved").is_dir());
        for bad in [
            "",
            ".",
            "..",
            "a/b.pdf",
            "../x.pdf",
            "/etc/x.pdf",
            "a\0.pdf",
        ] {
            assert!(test_world_path(world.path(), bad).is_err(), "{bad:?}");
        }
        // What `suggested_file_name` makes is always a plain name.
        let name = emblem_engine::cmds::suggested_file_name("a/../b: c", None, SaveKind::Pdf);
        assert!(test_world_path(world.path(), &name).is_ok(), "{name}");
    }

    #[test]
    fn a_save_that_answered_says_saved_and_its_name_or_couldnt_without_the_reason() {
        use crate::ui::notice::NoticeKind;
        use emblem_primitives::ErrorCode;
        let ok = Ok(json!({ "bytes": 19_194 }));
        let said = saved_notice(SaveKind::Pdf, "Lighthouse Notes.pdf", &ok);
        assert_eq!(said.text, "Saved Lighthouse Notes.pdf");
        assert_eq!(said.kind, NoticeKind::Info);
        let said = saved_notice(SaveKind::WebArchive, "a.webarchive", &ok);
        assert_eq!(said.text, "Saved a.webarchive");
        let failed = Err(EngineError::new(ErrorCode::Timeout, "/Users/x/secret.pdf"));
        let said = saved_notice(SaveKind::Pdf, "secret.pdf", &failed);
        assert_eq!(said.text, "Couldn't export page");
        assert_eq!(said.kind, NoticeKind::Problem);
        let said = saved_notice(SaveKind::WebArchive, "secret.webarchive", &failed);
        assert_eq!(said.text, "Couldn't save page");
    }

    #[test]
    fn the_share_picker_points_12_in_from_the_pages_top_right_corner() {
        let input = |left| layout::Input {
            window: (1200., 800.),
            left,
            folded: false,
            full_screen: false,
            sidebar_w: layout::SIDEBAR_W,
        };
        let plan = layout::plan(input(true));
        let (x, y) = share_point(&plan, true);
        assert_eq!(x, plan.page.x + plan.page.w - 12.);
        assert_eq!(y, plan.page.y + 12.);
        assert!(y > layout::TOOLBAR_H, "under the toolbar: {y}");
        let plan = layout::plan(input(false));
        let (x, y) = share_point(&plan, false);
        assert_eq!((x, y), (1200. - 12., layout::TRAFFIC_ROW_H + 12.));
    }

    #[test]
    fn the_save_commands_and_their_words() {
        assert_eq!(save_command(SaveKind::Pdf), "page.exportPdf");
        assert_eq!(save_command(SaveKind::WebArchive), "page.savePage");
        assert_eq!(could_not(SaveKind::Pdf), "Couldn't export page");
        assert_eq!(could_not(SaveKind::WebArchive), "Couldn't save page");
    }
}
