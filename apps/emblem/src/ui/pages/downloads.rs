//! The downloads page (`emblem://downloads`, ⇧⌘J): the list, newest first. Each row shows the
//! file's name, the site it came from, its size and its state, with the buttons its state allows
//! (`Row::buttons`): pause, resume, cancel, show in Finder, remove. **Clear list** removes the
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
}

/// The rows of `state`'s list, newest first.
pub fn rows(state: &BrowserState) -> Vec<Row> {
    state
        .downloads
        .newest_first()
        .into_iter()
        .map(|(id, d)| row(id, d))
        .collect()
}

fn row(id: DownloadId, d: &DownloadEntry) -> Row {
    let site = d
        .from
        .as_ref()
        .and_then(|u| popups::site_of(u).or_else(|| u.host_str().map(str::to_owned)))
        .unwrap_or_default();
    let state = match d.state {
        DownloadState::Running => "Downloading",
        DownloadState::Paused => "Paused",
        DownloadState::Finished => "Done",
        DownloadState::Failed { .. } => "Failed",
        DownloadState::Cancelled => "Cancelled",
    };
    let mut buttons = match d.state {
        DownloadState::Running => vec![("Pause", "download.pause"), ("Cancel", "download.cancel")],
        DownloadState::Paused => vec![("Resume", "download.resume"), ("Cancel", "download.cancel")],
        DownloadState::Failed { resumable: true } => vec![("Resume", "download.resume")],
        DownloadState::Finished => vec![("Show in Finder", "download.reveal")],
        DownloadState::Failed { resumable: false } | DownloadState::Cancelled => vec![],
    };
    buttons.push(("Remove", "download.remove"));
    Row {
        id,
        name: d.name.clone(),
        site,
        size: size_text(d),
        state,
        private: d.private,
        buttons,
    }
}

/// "3.1 MB of 10 MB" while it runs, "10 MB" when done, "" with nothing known.
pub fn size_text(d: &DownloadEntry) -> String {
    match (d.state, d.total) {
        (DownloadState::Finished, Some(total)) => bytes(total),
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
            emblem_sys_mac::trampoline::guard(|| run(&browser, command, id, cx));
        })
        .child(label)
        .into_any_element()
}

/// The page for `state`.
pub fn page(state: &BrowserState, theme: Theme, browser: &Entity<Browser>) -> AnyElement {
    let rows = rows(state);
    let any_over = rows
        .iter()
        .any(|r| r.buttons.iter().all(|(_, c)| *c != "download.cancel"));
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
                        ),
                )
                .child(buttons),
        );
    }
    div()
        .id("downloads-page")
        .size_full()
        .overflow_y_scroll()
        .bg(theme.page)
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
        }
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
        let rows = rows(&st);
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
        assert_eq!(rows[1].buttons[0], ("Show in Finder", "download.reveal"));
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
