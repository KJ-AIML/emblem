//! The downloads page (`emblem://downloads`, ⇧⌘J): the list, newest first. Each row shows the
//! file's name, the site it came from, its size and its state, with the buttons its state allows
//! (`Row::buttons`): pause, resume, cancel, show in Finder, remove. Pause is offered only for a
//! download whose server can send the rest later (`DownloadEntry::no_pause`): for any other a pause
//! would only end it. A failed row says why and what is left to do (`Row::note`). At most
//! `MAX_ROWS` (200) rows are
//! drawn, the newest, with a line that counts the rest. **Clear list** removes the
//! rows that are over; it never deletes a file. A private tab's download is marked "Private" and
//! is listed only while it runs or is paused (R4).
//!
//! While this page is on screen the engine reads the progress (`Effect::WatchDownloads`, which
//! the engine sends itself when the page is selected or left); the page only draws the state.
//! Every button is `Browser::ui`.

use emblem_domain::{BrowserState, DownloadEntry, DownloadState, popups};
use emblem_primitives::DownloadId;
use gpui::{AnyElement, App, Entity, FontWeight, MouseButton, div, prelude::*, px};
use serde_json::json;

use crate::app::{Browser, with_browser};
use crate::ui::theme::Theme;

/// What the page says with nothing to list.
pub const EMPTY: &str = "The files you download will be listed here.";

/// One row as the page draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: DownloadId,
    pub name: String,
    /// The registrable domain it came from, or the host; empty once the history was cleared.
    pub site: String,
    pub size: String,
    pub state: &'static str,
    pub private: bool,
    /// (label, command), in the order drawn.
    pub buttons: Vec<(&'static str, &'static str)>,
    /// A line under the row that says why it stopped and the way on (a failed or a held row).
    pub note: Option<&'static str>,
}

/// What a failed row whose resume data is kept says: why, and the way on (its Resume button).
pub const FAILED_RESUMABLE: &str =
    "It stopped before it was complete. Resume continues from where it stopped.";

/// What a failed row with no resume data says: why, and the way on. The server did not let it go
/// on from where it stopped (it sent no way to ask for the rest), so only a new download gets it.
pub const FAILED_FOR_GOOD: &str = "It stopped before it was complete and its server can't \
     continue it. To get the file, download it again from its page.";

/// What a held row says (`DownloadEntry::held`) when Windows can ask here: why, and what happens
/// without an answer.
pub const HELD: &str = "Windows doesn't recognise this program yet. Keep it only if you trust where \
     it came from. Without an answer, it is deleted when Emblem closes.";

/// What it says when Windows can't ask here and Microsoft Edge can.
pub const HELD_EDGE: &str = "Windows doesn't recognise this program yet, and its question can't be \
     shown here. Microsoft Edge can download it and ask you.";

/// What it says when neither can: a private download, or one with no address of its own.
pub const HELD_STUCK: &str = "Windows doesn't recognise this program yet, and its question can't be \
     shown here. The file is deleted when Emblem closes.";

/// The most rows drawn at once (the list holds up to `downloads::DOWNLOAD_CAP`); the rest are
/// counted, as on the bookmarks page.
pub const MAX_ROWS: usize = 200;

/// What the page lists: the newest `MAX_ROWS` rows of the state's list, and how many more there are.
pub struct Listing {
    pub rows: Vec<Row>,
    pub more: usize,
}

/// The rows of `state`'s list, newest first, at most `MAX_ROWS`, worded for macOS (`pc == false`)
/// or Windows (`pc == true`, parity `D-20`).
pub fn listing_for(state: &BrowserState, pc: bool) -> Listing {
    let all = state.downloads.newest_first();
    let more = all.len().saturating_sub(MAX_ROWS);
    Listing {
        rows: all
            .into_iter()
            .take(MAX_ROWS)
            .map(|(id, d)| row_for(id, d, state.asks_in(d).is_some(), pc))
            .collect(),
        more,
    }
}

/// The rows of `state`'s list, newest first, at most `MAX_ROWS`, worded for the current OS.
pub fn listing(state: &BrowserState) -> Listing {
    listing_for(state, crate::ui::os_copy::IS_WINDOWS)
}

/// The line under the rows when some are not shown.
fn more_text(more: usize) -> Option<String> {
    (more > 0).then(|| format!("{more} more are not shown."))
}

/// Is any row over (finished, failed or cancelled), shown or not: what **Clear list** removes?
fn has_rows_over(state: &BrowserState) -> bool {
    state.downloads.entries.values().any(|d| !d.state.is_live())
}

/// The row of `d`. `asks`: Windows can ask about a held file here (`BrowserState::asks_in`).
fn row_for(id: DownloadId, d: &DownloadEntry, asks: bool, pc: bool) -> Row {
    let site = d
        .from
        .as_ref()
        .and_then(|u| popups::site_of(u).or_else(|| u.host_str().map(str::to_owned)))
        .unwrap_or_default();
    let state = match d.state {
        DownloadState::Running if d.held.is_some() => "Held by Windows SmartScreen",
        DownloadState::Running => "Downloading",
        DownloadState::Paused => "Paused",
        DownloadState::Finished => "Done",
        DownloadState::Failed { .. } => "Failed",
        DownloadState::Cancelled => "Cancelled",
    };
    let mut buttons = match d.state {
        DownloadState::Running if d.held.is_some() => {
            let mut answers = vec![("Delete", "download.cancel")];
            if asks {
                answers.insert(0, ("Keep…", "download.keep"));
            } else if d.edge_address().is_some() {
                answers.insert(0, ("Open in Microsoft Edge", "download.openInEdge"));
            }
            answers
        }
        // No Pause for a download whose server cannot send the rest later: it would only end it.
        DownloadState::Running if d.no_pause => vec![("Cancel", "download.cancel")],
        DownloadState::Running => vec![("Pause", "download.pause"), ("Cancel", "download.cancel")],
        DownloadState::Paused => vec![("Resume", "download.resume"), ("Cancel", "download.cancel")],
        DownloadState::Failed { resumable: true } => vec![("Resume", "download.resume")],
        DownloadState::Finished => vec![(
            crate::ui::os_copy::for_pc(pc).reveal_download,
            "download.reveal",
        )],
        DownloadState::Failed { resumable: false } | DownloadState::Cancelled => vec![],
    };
    // A held row has its answers and no other button that would delete the file as well.
    if d.held.is_none() {
        buttons.push(("Remove", "download.remove"));
    }
    let note = match d.state {
        DownloadState::Running if d.held.is_some() => Some(if asks {
            HELD
        } else if d.edge_address().is_some() {
            HELD_EDGE
        } else {
            HELD_STUCK
        }),
        DownloadState::Failed { resumable: true } => Some(FAILED_RESUMABLE),
        DownloadState::Failed { resumable: false } => Some(FAILED_FOR_GOOD),
        _ => None,
    };
    Row {
        id,
        name: d.name.clone(),
        site,
        size: size_text(d),
        state,
        private: d.private,
        buttons,
        note,
    }
}

/// "3.1 MB of 10 MB" while it runs, "10 MB" when done, "" with nothing known.
pub fn size_text(d: &DownloadEntry) -> String {
    match (d.state, d.total) {
        (DownloadState::Finished, Some(total)) => bytes(total),
        (_, Some(total)) if d.held.is_some() => bytes(total),
        (_, Some(total)) => format!("{} of {}", bytes(d.done), bytes(total)),
        (_, None) if d.done > 0 => bytes(d.done),
        _ => String::new(),
    }
}

/// `n` bytes for a person: bytes, KB, MB, GB (powers of 1000, as the Finder counts), one decimal
/// past KB.
pub fn bytes(n: u64) -> String {
    const UNITS: [(u64, &str); 3] = [(1_000_000_000, "GB"), (1_000_000, "MB"), (1_000, "KB")];
    for (size, unit) in UNITS {
        if n >= size {
            let tenths = n / (size / 10);
            return format!("{}.{} {unit}", tenths / 10, tenths % 10);
        }
    }
    if n == 1 {
        "1 byte".to_owned()
    } else {
        format!("{n} bytes")
    }
}

fn run(browser: &Entity<Browser>, command: &'static str, id: Option<DownloadId>, cx: &mut App) {
    let params = id.map_or_else(|| json!({}), |id| json!({ "id": id.0 }));
    with_browser(browser, cx, |b, cx| b.ui(command, params, cx));
}

fn button(
    key: (&'static str, u64),
    label: &'static str,
    command: &'static str,
    id: Option<DownloadId>,
    theme: Theme,
    browser: &Entity<Browser>,
) -> AnyElement {
    let browser = browser.clone();
    div()
        .id(key)
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(5.))
        .border_1()
        .border_color(theme.rule)
        .text_size(px(12.))
        .hover(|s| s.bg(theme.tab_hover))
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            crate::platform::sys::trampoline::guard(|| run(&browser, command, id, cx));
        })
        .child(label)
        .into_any_element()
}

/// The page for `state`.
pub fn page(state: &BrowserState, theme: Theme, browser: &Entity<Browser>) -> AnyElement {
    let Listing { rows, more } = listing(state);
    let any_over = has_rows_over(state);
    let mut header = div()
        .flex()
        .items_center()
        .justify_between()
        .w_full()
        .pb(px(12.))
        .child(
            div()
                .text_size(px(22.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.ink)
                .child("Downloads"),
        );
    if any_over {
        header = header.child(button(
            ("download-clear", 0),
            "Clear list",
            "download.clear",
            None,
            theme,
            browser,
        ));
    }
    let mut list = div().flex().flex_col().w_full().gap(px(2.));
    if rows.is_empty() {
        list = list.child(
            div()
                .py(px(24.))
                .text_size(px(13.))
                .text_color(theme.ink_dim)
                .child(EMPTY),
        );
    }
    for r in rows {
        let mut detail = vec![r.state.to_owned()];
        if !r.size.is_empty() {
            detail.push(r.size.clone());
        }
        if !r.site.is_empty() {
            detail.push(r.site.clone());
        }
        if r.private {
            detail.push("Private".to_owned());
        }
        let mut buttons = div().flex().flex_none().gap(px(6.));
        for (n, (label, command)) in r.buttons.iter().enumerate() {
            let key =
                r.id.0
                    .saturating_mul(8)
                    .saturating_add(u64::try_from(n).unwrap_or(0));
            buttons = buttons.child(button(
                ("download-row", key),
                label,
                command,
                Some(r.id),
                theme,
                browser,
            ));
        }
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .py(px(8.))
                .border_b_1()
                .border_color(theme.rule)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.ink)
                                .truncate()
                                .child(r.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.ink_dim)
                                .truncate()
                                .child(detail.join(" · ")),
                        )
                        .children(r.note.map(|note| {
                            div().text_size(px(11.)).text_color(theme.warn).child(note)
                        })),
                )
                .child(buttons),
        );
    }
    if let Some(text) = more_text(more) {
        list = list.child(
            div()
                .py(px(12.))
                .text_size(px(12.))
                .text_color(theme.ink_dim)
                .child(text),
        );
    }
    div()
        .id("downloads-page")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .child(
            div()
                .flex()
                .flex_col()
                .w_full()
                .max_w(px(720.))
                .px(px(24.))
                .py(px(28.))
                .child(header)
                .child(list),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::{Millis, SiteUrl};

    fn row(id: DownloadId, d: &DownloadEntry) -> Row {
        row_for(id, d, true, crate::ui::os_copy::IS_WINDOWS)
    }

    fn entry(state: DownloadState) -> DownloadEntry {
        DownloadEntry {
            name: "report.pdf".to_owned(),
            from: SiteUrl::parse("https://files.example.co.uk/report.pdf").ok(),
            path: "/d/report.pdf".to_owned(),
            at: Millis(1),
            state,
            done: 1_500_000,
            total: Some(4_000_000),
            private: false,
            no_pause: false,
            held: None,
        }
    }

    /// F-2: the page draws at most 200 rows, the newest, and says how many more there are.
    #[test]
    fn at_most_so_many_rows_are_drawn_and_the_rest_are_counted() {
        let mut st = BrowserState::default();
        for n in 1..=250_u64 {
            let mut e = entry(DownloadState::Finished);
            e.at = Millis(n);
            st.downloads.entries.insert(DownloadId(n), e);
        }
        let l = listing(&st);
        assert_eq!(l.rows.len(), MAX_ROWS);
        assert_eq!(MAX_ROWS, 200);
        assert_eq!(l.more, 50);
        // The newest 200: 250 down to 51.
        assert_eq!(l.rows.first().map(|r| r.id.0), Some(250));
        assert_eq!(l.rows.last().map(|r| r.id.0), Some(51));
        assert_eq!(more_text(l.more).as_deref(), Some("50 more are not shown."));
        // Nothing over the cap: nothing said.
        let mut few = BrowserState::default();
        few.downloads
            .entries
            .insert(DownloadId(1), entry(DownloadState::Finished));
        let l = listing(&few);
        assert_eq!((l.rows.len(), l.more), (1, 0));
        assert_eq!(more_text(0), None);
        // Clear list is offered when any row, shown or not, is over.
        assert!(has_rows_over(&st));
        let mut running = BrowserState::default();
        running
            .downloads
            .entries
            .insert(DownloadId(1), entry(DownloadState::Running));
        assert!(!has_rows_over(&running));
    }

    #[test]
    fn rows_are_newest_first_with_their_buttons() {
        let mut st = BrowserState::default();
        let mut old = entry(DownloadState::Finished);
        old.at = Millis(1);
        let mut new = entry(DownloadState::Running);
        new.at = Millis(9);
        new.private = true;
        st.downloads.entries.insert(DownloadId(1), old);
        st.downloads.entries.insert(DownloadId(2), new);
        let rows = listing(&st).rows;
        assert_eq!(rows.iter().map(|r| r.id.0).collect::<Vec<_>>(), [2, 1]);
        assert_eq!(
            rows[0].buttons,
            [
                ("Pause", "download.pause"),
                ("Cancel", "download.cancel"),
                ("Remove", "download.remove")
            ]
        );
        assert!(rows[0].private);
        assert_eq!(rows[0].size, "1.5 MB of 4.0 MB");
        assert_eq!(
            rows[1].buttons[0],
            (
                crate::ui::os_copy::current().reveal_download,
                "download.reveal"
            )
        );
        assert_eq!(
            listing_for(&st, false).rows[1].buttons[0],
            ("Show in Finder", "download.reveal")
        );
        assert_eq!(
            listing_for(&st, true).rows[1].buttons[0],
            ("Show in Explorer", "download.reveal")
        );
        assert_eq!(rows[1].site, "example.co.uk");
        assert_eq!(rows[1].size, "4.0 MB");
    }

    #[test]
    fn every_state_offers_what_it_can_do() {
        let commands = |state| -> Vec<&str> {
            row(DownloadId(1), &entry(state))
                .buttons
                .into_iter()
                .map(|(_, c)| c)
                .collect()
        };
        assert_eq!(
            commands(DownloadState::Paused),
            ["download.resume", "download.cancel", "download.remove"]
        );
        assert_eq!(
            commands(DownloadState::Failed { resumable: true }),
            ["download.resume", "download.remove"]
        );
        assert_eq!(
            commands(DownloadState::Failed { resumable: false }),
            ["download.remove"]
        );
        assert_eq!(commands(DownloadState::Cancelled), ["download.remove"]);
    }

    /// #84: a program Windows does not recognise never looks like it still downloads, and always
    /// has a way on: Windows' own question, Microsoft Edge, or Delete.
    #[test]
    fn a_held_row_says_so_and_offers_what_works() {
        let mut d = entry(DownloadState::Running);
        d.held = Some(emblem_domain::downloads::Held { tab: None });
        d.done = 4_000_000;
        let labels = |r: &Row| r.buttons.iter().map(|(l, _)| *l).collect::<Vec<_>>();
        let asks = row_for(DownloadId(1), &d, true, true);
        assert_eq!(asks.state, "Held by Windows SmartScreen");
        assert_eq!(asks.size, "4.0 MB");
        assert_eq!(
            asks.buttons,
            [("Keep…", "download.keep"), ("Delete", "download.cancel")]
        );
        assert_eq!(asks.note, Some(HELD));
        let edge = row_for(DownloadId(1), &d, false, true);
        assert_eq!(labels(&edge), ["Open in Microsoft Edge", "Delete"]);
        assert_eq!(edge.note, Some(HELD_EDGE));
        // R4: Edge would keep a private address in its history.
        d.private = true;
        let private = row_for(DownloadId(1), &d, false, true);
        assert_eq!(labels(&private), ["Delete"]);
        assert_eq!(private.note, Some(HELD_STUCK));
    }

    /// QA 0.1.0 (downloads 1): Pause is offered only for a download whose server can send the rest
    /// later; a failed row always says why it stopped and what is left to do.
    #[test]
    fn pause_only_when_it_can_resume_and_a_failed_row_says_why() {
        let mut cannot = entry(DownloadState::Running);
        cannot.no_pause = true;
        let commands: Vec<&str> = row(DownloadId(1), &cannot)
            .buttons
            .into_iter()
            .map(|(_, c)| c)
            .collect();
        assert_eq!(commands, ["download.cancel", "download.remove"]);
        assert_eq!(row(DownloadId(1), &cannot).note, None);
        let can = row(DownloadId(1), &entry(DownloadState::Running));
        assert_eq!(can.buttons[0], ("Pause", "download.pause"));

        let failed = row(
            DownloadId(1),
            &entry(DownloadState::Failed { resumable: false }),
        );
        assert_eq!(failed.state, "Failed");
        assert_eq!(failed.note, Some(FAILED_FOR_GOOD));
        assert!(FAILED_FOR_GOOD.contains("download it again"));
        let interrupted = row(
            DownloadId(1),
            &entry(DownloadState::Failed { resumable: true }),
        );
        assert_eq!(interrupted.note, Some(FAILED_RESUMABLE));
        assert_eq!(interrupted.buttons[0], ("Resume", "download.resume"));
        for state in [
            DownloadState::Running,
            DownloadState::Paused,
            DownloadState::Finished,
            DownloadState::Cancelled,
        ] {
            assert_eq!(row(DownloadId(1), &entry(state)).note, None, "{state:?}");
        }
    }

    #[test]
    fn sizes_read_like_the_finder() {
        assert_eq!(bytes(0), "0 bytes");
        assert_eq!(bytes(1), "1 byte");
        assert_eq!(bytes(999), "999 bytes");
        assert_eq!(bytes(1_000), "1.0 KB");
        assert_eq!(bytes(25_600), "25.6 KB");
        assert_eq!(bytes(3_100_000_000), "3.1 GB");
        let mut d = entry(DownloadState::Running);
        d.total = None;
        assert_eq!(size_text(&d), "1.5 MB");
        d.done = 0;
        assert_eq!(size_text(&d), "");
    }

    #[test]
    fn a_forgotten_origin_shows_no_site() {
        let mut d = entry(DownloadState::Finished);
        d.from = None;
        assert_eq!(row(DownloadId(1), &d).site, "");
    }
}
