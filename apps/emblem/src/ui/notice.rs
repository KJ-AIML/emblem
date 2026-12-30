//! The notice bar: one line under the address field that says what a command the person ran did
//! when nothing else on screen shows it ("Bookmarked", "Can't bookmark this page: ...", what an
//! import found), and, at launch, that saved data could not be read. It is the one place such
//! words go, so later tasks (settings, downloads) reuse it.
//!
//! - `Notice {text, kind, hold}` is what the bar shows; `Browser` keeps at most one showing and one
//!   waiting (`Board`: what a command the window ran says replaces what shows, `show`; what is only
//!   offered, `offer`, such as "aren't being saved", waits for a free bar), draws it (`bar`) and takes it down after
//!   `hold` (5 seconds, 15 for what is said at launch) or when the person presses its **×**
//!   (`Browser::dismiss_notice`). The timer is one GPUI timer that exists only while a notice is
//!   showing, so an idle browser still wakes for nothing.
//! - What a UI command's answer says is a pure function of the command id and what it returned
//!   (`for_result`): a success that deserves a word (`bookmark.add`, `bookmark.import`) and every
//!   error, by `ErrorCode` (`generic`), with a few commands whose own messages are short reasons
//!   written for a person (`bookmark.*`, `settings.set`: see `emblem_engine::cmds`) put in their
//!   own sentence.
//!   Only commands the window ran get one (`Browser::ui`): never an internal, script or timer
//!   command. Two queries that run on every keystroke (`field.suggest`, `history.search`) never
//!   say anything.
//! - When a record is dropped because its kind is read-only, `withheld` says "Changes to your
//!   <bookmarks/tabs/settings> aren't being saved this session." once per kind per run (`AppHost`
//!   signals it, `Browser` shows it), and it wins over the command's own notice for that call: a
//!   "Bookmarked" must not be shown over a write that was dropped.
//! - At launch, `startup` words what could not be read (the saved tabs, settings, bookmarks or hidden
//!   items: their kind is read-only for the run, so nothing of them is saved) and what was repaired
//!   or set aside (the bookmarks and the hidden items' rows, with a copy of the original kept).
//! - Picture in picture (`pip.toggle`, ⇧⌘P): "No playing video on this page.", "Couldn't start picture
//!   in picture." and the two refusals (this macOS, this page) are fixed sentences chosen by the engine's
//!   fixed answer; nothing of a page's or a message's text is ever shown. `float_on_leave`'s own
//!   requests never say anything (the engine does not answer anyone for them).
//! - Downloads (`for_download`): a download that starts, finishes or fails says so ("Downloading
//!   <name>. See Downloads.", "Downloaded <name>.", "Couldn't download <name>."), with the file's
//!   name only (`download_name`: sanitised and cut, never its address or folder). The start takes
//!   the bar (it answers the person's click); the end is offered, so it waits for a notice that
//!   shows. A private tab's download says the same, and nothing of it is written or logged (R4).
//! - Hiding things (`curtain.pick`, ⇧⌘H): `PICKING` goes up when a pick starts and stays while it
//!   runs (`picking`, held for the pick's whole minute) and goes down when the pick ends
//!   (`Browser::reap_pick`); the pick's answer says "Hidden" or why it could not hide that
//!   (`for_result` with the engine's own short reasons, never anything of the page).
//! - A page that cannot be loaded (a wrong address, a name that does not resolve, a server that
//!   refuses or does not answer, no network): `load_failed` says it in one fixed sentence per
//!   reason with the address's host only, while that tab is selected (`FailureNotice`: a background
//!   tab's failure is said when the person selects it, and the notice goes as soon as a page comes,
//!   another load starts or another tab is selected).

use std::collections::BTreeSet;
use std::time::Duration;

use emblem_domain::{LoadFailed, LoadFailure};
use emblem_engine::EngineError;
use emblem_primitives::{ErrorCode, SiteUrl, TabId};
use emblem_store::{BookmarksOutcome, CurtainLoad};
use gpui::{AnyElement, Entity, MouseButton, div, prelude::*, px};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::pages::bookmarks::import_note;
use crate::ui::space_forms::{profiles_full, spaces_full};
use crate::ui::theme::Theme;
use crate::wiring::RecordKind;

/// How long a notice stays.
pub const HOLD: Duration = Duration::from_secs(5);

/// How long what is said at launch stays: it is easy to miss while the window comes up, and it
/// says that nothing of this session will be saved.
pub const STARTUP_HOLD: Duration = Duration::from_secs(15);

/// Is it good news or bad?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Problem,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub kind: NoticeKind,
    /// How long it stays up.
    pub hold: Duration,
}

impl Notice {
    pub fn info(text: impl Into<String>) -> Notice {
        Notice {
            text: text.into(),
            kind: NoticeKind::Info,
            hold: HOLD,
        }
    }

    pub fn problem(text: impl Into<String>) -> Notice {
        Notice {
            text: text.into(),
            kind: NoticeKind::Problem,
            hold: HOLD,
        }
    }

    /// The same notice, held for `hold`.
    pub fn held_for(mut self, hold: Duration) -> Notice {
        self.hold = hold;
        self
    }
}

/// What reading mode says when it cannot read the page (no article, too large, a page error, a
/// timeout): in the notice bar, not a dialog.
pub const READER_UNAVAILABLE: &str = "Reading mode is not available on this page";

/// What is said when a reader address (`emblem://reader?tab=N`) is typed or opened: a reader comes
/// from its page.
pub const READER_BY_ADDRESS: &str = "A reading page opens from its page: press \u{21e7}\u{2318}R.";

/// What is said while the person chooses an element to hide (`curtain.pick`).
pub const PICKING: &str = "Click what you want to hide. Esc cancels.";

/// What is said when something was hidden.
pub const HIDDEN: &str = "Hidden. \u{21e7}\u{2318}U shows what you have hidden.";

/// What is said when the bookmark card removed its bookmark: the card closes, and on a page nothing
/// else shows it.
pub const BOOKMARK_REMOVED: &str = "Bookmark removed";

/// What is said when ⇧⌘P finds no playing video on the page.
pub const PIP_NO_VIDEO: &str = "No playing video on this page.";

/// What is said when Duplicate Tab or a Copy item finds no web page in the tab (a blank tab, an
/// Emblem page, a reading view).
pub const NO_WEB_PAGE: &str = "This tab has no web page to copy.";
/// Rename Tab… refused: the tab has no web page (an internal page, a blank tab).
pub const NO_WEB_PAGE_TO_RENAME: &str = "This tab has no web page to rename.";
/// Mute Tab refused: the tab has no web page.
pub const NO_WEB_PAGE_TO_MUTE: &str = "This tab has no web page to mute.";
/// Mute Tab refused: the system's web engine lost, or never had, what it takes (#6).
pub const MUTE_MISSING: &str = "Mute Tab isn't available with this version of macOS.";
pub const MUTE_MISSING_PC: &str = "Mute Tab isn't available with this version of WebView2.";

/// What is said when Paste and Go finds no text on the clipboard.
pub const PASTE_EMPTY: &str = "The clipboard has no address or search to open.";

/// What is said when the clipboard holds more than one line.
pub const PASTE_MANY_LINES: &str =
    "The clipboard has more than one line. Paste and Go opens one address or one search.";

/// What is said when Paste and Go leaves the page alone because a text field of it has the keyboard.
pub const PASTE_TYPING: &str =
    "Paste and Go did nothing: a text field on the page has the keyboard.";

/// What is said when Paste and Go could not ask the page whether a text field has the keyboard.
pub const PASTE_UNASKED: &str = "Paste and Go did nothing: the page could not be asked.";

/// What is said when the clipboard's text is longer than any address.
pub const PASTE_TOO_LONG: &str = "The clipboard's text is too long to open.";

/// What is said when Close Other Tabs finds none to close.
pub const NO_OTHER_TAB: &str = "There is no other tab to close.";

/// What is said when the page refused to float its video, or did not answer.
pub const PIP_FAILED: &str = "Couldn't start picture in picture.";

/// What is said when this macOS cannot float a video at all.
pub const PIP_NO_MACOS: &str = "Picture in picture is not available on this version of macOS.";

/// What is said when the tab is no page that could have a video (a blank tab, an internal page, a
/// reading page, a page with nothing loaded).
pub const PIP_NO_PAGE: &str = "Picture in picture is not available on this page.";

/// What is said after Check for Updates found nothing new.
pub const UPDATE_UP_TO_DATE: &str = "Emblem is up to date.";

/// What is said when a newer Emblem exists but needs a newer macOS.
pub const UPDATE_NEEDS_MACOS: &str = "A newer version of Emblem needs a newer macOS.";

/// What is said while an update downloads by itself (`auto_update`).
pub const UPDATE_DOWNLOADING: &str = "Downloading the update\u{2026}";

/// The notice after `update.checkNow` or `update.install` answered `report` (a `UpdateReport`'s
/// JSON): fixed sentences, and the version only as the signed feed wrote it (digits and dots).
fn update_notice_for(report: &Value, pc: bool) -> Option<Notice> {
    let version = report
        .get("version")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.'));
    match (report.get("state").and_then(Value::as_str), version) {
        (Some("upToDate"), _) => Some(Notice::info(UPDATE_UP_TO_DATE)),
        // Where nothing can be installed (the app's folder is not writable) the person is not sent to
        // an Install button that is not there.
        (Some("offer"), Some(v))
            if report.get("canInstall").and_then(Value::as_bool) == Some(false) =>
        {
            Some(Notice::info(format!(
                "Version {v} is ready, but Emblem can't update itself here."
            )))
        }
        (Some("offer"), Some(v)) => Some(Notice::info(format!(
            "Version {v} is ready. Open Settings to install it."
        ))),
        (Some("needsNewerMacOs"), _) => {
            Some(Notice::info(crate::ui::os_copy::for_pc(pc).update_needs_os))
        }
        (Some("downloading"), _) => Some(Notice::info(UPDATE_DOWNLOADING)),
        (Some("staged"), Some(v)) => Some(Notice::info(format!(
            "Version {v} will be installed the next time you open Emblem."
        ))),
        _ => None,
    }
}

fn update_notice(report: &Value) -> Option<Notice> {
    update_notice_for(report, crate::ui::os_copy::IS_WINDOWS)
}

/// What the person is told, once, when a check that nobody asked for (the daily timer's) finds a newer
/// build: the build it is about, and the notice. `None` when the state is not an offer, when this build
/// was already told (`announced`), when updates download by themselves (`auto_update`: the download has
/// its own notice) and when the version the feed wrote is not digits and dots. The sentences are
/// `update_notice`'s, so a check from the menu and this one say the same words.
pub fn update_found(
    rt: &emblem_domain::update::UpdateRuntime,
    auto_update: bool,
    announced: Option<u32>,
) -> Option<(u32, Notice)> {
    let emblem_domain::update::UpdateState::Offer(offer) = &rt.state else {
        return None;
    };
    if auto_update || announced == Some(offer.build) {
        return None;
    }
    let said = update_notice(&json!({
        "state": "offer",
        "version": offer.version,
        "canInstall": rt.apply_here,
    }))?;
    Some((offer.build, said))
}

/// The most characters of a file name a download notice shows; a longer name keeps its start and its
/// end (the extension) around an ellipsis.
pub const DOWNLOAD_NAME_CHARS: usize = 60;

/// How many of `DOWNLOAD_NAME_CHARS` a cut name keeps from its end.
const DOWNLOAD_NAME_TAIL: usize = 16;

/// A download's file name as a notice shows it: what `downloads::sanitize` keeps (the part after the
/// last `/` or `\`, no control or bidi characters), with the other invisible characters (zero-width,
/// line and paragraph separators, a soft hyphen) dropped and any other blank turned into a space,
/// at most `DOWNLOAD_NAME_CHARS`. Never an address or a folder: only the name is given to it.
pub fn download_name(name: &str) -> String {
    let clean: String = emblem_domain::downloads::sanitize(name)
        .chars()
        .filter(|c| {
            !matches!(
                c,
                '\u{00ad}'
                    | '\u{180e}'
                    | '\u{200b}'..='\u{200d}'
                    | '\u{2028}'..='\u{2029}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{feff}'
            )
        })
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let count = clean.chars().count();
    if count <= DOWNLOAD_NAME_CHARS {
        return clean;
    }
    let head: String = clean
        .chars()
        .take(DOWNLOAD_NAME_CHARS - DOWNLOAD_NAME_TAIL - 1)
        .collect();
    let tail: String = clean
        .chars()
        .skip(count.saturating_sub(DOWNLOAD_NAME_TAIL))
        .collect();
    format!("{}\u{2026}{tail}", head.trim_end())
}

/// What the notice bar says about a download web event (QA 0.1.0, downloads 2), from the row
/// before the engine took the event (`before`) and after (`after`): fixed sentences around the
/// file's name (`download_name`), one notice per event and only for a real change.
/// - It started (it was not listed and now is): "Downloading <name>. See Downloads."
/// - The web engine holds its file (it was not held and now is): "Windows SmartScreen holds
///   <name>. Keep or delete it in Downloads."; its question could not be shown: "Windows can't ask
///   about <name> here. See Downloads."
/// - It finished (it ran or was paused): "Downloaded <name>."
/// - It failed (it ran, and the engine took the failure: the row is failed, or gone for a private
///   one): "Couldn't download <name>.", or, when it was paused (the pause kept no resume data),
///   "Couldn't pause <name>: the server doesn't allow it."
///
/// A private tab's download says the same (a notice is never written or logged, R4). A failure
/// the engine itself caused (a cancel, the pause that kept its data) says nothing.
pub fn for_download(
    event: &emblem_engine::WebEvent,
    before: Option<&emblem_domain::DownloadEntry>,
    after: Option<&emblem_domain::DownloadEntry>,
) -> Option<Notice> {
    use emblem_domain::DownloadState;
    use emblem_engine::WebEvent;
    match event {
        WebEvent::DownloadStarted { .. } if before.is_none() => {
            let name = download_name(&after?.name);
            Some(Notice::info(format!("Downloading {name}. See Downloads.")))
        }
        WebEvent::DownloadHeld { .. } => {
            let (was, now) = (before?.held, after?.held?);
            let name = download_name(&after?.name);
            match was {
                None => Some(Notice::problem(format!(
                    "Windows SmartScreen holds {name}. Keep or delete it in Downloads."
                ))),
                // The person pressed Keep, and the question did not show.
                Some(was) if was.tab.is_some() && now.tab.is_none() => Some(Notice::problem(
                    format!("Windows can't ask about {name} here. See Downloads."),
                )),
                Some(_) => None,
            }
        }
        WebEvent::DownloadFinished { .. } => {
            let was = before.filter(|d| d.state.is_live())?;
            let finished = after.is_none_or(|d| d.state == DownloadState::Finished);
            finished.then(|| Notice::info(format!("Downloaded {}.", download_name(&was.name))))
        }
        WebEvent::DownloadFailed { .. } => {
            let was = before.filter(|d| d.state.is_live())?;
            let failed = match after {
                Some(d) => matches!(d.state, DownloadState::Failed { .. }),
                // R4: a private row goes when it is over.
                None => was.private,
            };
            if !failed {
                return None;
            }
            let name = download_name(&was.name);
            Some(Notice::problem(if was.state == DownloadState::Paused {
                format!("Couldn't pause {name}: the server doesn't allow it.")
            } else {
                format!("Couldn't download {name}.")
            }))
        }
        _ => None,
    }
}

/// The notice of a pick that is running: held for the pick's whole minute; the browser takes it
/// down when the pick ends.
pub fn picking() -> Notice {
    Notice::info(PICKING).held_for(Duration::from_secs(60))
}

/// What `profile.new` says (`ErrorCode::Unavailable`) when the profiles are at their limit
/// (`emblem_engine::cmds::MAX_PROFILES`): the test `the_limits_are_told_with_their_numbers` makes
/// the real engine say it, so a rewording there fails here.
const PROFILE_CAP_MESSAGE: &str = "there are at most 16 profiles";

/// The commands that run on every keystroke and say nothing, whatever they return.
const QUIET: [&str; 2] = ["field.suggest", "history.search"];

/// What is said while `data.clear` runs, when all of it is gone, and when it may not be (a store that
/// could not be had, or no answer in time).
pub const CLEARING: &str = "Clearing browsing data\u{2026}";
pub const CLEARED: &str = "Browsing data cleared.";
pub const NOT_CLEARED: &str = "Some browsing data may still be there. Try clearing it again.";

/// What a command that failed says, from its `ErrorCode` alone: no word of the engine's message,
/// which is for developers.
pub fn generic(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::BadParams => "That did not work.",
        ErrorCode::NotFound => "That is no longer there.",
        ErrorCode::Unavailable => "That is not possible right now.",
        ErrorCode::SurfaceDenied | ErrorCode::GestureRequired | ErrorCode::Locked => {
            "That is not allowed here."
        }
        ErrorCode::Store => "Emblem could not save that.",
        ErrorCode::WebEngine => "The page could not do that.",
        ErrorCode::Timeout => "That took too long.",
        ErrorCode::Internal => "Something went wrong inside Emblem.",
        ErrorCode::EgressDenied => "Emblem blocked that connection.",
        ErrorCode::Busy => "Emblem is busy. Try again in a moment.",
    }
}

/// `message` as the end of a sentence: no final full stop (the sentence adds its own).
fn reason(message: &str) -> &str {
    message.trim().trim_end_matches('.')
}

/// `error_text` worded for macOS (`pc == false`) or Windows (`pc == true`, parity `D-20`, `B-01`).
pub fn error_text_for(command: &str, code: ErrorCode, message: &str, pc: bool) -> Option<String> {
    let copy = crate::ui::os_copy::for_pc(pc);
    if QUIET.contains(&command) {
        return None;
    }
    if command == "curtain.pick" {
        return match code {
            // The page moved on, or went, before the person chose: they are elsewhere already.
            ErrorCode::NotFound => None,
            ErrorCode::WebEngine => {
                Some("Emblem could not pick an element on this page.".to_owned())
            }
            ErrorCode::Unavailable if message == emblem_engine::cmds::NO_SHEETS_MESSAGE => {
                Some(copy.curtain_no_os.to_owned())
            }
            // The engine's reasons are fixed sentences about the request, never the page's words.
            _ => Some(format!("Can't hide that: {}.", reason(message))),
        };
    }
    if command == "pip.toggle" {
        return match code {
            // The page moved on, or went, before it answered: the person is elsewhere already.
            ErrorCode::NotFound => None,
            // A page that did not answer in time, or crashed, or a web engine that refused.
            ErrorCode::Timeout | ErrorCode::WebEngine => Some(PIP_FAILED.to_owned()),
            // The engine's refusals are two fixed sentences; the words are ours, never the
            // message's (nothing of it is echoed).
            ErrorCode::Unavailable if message == emblem_engine::cmds::NO_PIP_MESSAGE => {
                Some(copy.pip_no_os.to_owned())
            }
            ErrorCode::Unavailable => Some(PIP_NO_PAGE.to_owned()),
            _ => Some(generic(code).to_owned()),
        };
    }
    // The updater's words are fixed sentences (`UpdateFailure::sentence`, the engine's "no update to
    // install"): one that is not known is never shown, the generic line is.
    if command.starts_with("update.") {
        let known = emblem_domain::update::UpdateFailure::from_sentence(message).is_some()
            || message == emblem_engine::cmds::NO_UPDATE_MESSAGE;
        return Some(if known {
            message.to_owned()
        } else {
            generic(code).to_owned()
        });
    }
    if command == "data.clear" && matches!(code, ErrorCode::WebEngine | ErrorCode::Timeout) {
        return Some(NOT_CLEARED.to_owned());
    }
    if command == "reader.toggle" {
        return match code {
            // The page moved on, or went, before it answered: the person is elsewhere already.
            ErrorCode::NotFound => None,
            ErrorCode::Unavailable if message == emblem_engine::cmds::NO_READER_MESSAGE => {
                Some(copy.reader_not_on_os.to_owned())
            }
            _ => Some(READER_UNAVAILABLE.to_owned()),
        };
    }
    // An `emblem:` address typed in the field that is none of Emblem's pages (QA F-E): nothing was
    // opened or searched for; the person is told so, the name as the engine made it safe.
    if command == "field.submit"
        && code == ErrorCode::NotFound
        && let Some(said) = no_such_page(message)
    {
        return Some(said);
    }
    // A reader address typed in the field, or sent to a tab (`cmds::internal::page_of`).
    if matches!(command, "field.submit" | "tab.new" | "tab.navigate")
        && code == ErrorCode::Unavailable
        && message.starts_with("reader:")
    {
        return Some(copy.reader_by_address.to_owned());
    }
    // A profile switch (or a new profile, or deleting the current one) while a private tab is open:
    // the engine's one fixed sentence, which is ours to show (no word of a page is in it).
    if code == ErrorCode::Unavailable
        && matches!(command, "profile.new" | "profile.switch" | "profile.delete")
        && message == emblem_engine::cmds::CLOSE_PRIVATE_FIRST
    {
        return Some(emblem_engine::cmds::CLOSE_PRIVATE_FIRST.to_owned());
    }
    // The two fixed limits (P5 review M2). A 33rd space is refused as `Busy` (nothing else makes a
    // space refuse that way), a 17th profile as `Unavailable` with the engine's own sentence; both
    // are told as what they are, with the number, and never as "busy" or "not possible right
    // now" (retrying never works). The card that asked stays open (the foot) and the `+` is gone.
    if command == "space.new" && code == ErrorCode::Busy {
        return Some(spaces_full());
    }
    if command == "profile.new" && code == ErrorCode::Unavailable && message == PROFILE_CAP_MESSAGE
    {
        return Some(profiles_full());
    }
    // The Tabs menu's commands refuse with one fixed sentence each.
    if code == ErrorCode::Unavailable {
        match command {
            "tab.duplicate" | "tab.copyAddress" | "tab.copyCleanLink" | "tab.copyMarkdownLink" => {
                return Some(NO_WEB_PAGE.to_owned());
            }
            "tab.rename" => return Some(NO_WEB_PAGE_TO_RENAME.to_owned()),
            "tab.mute" if message == emblem_engine::cmds::CANNOT_MUTE => {
                let missing = if pc { MUTE_MISSING_PC } else { MUTE_MISSING };
                return Some(missing.to_owned());
            }
            "tab.mute" => return Some(NO_WEB_PAGE_TO_MUTE.to_owned()),
            "tab.closeOthers" => return Some(NO_OTHER_TAB.to_owned()),
            _ => {}
        }
    }
    Some(match command {
        // The bookmark commands' messages are short reasons written for a person.
        "bookmark.add" => format!("Can't bookmark this page: {}.", reason(message)),
        "bookmark.export" => format!("Can't export your bookmarks: {}.", reason(message)),
        id if id.starts_with("bookmark.") && id != "bookmark.import" => {
            format!("Can't change your bookmarks: {}.", reason(message))
        }
        // `settings.set`'s messages are short reasons written for a person too.
        "settings.set" => format!("Can't change that setting: {}.", reason(message)),
        // A list that moved: the item the person pressed Remove on is not there any more.
        "curtain.remove" if code == ErrorCode::NotFound => "That is already gone.".to_owned(),
        _ => generic(code).to_owned(),
    })
}

/// What is said for `emblem://` typed with no page name after it.
pub const NO_PAGE_NAME: &str = "Type a page name after emblem://, like emblem://history.";

/// The longest page name told back, in characters: `interpret`'s cap and its ellipsis.
const SHOWN_PAGE_NAME_CHARS: usize = emblem_domain::MAX_PAGE_NAME_CHARS + 1;

/// What `field.submit` says for `emblem:` text that is none of Emblem's pages: its message is
/// `cmds::NO_SUCH_PAGE`, `: ` and the name (`None` for any other message). The name is filtered
/// again here (letters, digits, `-`, `_`, `.`, the cut's ellipsis; capped), so the sentence
/// holds nothing else whatever the message carried.
pub fn no_such_page(message: &str) -> Option<String> {
    let name = message
        .strip_prefix(emblem_engine::cmds::NO_SUCH_PAGE)?
        .strip_prefix(": ")?;
    let name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '\u{2026}'))
        .take(SHOWN_PAGE_NAME_CHARS)
        .collect();
    Some(if name.is_empty() {
        NO_PAGE_NAME.to_owned()
    } else {
        format!("There is no Emblem page called {name}.")
    })
}

/// What is said when a deleted profile's folder could not be removed.
pub const FILES_NOT_REMOVED: &str =
    "Profile files could not be removed. Emblem will try again at the next launch.";

/// What is said when a tab was moved to the space called `name`.
pub fn moved_to(name: &str) -> String {
    format!("Moved to {name}")
}

/// What the person is told of an answer to a command the window ran (see the module docs); `None`
/// when there is nothing to say (most successes).
pub fn for_result(command: &str, result: &Result<Value, EngineError>) -> Option<Notice> {
    for_result_for(command, result, crate::ui::os_copy::IS_WINDOWS)
}

/// `for_result` worded for macOS (`pc == false`) or Windows (`pc == true`, parity `D-20`, `B-01`).
pub fn for_result_for(
    command: &str,
    result: &Result<Value, EngineError>,
    pc: bool,
) -> Option<Notice> {
    let copy = crate::ui::os_copy::for_pc(pc);
    match (command, result) {
        ("bookmark.add", Ok(answer)) => Some(Notice::info(
            if answer.get("created").and_then(Value::as_bool) == Some(false) {
                "Already bookmarked"
            } else {
                "Bookmarked"
            },
        )),
        ("bookmark.import", result) => Some(match result {
            Ok(_) => Notice::info(import_note(result)),
            Err(_) => Notice::problem(import_note(result)),
        }),
        ("curtain.pick", Ok(answer)) => (answer.get("outcome").and_then(Value::as_str)
            == Some("hidden"))
        .then(|| Notice::info(copy.curtain_hidden)),
        // Picture in picture: only the words above, chosen by the engine's own fixed answer.
        ("tab.closeOthers", Ok(answer)) => {
            let count = |key: &str| answer.get(key).and_then(Value::as_u64).unwrap_or(0);
            let (closed, lost) = (count("closed"), count("lost"));
            (lost > 0).then(|| {
                Notice::info(format!(
                    "Closed {closed} tabs. {lost} of them can't be brought back with Reopen Closed Tab."
                ))
            })
        }
        // A tab moved to another space (the Tabs menu's Move Tab to Space): the person stays where
        // they are, so the move is told. The space's name is the engine's own answer.
        ("tab.moveToSpace", Ok(answer)) => answer
            .get("name")
            .and_then(Value::as_str)
            .map(|name| Notice::info(moved_to(name))),
        // A deleted profile's folder that could not be removed (P5 review L3: privacy, the person
        // must know the files are still there; the engine tries again at the next launch). Said
        // before "Downloads stopped": one line fits the bar, and this is the one that matters.
        ("profile.delete", Ok(answer))
            if answer.get("filesNotRemoved").and_then(Value::as_bool) == Some(true) =>
        {
            Some(Notice::info(FILES_NOT_REMOVED))
        }
        // Leaving a profile cancels the downloads it had running; the engine counts them in its
        // answer (and leaves the field out at none), the line is the engine's own.
        ("profile.switch" | "profile.new" | "profile.delete", Ok(answer)) => answer
            .get("downloadsStopped")
            .and_then(Value::as_u64)
            .filter(|stopped| *stopped > 0)
            .map(|_| Notice::info(emblem_engine::cmds::DOWNLOADS_STOPPED)),
        ("tab.copyAddress", Ok(_)) => Some(Notice::info("Address copied")),
        ("tab.copyCleanLink", Ok(_)) => Some(Notice::info("Clean link copied")),
        ("tab.copyMarkdownLink", Ok(_)) => Some(Notice::info("Link copied")),
        ("data.clear", Ok(_)) => Some(Notice::info(CLEARED)),
        ("tab.stopSound", Ok(_)) => Some(Notice::info("Paused")),
        ("update.checkNow" | "update.install", Ok(report)) => update_notice_for(report, pc),
        ("pip.toggle", Ok(answer)) => match answer.get("outcome").and_then(Value::as_str) {
            Some("none") => Some(Notice::info(PIP_NO_VIDEO)),
            Some("denied" | "error") => Some(Notice::problem(PIP_FAILED)),
            _ => None,
        },
        (_, Ok(_)) => None,
        (_, Err(e)) => error_text_for(command, e.code, &e.message, pc).map(Notice::problem),
    }
}

/// What is said when a record is dropped for the first time in a run: `kinds` are the read-only
/// kinds it was the first of. `None` for none.
pub fn withheld(kinds: &[RecordKind]) -> Option<Notice> {
    let mut sorted = kinds.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let words: Vec<&str> = sorted.into_iter().map(kind_word).collect();
    (!words.is_empty()).then(|| {
        Notice::problem(format!(
            "Changes to your {} aren't being saved this session.",
            list(&words)
        ))
        .held_for(STARTUP_HOLD)
    })
}

/// What a kind of saved record is called to a person.
fn kind_word(kind: RecordKind) -> &'static str {
    match kind {
        RecordKind::Session => "tabs",
        RecordKind::Settings => "settings",
        RecordKind::Bookmarks => "bookmarks",
        RecordKind::Curtain => "hidden items",
        RecordKind::Spaces => "spaces",
        RecordKind::Profiles => "profiles",
        RecordKind::VaultNever => "never-save sites",
    }
}

/// The notice bar's state: the notice showing, and one that waits for the bar. Pure, so what the
/// bar does when two notices come in one turn is unit tested; `Browser` holds one and starts a
/// timer for each notice that goes up (`Browser::show_notice`).
///
/// A notice a person's own action brings (`show`) takes the bar. One that only repeats, less
/// precisely, what is already said (`offer`, the "changes aren't being saved" notice) never takes
/// it from a notice that is showing: it waits and goes up when that one is down.
#[derive(Debug, Default)]
pub struct Board {
    showing: Option<Notice>,
    waiting: Option<Notice>,
    /// Which notice is showing, so a timer that fires late takes down nothing newer.
    serial: u64,
}

/// What `Board::take_down` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Down {
    /// There was nothing to take down (no notice, or a timer that is out of date).
    Nothing,
    /// The notice is gone and the bar is free.
    Cleared,
    /// The notice is gone and the one that waited is up (`Board::serial` is its serial).
    Next,
}

impl Board {
    pub fn showing(&self) -> Option<&Notice> {
        self.showing.as_ref()
    }

    /// The notice that waits for the bar (tests look at it; the browser only needs it to go up).
    #[cfg(test)]
    pub fn waiting(&self) -> Option<&Notice> {
        self.waiting.as_ref()
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }

    /// Puts `notice` up in place of any showing one (a waiting one stays waiting). The new
    /// notice's serial.
    pub fn show(&mut self, notice: Notice) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.showing = Some(notice);
        self.serial
    }

    /// `notice` goes up if the bar is free, and waits if it is not. `Some(serial)` when it went
    /// up now. A newer waiting notice takes the place of an older one.
    pub fn offer(&mut self, notice: Notice) -> Option<u64> {
        if self.showing.is_some() {
            self.waiting = Some(notice);
            return None;
        }
        Some(self.show(notice))
    }

    /// The notice `serial` is over (its time ran out; `None` is the person's **×**, whatever
    /// shows). The one that waited, if any, goes up.
    pub fn take_down(&mut self, serial: Option<u64>) -> Down {
        if serial.is_some_and(|s| s != self.serial) || self.showing.take().is_none() {
            return Down::Nothing;
        }
        match self.waiting.take() {
            Some(next) => {
                self.show(next);
                Down::Next
            }
            None => Down::Cleared,
        }
    }

    /// What a call that dropped records for the first time says (`withheld`): offered, so it
    /// never replaces a notice that is showing. `Some(serial)` when it went up now.
    pub fn after_call(&mut self, first: &[RecordKind]) -> Option<u64> {
        withheld(first).and_then(|notice| self.offer(notice))
    }

    /// What a command the window ran says: its own notice, `own`, takes the bar. Except a success
    /// ("Bookmarked") for a call that dropped records (`dropped`, every kind it dropped): that
    /// change was not kept, so it is not said. A free bar says that instead; one that is showing
    /// something keeps it. `Some(serial)` when a notice went up.
    pub fn after_ui(&mut self, own: Option<Notice>, dropped: &[RecordKind]) -> Option<u64> {
        let own = own?;
        if own.kind == NoticeKind::Info && !dropped.is_empty() {
            let why = withheld(dropped)?;
            return self.showing.is_none().then(|| self.show(why));
        }
        Some(self.show(own))
    }
}

/// Which kinds of saved record the launch notice (`startup`) already says will not be saved: every
/// read-only kind. The host counts them as told, so the notice for a dropped record
/// (`withheld`) is for a kind the launch notice did not cover.
pub fn announced(read_only: &BTreeSet<RecordKind>) -> BTreeSet<RecordKind> {
    read_only.clone()
}

/// "tabs", "tabs and settings", "tabs, settings and bookmarks".
pub(crate) fn list(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// What is said at launch about the saved tabs, settings and bookmarks: the kinds that could not be
/// read (read-only for the run), and what the bookmarks' reader did. `None` when everything read as
/// it was. (The app says it with `startup_with_curtain`, which adds the hidden items.)
#[cfg(test)]
pub fn startup(read_only: &BTreeSet<RecordKind>, bookmarks: BookmarksOutcome) -> Option<Notice> {
    let parts = startup_parts(read_only, bookmarks);
    (!parts.is_empty()).then(|| Notice::problem(parts.join(" ")).held_for(STARTUP_HOLD))
}

/// `startup`, and what the hidden items' reader did too: rows set aside, or mended (a copy of the
/// original kept). Said only when the table was read at all.
pub fn startup_with_curtain(
    read_only: &BTreeSet<RecordKind>,
    bookmarks: BookmarksOutcome,
    curtain: &CurtainLoad,
) -> Option<Notice> {
    let mut parts = startup_parts(read_only, bookmarks);
    if !read_only.contains(&RecordKind::Curtain) {
        match (curtain.set_aside, curtain.repaired) {
            (0, 0) => {}
            (0, _) => parts.push(
                "Some hidden items were repaired. A copy of the original was kept.".to_owned(),
            ),
            (_, _) => parts.push(
                "Some of your hidden items couldn't be read, so Emblem started without them. A \
                 copy was kept."
                    .to_owned(),
            ),
        }
    }
    (!parts.is_empty()).then(|| Notice::problem(parts.join(" ")).held_for(STARTUP_HOLD))
}

/// `startup` with a sentence in front when a profile could not be opened and the browser is in
/// another one (`name` is the profile's name): at launch it is Personal, after a switch it is where
/// the person was. `startup` is what is said of the file that was opened, if anything.
pub fn with_profile_fallback(startup: Option<Notice>, name: Option<&str>) -> Option<Notice> {
    let Some(name) = name else {
        return startup;
    };
    let sentence = format!("Couldn't open the profile {name}, so Emblem stayed in another one.");
    Some(match startup {
        Some(mut notice) => {
            notice.text = format!("{sentence} {}", notice.text);
            notice
        }
        None => Notice::problem(sentence).held_for(STARTUP_HOLD),
    })
}

fn startup_parts(read_only: &BTreeSet<RecordKind>, bookmarks: BookmarksOutcome) -> Vec<String> {
    // `RecordKind` is ordered tabs, settings, bookmarks, hidden items: the order the sentence lists
    // them in.
    let words: Vec<&str> = read_only.iter().copied().map(kind_word).collect();
    let mut parts = Vec::new();
    if !words.is_empty() {
        parts.push(format!(
            "Your saved {} couldn't be read. Changes this session won't be saved.",
            list(&words)
        ));
    }
    // Only when the bookmarks were read: a store error says nothing of what was in them.
    if !read_only.contains(&RecordKind::Bookmarks) {
        match bookmarks {
            BookmarksOutcome::Clean => {}
            BookmarksOutcome::Repaired => parts
                .push("Some bookmarks were repaired. A copy of the original was kept.".to_owned()),
            BookmarksOutcome::SetAside => parts.push(
                "Your saved bookmarks couldn't be read, so Emblem started without them. A copy \
                 of the file was kept."
                    .to_owned(),
            ),
        }
    }
    parts
}

/// How long a failed load's notice stays: longer than a command's, since the page under it still
/// shows what it showed before and nothing else says the load failed. It goes sooner when the
/// failure no longer stands (`FailureNotice`).
pub const FAILED_LOAD_HOLD: Duration = Duration::from_secs(10);

/// What is said when the selected tab's page could not be loaded: a fixed sentence for each
/// reason, with the HOST of the address only (never its path, query, port or `user:pass@`), and
/// nothing of WebKit's or the page's own words.
pub fn load_failed(url: Option<&SiteUrl>, why: LoadFailure) -> Notice {
    let host = url.and_then(SiteUrl::host_str).filter(|h| !h.is_empty());
    let text = match (why, host) {
        (LoadFailure::Other, Some(host)) => format!("Couldn't load the page from {host}."),
        (LoadFailure::Other, None) => "Couldn't load the page.".to_owned(),
        (why, host) => {
            let host = host.unwrap_or("the site");
            let reason = match why {
                LoadFailure::NotFound => "no server has that name",
                LoadFailure::Refused => "the server refused the connection",
                LoadFailure::TimedOut => "the server took too long to answer",
                LoadFailure::Offline => "you are not connected to the internet",
                LoadFailure::Other => "the page could not be loaded",
            };
            format!("Can't reach {host}: {reason}.")
        }
    };
    Notice::problem(text).held_for(FAILED_LOAD_HOLD)
}

/// The failed load the bar says (`Browser::settle`, after every call and web event): the selected
/// tab's (`BrowserState::selected_load_failure`), put up once when it is new or the person selects
/// a tab whose load failed, and taken down as soon as it no longer stands (the page came after
/// all, the person asked for another address or a reload, or selected another tab), so a stale
/// notice never says a page failed once it has loaded. Pure, with the `Board`, so it is unit
/// tested.
#[derive(Debug, Default)]
pub struct FailureNotice {
    /// The failure said (its tab and `LoadFailed::serial`), and the serial of its notice on the
    /// board.
    said: Option<((TabId, u64), u64)>,
}

impl FailureNotice {
    /// Follows `now`, the selected tab's failure. `Some(serial)` when a notice went up (the
    /// failure's, or one that waited for the bar after it went down) and needs its timer.
    pub fn follow(&mut self, board: &mut Board, now: Option<(TabId, &LoadFailed)>) -> Option<u64> {
        let key = now.map(|(tab, failed)| (tab, failed.serial));
        let mut up = None;
        if let Some((said, serial)) = self.said
            && Some(said) != key
        {
            self.said = None;
            // Only its own notice: one that replaced it since stays.
            if board.take_down(Some(serial)) == Down::Next {
                up = Some(board.serial());
            }
        }
        if let (Some((tab, failed)), None) = (now, self.said) {
            let serial = board.show(load_failed(failed.url.as_ref(), failed.why));
            self.said = Some(((tab, failed.serial), serial));
            up = Some(serial);
        }
        up
    }
}

/// The bar for `notice`: its words, and **×**.
pub fn bar(notice: &Notice, theme: Theme, browser: &Entity<Browser>) -> AnyElement {
    let browser = browser.clone();
    div()
        .id("notice")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(px(30.))
        .px(px(10.))
        .bg(theme.bar)
        .border_b_1()
        .border_color(theme.rule)
        .text_size(px(12.))
        .text_color(match notice.kind {
            NoticeKind::Info => theme.ink,
            NoticeKind::Problem => theme.warn,
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(notice.text.clone()),
        )
        .child(
            div()
                .id("notice-dismiss")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(20.))
                .rounded(px(5.))
                .text_color(theme.ink_dim)
                .hover(|s| s.bg(theme.tab_hover))
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    crate::platform::sys::trampoline::guard(|| {
                        with_browser(&browser, cx, |b, cx| b.dismiss_notice(cx));
                    });
                })
                .child("\u{00d7}"),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error_text(command: &str, code: ErrorCode, message: &str) -> Option<String> {
        error_text_for(command, code, message, crate::ui::os_copy::IS_WINDOWS)
    }
    use serde_json::json;

    mod downloads {
        use super::*;
        use emblem_domain::{DownloadEntry, DownloadState};
        use emblem_engine::WebEvent;
        use emblem_primitives::{DownloadId, Millis, SiteUrl, TabId};

        fn row(name: &str, state: DownloadState, private: bool) -> DownloadEntry {
            DownloadEntry {
                name: name.to_owned(),
                from: SiteUrl::parse("https://u:secret@files.example/dir/a.bin?token=xyz").ok(),
                path: "/Users/someone/Downloads/a.bin".to_owned(),
                at: Millis(1),
                state,
                done: 0,
                total: None,
                private,
                no_pause: false,
                held: None,
            }
        }

        fn started() -> WebEvent {
            WebEvent::DownloadStarted {
                tab: TabId(1),
                id: DownloadId(1),
                url: SiteUrl::parse("https://files.example/a.bin").ok(),
                name: "a.bin".to_owned(),
                path: "/Users/someone/Downloads/a.bin".to_owned(),
                no_pause: false,
            }
        }

        const FINISHED: WebEvent = WebEvent::DownloadFinished { id: DownloadId(1) };

        fn failed(resumable: bool) -> WebEvent {
            WebEvent::DownloadFailed {
                id: DownloadId(1),
                resumable,
            }
        }

        fn text(n: Option<Notice>) -> Option<(String, NoticeKind)> {
            n.map(|n| (n.text, n.kind))
        }

        /// QA 0.1.0 (downloads 2): a download that starts, finishes or fails says so, once, with its
        /// file name; the start and the end are good news, a failure is a problem.
        #[test]
        fn a_download_says_when_it_starts_finishes_or_fails() {
            use DownloadState::{Cancelled, Failed, Finished, Paused, Running};
            let running = row("report.pdf", Running, false);
            assert_eq!(
                text(for_download(&started(), None, Some(&running))),
                Some((
                    "Downloading report.pdf. See Downloads.".to_owned(),
                    NoticeKind::Info
                ))
            );
            // Held by the web engine (#84): said once.
            let mut held = running.clone();
            held.held = Some(emblem_domain::downloads::Held {
                tab: Some(TabId(1)),
            });
            let hold = WebEvent::DownloadHeld {
                id: DownloadId(1),
                tab: Some(TabId(1)),
            };
            assert_eq!(
                text(for_download(&hold, Some(&running), Some(&held))),
                Some((
                    "Windows SmartScreen holds report.pdf. Keep or delete it in Downloads."
                        .to_owned(),
                    NoticeKind::Problem
                ))
            );
            assert_eq!(for_download(&hold, Some(&held), Some(&held)), None);
            // Its question could not be shown.
            let mut silent = held.clone();
            silent.held = Some(emblem_domain::downloads::Held { tab: None });
            assert_eq!(
                text(for_download(&hold, Some(&held), Some(&silent))),
                Some((
                    "Windows can't ask about report.pdf here. See Downloads.".to_owned(),
                    NoticeKind::Problem
                ))
            );
            // A second start of a row already listed (a resumed download): nothing.
            assert_eq!(
                for_download(&started(), Some(&running), Some(&running)),
                None
            );
            let done = row("report.pdf", Finished, false);
            assert_eq!(
                text(for_download(&FINISHED, Some(&running), Some(&done))),
                Some(("Downloaded report.pdf.".to_owned(), NoticeKind::Info))
            );
            let gone = row("report.pdf", Failed { resumable: false }, false);
            assert_eq!(
                text(for_download(&failed(false), Some(&running), Some(&gone))),
                Some((
                    "Couldn't download report.pdf.".to_owned(),
                    NoticeKind::Problem
                ))
            );
            let kept = row("report.pdf", Failed { resumable: true }, false);
            assert_eq!(
                text(for_download(&failed(true), Some(&running), Some(&kept))),
                Some((
                    "Couldn't download report.pdf.".to_owned(),
                    NoticeKind::Problem
                ))
            );
            // A pause that kept no resume data: the reason, not a mystery failure.
            let paused = row("report.pdf", Paused, false);
            assert_eq!(
                text(for_download(&failed(false), Some(&paused), Some(&gone))),
                Some((
                    "Couldn't pause report.pdf: the server doesn't allow it.".to_owned(),
                    NoticeKind::Problem
                ))
            );
            // What the engine itself caused says nothing: the pause's own report (the row stays
            // paused), a cancel's, a row that is not there, or one that is over already.
            assert_eq!(
                for_download(&failed(true), Some(&paused), Some(&paused)),
                None
            );
            let cancelled = row("report.pdf", Cancelled, false);
            assert_eq!(
                for_download(&failed(false), Some(&cancelled), Some(&cancelled)),
                None
            );
            assert_eq!(for_download(&failed(false), None, None), None);
            assert_eq!(for_download(&FINISHED, Some(&done), Some(&done)), None);
            // Progress never says anything.
            let progress = WebEvent::DownloadProgress {
                id: DownloadId(1),
                done: 5,
                total: None,
            };
            assert_eq!(
                for_download(&progress, Some(&running), Some(&running)),
                None
            );
        }

        /// R4: a private tab's download says the same, even after its row went (a private row is
        /// listed only while it runs); a private row that went for another reason says nothing.
        #[test]
        fn a_private_download_says_the_same() {
            let running = row("p.bin", DownloadState::Running, true);
            assert_eq!(
                text(for_download(&started(), None, Some(&running))).map(|t| t.0),
                Some("Downloading p.bin. See Downloads.".to_owned())
            );
            assert_eq!(
                text(for_download(&FINISHED, Some(&running), None)).map(|t| t.0),
                Some("Downloaded p.bin.".to_owned())
            );
            assert_eq!(
                text(for_download(&failed(false), Some(&running), None)).map(|t| t.0),
                Some("Couldn't download p.bin.".to_owned())
            );
            let normal = row("n.bin", DownloadState::Running, false);
            assert_eq!(for_download(&failed(false), Some(&normal), None), None);
        }

        /// The name is the file's name only, sanitised and cut: never the address, the folder, a
        /// control or bidi character, or a line break, whatever the server called it.
        #[test]
        fn a_hostile_name_is_cleaned_and_cut() {
            let hostile = format!(
                "../../etc/\u{202e}gpj.exe\u{0}\u{7}\n\r\u{2028}\u{200b}evil\u{feff}{}.zip",
                "x".repeat(500)
            );
            let shown = download_name(&hostile);
            assert!(shown.chars().count() <= DOWNLOAD_NAME_CHARS, "{shown}");
            assert!(shown.starts_with("gpj.exeevil"), "{shown}");
            assert!(shown.ends_with("xxx.zip"), "the extension stays: {shown}");
            assert!(shown.contains('\u{2026}'), "{shown}");
            for bad in [
                '/', '\\', '\u{202e}', '\u{0}', '\u{7}', '\n', '\r', '\u{2028}', '\u{200b}',
                '\u{feff}',
            ] {
                assert!(!shown.contains(bad), "{bad:?} in {shown:?}");
            }
            // A Windows path, a tab (dropped), another blank (a space), and a name that is nothing.
            assert_eq!(download_name("C:\\Users\\a\\b.txt"), "b.txt");
            assert_eq!(download_name("a\tb.txt"), "ab.txt");
            assert_eq!(download_name("a\u{a0}b\u{3000}c.txt"), "a b c.txt");
            assert_eq!(
                download_name("../.."),
                emblem_domain::downloads::FALLBACK_NAME
            );
            // Thai and emoji are kept and cut on a character, not a byte.
            let wide = format!("{}.zip", "ไทย🎉".repeat(30));
            let shown = download_name(&wide);
            assert_eq!(shown.chars().count(), DOWNLOAD_NAME_CHARS);
            assert!(shown.starts_with("ไทย🎉"));
            assert!(shown.ends_with(".zip"));
            // Short names are as they are.
            assert_eq!(download_name("report.pdf"), "report.pdf");

            // And the notice holds that name and nothing of the row's address or path.
            let mut r = row(&hostile, DownloadState::Running, false);
            r.from = SiteUrl::parse("https://u:secret@files.example/dir/a.bin?token=xyz").ok();
            let said = for_download(&started(), None, Some(&r)).map(|n| n.text);
            let said = said.unwrap_or_default();
            assert_eq!(
                said,
                format!("Downloading {}. See Downloads.", download_name(&hostile))
            );
            for leak in [
                "files.example",
                "secret",
                "token",
                "/Users",
                "Downloads/",
                "\n",
            ] {
                assert!(!said.contains(leak), "{leak} in {said}");
            }
        }
    }

    fn failed(code: ErrorCode) -> Result<Value, EngineError> {
        Err(EngineError::new(code, "for developers"))
    }

    #[test]
    fn a_profile_switch_refused_for_a_private_tab_says_so_in_the_engines_one_sentence() {
        let refused = |command: &str, message: &str| {
            for_result(
                command,
                &Err(EngineError::new(ErrorCode::Unavailable, message)),
            )
        };
        for command in ["profile.switch", "profile.new", "profile.delete"] {
            let said = refused(command, emblem_engine::cmds::CLOSE_PRIVATE_FIRST).unwrap();
            assert_eq!(said.text, "Close private tabs first", "{command}");
            assert_eq!(said.kind, NoticeKind::Problem);
        }
        // Any other words, from a command that is not one of those, are never echoed.
        assert_eq!(
            refused("profile.switch", "for developers").unwrap().text,
            generic(ErrorCode::Unavailable)
        );
        assert_eq!(
            refused("tab.close", emblem_engine::cmds::CLOSE_PRIVATE_FIRST)
                .unwrap()
                .text,
            generic(ErrorCode::Unavailable)
        );
    }

    #[test]
    fn a_profile_that_could_not_be_opened_is_named_before_what_else_the_launch_says() {
        assert_eq!(with_profile_fallback(None, None), None);
        let lone = with_profile_fallback(None, Some("Work")).unwrap();
        assert_eq!(
            lone.text,
            "Couldn't open the profile Work, so Emblem stayed in another one."
        );
        assert_eq!(lone.kind, NoticeKind::Problem);
        let read_only = BTreeSet::from([RecordKind::Session]);
        let startup = startup(&read_only, BookmarksOutcome::Clean);
        let both = with_profile_fallback(startup.clone(), Some("Work")).unwrap();
        assert!(both.text.starts_with("Couldn't open the profile Work"));
        assert!(both.text.ends_with(&startup.unwrap().text));
    }

    #[test]
    fn the_new_kinds_have_words() {
        let said = withheld(&[RecordKind::Profiles, RecordKind::Spaces]).unwrap();
        assert!(
            said.text.contains("spaces") && said.text.contains("profiles"),
            "{}",
            said.text
        );
    }

    #[test]
    fn reading_mode_that_cannot_read_the_page_says_so() {
        // No article, too large, a page error and a timeout are all "not available".
        for code in [
            ErrorCode::Unavailable,
            ErrorCode::WebEngine,
            ErrorCode::Timeout,
        ] {
            let said = for_result("reader.toggle", &failed(code)).unwrap();
            assert_eq!(said.text, READER_UNAVAILABLE, "{code:?}");
            assert_eq!(said.kind, NoticeKind::Problem);
        }
        assert_eq!(
            READER_UNAVAILABLE,
            "Reading mode is not available on this page"
        );
        // A page that moved on or went before it answered: the person is elsewhere already, and
        // a notice about the page they left would be noise. A reader opened or closed is shown.
        assert_eq!(
            for_result("reader.toggle", &failed(ErrorCode::NotFound)),
            None
        );
        assert_eq!(for_result("reader.toggle", &Ok(json!({ "id": 3 }))), None);
    }

    #[test]
    fn picture_in_picture_speaks_in_five_fixed_sentences_and_never_in_a_pages_words() {
        let text = |r: &Result<Value, EngineError>| for_result("pip.toggle", r).map(|n| n.text);
        let outcome = |word: &str| Ok(json!({ "outcome": word }));
        // Started and stopped are seen on screen: no word.
        assert_eq!(text(&outcome("started")), None);
        assert_eq!(text(&outcome("stopped")), None);
        // No playing video is a fact; denied and error are the same sentence.
        let none = for_result("pip.toggle", &outcome("none")).unwrap();
        assert_eq!(none.text, "No playing video on this page.");
        assert_eq!(none.kind, NoticeKind::Info);
        assert_eq!(none.text, PIP_NO_VIDEO);
        for word in ["denied", "error"] {
            let said = for_result("pip.toggle", &outcome(word)).unwrap();
            assert_eq!(said.text, "Couldn't start picture in picture.", "{word}");
            assert_eq!(said.kind, NoticeKind::Problem);
            assert_eq!(said.text, PIP_FAILED);
        }
        // A word that is not one of the five says nothing (it cannot come from the engine).
        assert_eq!(text(&outcome("maybe")), None);
        assert_eq!(text(&Ok(json!({}))), None);
        // A page that moved on, or a tab that went, before it answered: the person is elsewhere.
        assert_eq!(text(&failed(ErrorCode::NotFound)), None);
        // A page that did not answer, or crashed, or a web engine that refused: it did not start.
        for code in [ErrorCode::Timeout, ErrorCode::WebEngine] {
            assert_eq!(text(&failed(code)).as_deref(), Some(PIP_FAILED), "{code:?}");
        }
        // A refusal: the capability's sentence for the engine's own words, the page's for the rest.
        let no_pip = Err(EngineError::new(
            ErrorCode::Unavailable,
            emblem_engine::cmds::NO_PIP_MESSAGE,
        ));
        assert_eq!(
            for_result_for("pip.toggle", &no_pip, false)
                .map(|n| n.text)
                .as_deref(),
            Some("Picture in picture is not available on this version of macOS.")
        );
        assert_eq!(
            for_result_for("pip.toggle", &no_pip, true)
                .map(|n| n.text)
                .as_deref(),
            Some("Picture in picture is not available on this version of Windows.")
        );
        assert_eq!(
            text(&no_pip).as_deref(),
            Some(crate::ui::os_copy::current().pip_no_os)
        );
        let no_page = text(&Err(EngineError::new(
            ErrorCode::Unavailable,
            emblem_engine::cmds::NO_VIDEO_PAGE,
        )));
        assert_eq!(
            no_page.as_deref(),
            Some("Picture in picture is not available on this page.")
        );
        // Nothing the message says is repeated: a hostile text in it is not on screen.
        for hostile in [
            "<script>alert(1)</script>",
            "Picture in picture is not available on this version of macOS and your files are gone",
            "\u{202e}evil",
        ] {
            let said = text(&Err(EngineError::new(ErrorCode::Unavailable, hostile))).unwrap();
            assert!(!said.contains(hostile) && said == PIP_NO_PAGE, "{said}");
            for code in [
                ErrorCode::WebEngine,
                ErrorCode::Timeout,
                ErrorCode::Internal,
            ] {
                let said = text(&Err(EngineError::new(code, hostile))).unwrap();
                assert!(!said.contains("evil") && !said.contains("script"), "{said}");
            }
        }
        // Any other failure is the generic words.
        assert_eq!(
            text(&failed(ErrorCode::Internal)).as_deref(),
            Some(generic(ErrorCode::Internal))
        );
    }

    /// What the window says of a press that ended the way the real engine ended it.
    #[test]
    fn a_press_says_what_the_real_engine_answered() {
        use emblem_domain::BrowserState;
        use emblem_engine::{Call, Engine, Outcome, PipAnswer, Registry, WebEvent, cmds};
        use emblem_primitives::SiteUrl;
        use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
        use std::sync::Arc;

        let engine_with = |state: BrowserState| {
            Engine::new(
                Registry::build(cmds::all()).unwrap(),
                state,
                Arc::new(FakeClock::new(0)),
            )
        };
        let (mut web, mut host) = (FakeWeb::new(), FakeHost::new());
        let mut engine = engine_with(BrowserState::default());
        let ui = |engine: &mut Engine, web: &mut FakeWeb, host: &mut FakeHost, id, params| {
            engine.execute(id, params, Call::ui(), web, host)
        };
        let opened = ui(
            &mut engine,
            &mut web,
            &mut host,
            "tab.new",
            json!({ "url": "https://a.example/" }),
        )
        .unwrap();
        let Outcome::Ready(opened) = opened else {
            panic!("tab.new is ready");
        };
        let tab = opened["id"].as_u64().unwrap();
        let reply_of = |host: &FakeHost, reply| {
            host.replies
                .iter()
                .find(|(r, _)| *r == reply)
                .map(|(_, v)| v.clone())
        };
        let press = |engine: &mut Engine, web: &mut FakeWeb, host: &mut FakeHost| {
            let Ok(Outcome::Pending(reply)) =
                ui(engine, web, host, "pip.toggle", json!({ "id": tab }))
            else {
                panic!("a press is pending");
            };
            reply
        };

        // Each of the five words, as the engine answers it.
        for (answer, want) in [
            (PipAnswer::Started, None),
            (PipAnswer::Stopped, None),
            (PipAnswer::NoVideo, Some(PIP_NO_VIDEO)),
            (PipAnswer::Denied, Some(PIP_FAILED)),
            (PipAnswer::Error, Some(PIP_FAILED)),
        ] {
            let reply = press(&mut engine, &mut web, &mut host);
            engine
                .on_web_event(WebEvent::PipResult { reply, answer }, &mut web, &mut host)
                .unwrap();
            let got = reply_of(&host, reply).expect("the press was answered");
            assert_eq!(
                for_result("pip.toggle", &got).map(|n| n.text).as_deref(),
                want,
                "{answer:?}"
            );
        }
        // The page navigates during a press, and the tab closes during another: no word.
        let reply = press(&mut engine, &mut web, &mut host);
        engine
            .on_web_event(
                WebEvent::Committed {
                    tab: emblem_primitives::TabId(tab),
                    url: SiteUrl::parse("https://b.example/").unwrap(),
                },
                &mut web,
                &mut host,
            )
            .unwrap();
        let got = reply_of(&host, reply).expect("the press was answered");
        assert!(got.is_err());
        assert_eq!(for_result("pip.toggle", &got), None, "{got:?}");
        let reply = press(&mut engine, &mut web, &mut host);
        ui(
            &mut engine,
            &mut web,
            &mut host,
            "tab.close",
            json!({ "id": tab }),
        )
        .unwrap();
        let got = reply_of(&host, reply).expect("the press was answered");
        assert_eq!(for_result("pip.toggle", &got), None, "{got:?}");
        // A timeout says it did not start. (A new engine numbers its replies from 1 again, so the
        // host is new too.)
        let mut engine = engine_with(BrowserState::default());
        let mut host = FakeHost::new();
        let opened = ui(
            &mut engine,
            &mut web,
            &mut host,
            "tab.new",
            json!({ "url": "https://a.example/" }),
        )
        .unwrap();
        let Outcome::Ready(opened) = opened else {
            panic!("tab.new is ready");
        };
        let tab = opened["id"].as_u64().unwrap();
        let Ok(Outcome::Pending(reply)) = ui(
            &mut engine,
            &mut web,
            &mut host,
            "pip.toggle",
            json!({ "id": tab }),
        ) else {
            panic!("a press is pending");
        };
        engine
            .on_web_event(WebEvent::TimerFired { reply }, &mut web, &mut host)
            .unwrap();
        let got = reply_of(&host, reply).expect("the press was answered");
        assert_eq!(
            for_result("pip.toggle", &got).map(|n| n.text).as_deref(),
            Some(PIP_FAILED)
        );

        // A refusal speaks, in the sentences above: no way to float at all, and a page with no video.
        let mut engine = engine_with(BrowserState {
            pip_missing: true,
            ..BrowserState::default()
        });
        ui(
            &mut engine,
            &mut web,
            &mut host,
            "tab.new",
            json!({ "url": "https://a.example/" }),
        )
        .unwrap();
        let refused = ui(&mut engine, &mut web, &mut host, "pip.toggle", json!({})).unwrap_err();
        let refused_err = Err(refused);
        let said = for_result("pip.toggle", &refused_err).unwrap();
        assert_eq!(said.kind, NoticeKind::Problem);
        assert_eq!(said.text, crate::ui::os_copy::current().pip_no_os);
        assert_eq!(
            for_result_for("pip.toggle", &refused_err, false)
                .unwrap()
                .text,
            "Picture in picture is not available on this version of macOS."
        );
        assert_eq!(
            for_result_for("pip.toggle", &refused_err, true)
                .unwrap()
                .text,
            "Picture in picture is not available on this version of Windows."
        );
        let mut engine = engine_with(BrowserState::default());
        ui(&mut engine, &mut web, &mut host, "tab.new", json!({})).unwrap();
        let refused = ui(&mut engine, &mut web, &mut host, "pip.toggle", json!({})).unwrap_err();
        assert_eq!(
            for_result("pip.toggle", &Err(refused))
                .map(|n| n.text)
                .as_deref(),
            Some("Picture in picture is not available on this page.")
        );
    }

    /// QA F-E: what the window says for an `emblem:` address that is no page, from the real
    /// engine's answer to `field.submit`.
    #[test]
    fn an_unknown_emblem_page_typed_says_there_is_no_such_page() {
        use emblem_domain::BrowserState;
        use emblem_engine::{Call, Engine, Outcome, Registry, cmds};
        use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
        use std::sync::Arc;

        let mut engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            BrowserState::default(),
            Arc::new(FakeClock::new(0)),
        );
        let (mut web, mut host) = (FakeWeb::new(), FakeHost::new());
        let mut said = |text: &str| {
            let got = engine.execute(
                "field.submit",
                json!({ "text": text }),
                Call::ui(),
                &mut web,
                &mut host,
            );
            let got = got.map(|out| match out {
                Outcome::Ready(v) => v,
                Outcome::Pending(_) => Value::Null,
            });
            for_result("field.submit", &got).unwrap()
        };
        let nonsense = said("emblem://nonsense");
        assert_eq!(nonsense.kind, NoticeKind::Problem);
        assert_eq!(nonsense.text, "There is no Emblem page called nonsense.");
        assert_eq!(
            said("EMBLEM://NewTab/x?y").text,
            "There is no Emblem page called newtab."
        );
        assert_eq!(said("emblem://").text, NO_PAGE_NAME);
        assert_eq!(said("emblem://<>\u{202e}").text, NO_PAGE_NAME);
        // A long name is cut, and the cut is shown.
        let long = said(&format!("emblem://{}", "a".repeat(300))).text;
        assert!(
            long.contains('\u{2026}') && long.chars().count() < 80,
            "{long}"
        );
        // Nothing went to the search engine.
        assert!(web.applied.is_empty(), "{:?}", web.applied);
    }

    #[test]
    fn only_the_engines_no_such_page_message_names_a_page() {
        // Whatever a message carries beyond the safe characters is not shown.
        let sent = format!(
            "{}: a<script>b\nc\u{202e}d {}",
            emblem_engine::cmds::NO_SUCH_PAGE,
            "z".repeat(200)
        );
        let shown = no_such_page(&sent).unwrap();
        assert!(
            shown.starts_with("There is no Emblem page called ascriptbcdzz"),
            "{shown}"
        );
        assert!(!shown.contains('<') && !shown.contains('\n') && !shown.contains('\u{202e}'));
        assert!(shown.chars().count() < 80, "{shown}");
        // Any other NotFound of the field is the generic words.
        assert_eq!(no_such_page("no tab 3"), None);
        let other = for_result("field.submit", &failed(ErrorCode::NotFound)).unwrap();
        assert_eq!(other.text, generic(ErrorCode::NotFound));
    }

    #[test]
    fn a_reader_address_typed_says_where_a_reader_comes_from() {
        let typed = |id: &str| {
            for_result(
                id,
                &Err(EngineError::new(
                    ErrorCode::Unavailable,
                    "reader: a reading page opens from its page (shift-cmd-r), not from an address",
                )),
            )
            .unwrap()
            .text
        };
        for id in ["field.submit", "tab.new", "tab.navigate"] {
            assert_eq!(
                typed(id),
                crate::ui::os_copy::current().reader_by_address,
                "{id}"
            );
            let err = Err(EngineError::new(
                ErrorCode::Unavailable,
                "reader: a reading page opens from its page (shift-cmd-r), not from an address",
            ));
            assert_eq!(
                for_result_for(id, &err, false).unwrap().text,
                READER_BY_ADDRESS,
                "{id}"
            );
            assert_eq!(
                for_result_for(id, &err, true).unwrap().text,
                "A reading page opens from its page: press Ctrl+Shift+R.",
                "{id}"
            );
        }
        // Reader capability missing (parity G-13 / B-03): OS-aware unavailable notice.
        let no_reader = Err(EngineError::new(
            ErrorCode::Unavailable,
            emblem_engine::cmds::NO_READER_MESSAGE,
        ));
        assert_eq!(
            for_result_for("reader.toggle", &no_reader, true)
                .unwrap()
                .text,
            "Reading mode is not available on Windows yet."
        );
        assert_eq!(
            for_result_for("reader.toggle", &no_reader, false)
                .unwrap()
                .text,
            "Reading mode is not available on this system."
        );
        // Any other Unavailable is the generic words.
        let other = for_result("tab.back", &failed(ErrorCode::Unavailable)).unwrap();
        assert_eq!(other.text, generic(ErrorCode::Unavailable));
    }

    #[test]
    fn a_withheld_record_says_changes_are_not_saved() {
        let said = withheld(&[RecordKind::Bookmarks]).unwrap();
        assert_eq!(
            said.text,
            "Changes to your bookmarks aren't being saved this session."
        );
        assert_eq!(said.kind, NoticeKind::Problem);
        // It stays long enough to be read: it says the session's work is not kept.
        assert_eq!(said.hold, STARTUP_HOLD);
        assert_eq!(
            withheld(&[RecordKind::Session]).unwrap().text,
            "Changes to your tabs aren't being saved this session."
        );
        assert_eq!(
            withheld(&[RecordKind::Settings]).unwrap().text,
            "Changes to your settings aren't being saved this session."
        );
        // Several at once make one sentence, in the order of the launch notice.
        assert_eq!(
            withheld(&[RecordKind::Bookmarks, RecordKind::Session])
                .unwrap()
                .text,
            "Changes to your tabs and bookmarks aren't being saved this session."
        );
        assert_eq!(withheld(&[]), None);
    }

    #[test]
    fn a_failed_settings_change_says_why_in_a_sentence() {
        let said = for_result(
            "settings.set",
            &err(
                ErrorCode::BadParams,
                "the low-memory wait (30 minutes) can't be longer than the normal wait (15 minutes)",
            ),
        )
        .unwrap();
        assert_eq!(
            said.text,
            "Can't change that setting: the low-memory wait (30 minutes) can't be longer than the normal wait (15 minutes)."
        );
        assert_eq!(said.kind, NoticeKind::Problem);
        // A success has nothing to add: the control shows it.
        assert_eq!(for_result("settings.set", &Ok(json!(null))), None);
    }

    #[test]
    fn a_clear_says_cleared_only_when_it_is() {
        let said = for_result("data.clear", &Ok(json!(null))).unwrap();
        assert_eq!((said.text.as_str(), said.kind), (CLEARED, NoticeKind::Info));
        for code in [ErrorCode::WebEngine, ErrorCode::Timeout] {
            let said = for_result("data.clear", &err(code, "WKWebsiteDataStore: no")).unwrap();
            assert_eq!(
                (said.text.as_str(), said.kind),
                (NOT_CLEARED, NoticeKind::Problem)
            );
        }
    }

    // ---- the board ------------------------------------------------------------------------

    fn text(board: &Board) -> Option<&str> {
        board.showing().map(|n| n.text.as_str())
    }

    #[test]
    fn a_notice_that_is_offered_never_replaces_one_that_is_showing() {
        let mut board = Board::default();
        let launch = board.show(Notice::problem("launch").held_for(STARTUP_HOLD));
        // The bar is busy: the offered notice waits.
        assert_eq!(board.offer(Notice::info("less specific")), None);
        assert_eq!(text(&board), Some("launch"));
        assert_eq!(
            board.waiting().map(|n| n.text.as_str()),
            Some("less specific")
        );
        assert_eq!(board.serial(), launch, "nothing new went up");
        // A newer waiting notice takes the place of an older one.
        board.offer(Notice::info("newer"));
        assert_eq!(board.waiting().map(|n| n.text.as_str()), Some("newer"));
        // Taken down by its own timer, the waiting one goes up and has its own serial.
        assert_eq!(board.take_down(Some(launch)), Down::Next);
        assert_eq!(text(&board), Some("newer"));
        assert_ne!(board.serial(), launch);
        assert!(board.waiting().is_none());
        assert_eq!(board.take_down(Some(board.serial())), Down::Cleared);
        assert!(board.showing().is_none());
        // A free bar takes an offered notice at once.
        let served = board.offer(Notice::info("free"));
        assert_eq!(served, Some(board.serial()));
        assert_eq!(text(&board), Some("free"));
    }

    #[test]
    fn a_notice_the_person_asked_for_takes_the_bar_and_leaves_the_waiting_one() {
        let mut board = Board::default();
        board.show(Notice::problem("launch"));
        board.offer(Notice::info("waits"));
        let own = board.show(Notice::info("Bookmarked"));
        assert_eq!(text(&board), Some("Bookmarked"));
        assert_eq!(board.waiting().map(|n| n.text.as_str()), Some("waits"));
        assert_eq!(board.serial(), own);
    }

    #[test]
    fn a_timer_that_fires_late_or_twice_takes_down_nothing_newer() {
        let mut board = Board::default();
        let old = board.show(Notice::info("old"));
        let new = board.show(Notice::info("new"));
        assert_eq!(board.take_down(Some(old)), Down::Nothing);
        assert_eq!(text(&board), Some("new"));
        assert_eq!(board.take_down(Some(new)), Down::Cleared);
        assert_eq!(board.take_down(Some(new)), Down::Nothing);
        assert_eq!(board.take_down(None), Down::Nothing);
        // The person's × takes down whatever shows, and the waiting one goes up.
        board.show(Notice::info("a"));
        board.offer(Notice::info("b"));
        assert_eq!(board.take_down(None), Down::Next);
        assert_eq!(text(&board), Some("b"));
        assert_eq!(board.take_down(None), Down::Cleared);
    }

    #[test]
    fn a_success_is_not_said_over_a_write_that_was_dropped() {
        let bookmarked = || Some(Notice::info("Bookmarked"));
        let lost = "Changes to your bookmarks aren't being saved this session.";
        // A free bar says why the change is not kept, and not "Bookmarked".
        let mut board = Board::default();
        assert!(
            board
                .after_ui(bookmarked(), &[RecordKind::Bookmarks])
                .is_some()
        );
        assert_eq!(text(&board), Some(lost));
        // A bar that is showing something keeps it (the launch notice says it already).
        let mut board = Board::default();
        board.show(Notice::problem("launch"));
        assert_eq!(board.after_ui(bookmarked(), &[RecordKind::Bookmarks]), None);
        assert_eq!(text(&board), Some("launch"));
        assert!(
            board.waiting().is_none(),
            "it does not queue a second telling"
        );
        // Nothing was dropped: the success is said.
        let mut board = Board::default();
        board.show(Notice::problem("launch"));
        assert!(board.after_ui(bookmarked(), &[]).is_some());
        assert_eq!(text(&board), Some("Bookmarked"));
        // A failure is said whatever was dropped; so is a call with nothing to say.
        let mut board = Board::default();
        let refused = Notice::problem("Can't bookmark this page: it is an Emblem page.");
        assert!(
            board
                .after_ui(Some(refused.clone()), &[RecordKind::Session])
                .is_some()
        );
        assert_eq!(board.showing(), Some(&refused));
        assert_eq!(board.after_ui(None, &[RecordKind::Session]), None);
        assert_eq!(board.showing(), Some(&refused));
    }

    #[test]
    fn the_launch_notice_announces_every_read_only_kind() {
        // The host counts these as told, so each must really be worded by `startup`.
        let all = BTreeSet::from([
            RecordKind::Session,
            RecordKind::Settings,
            RecordKind::Bookmarks,
            RecordKind::Curtain,
        ]);
        assert_eq!(announced(&all), all);
        assert!(announced(&BTreeSet::new()).is_empty());
        for kind in all {
            let said = startup(&BTreeSet::from([kind]), BookmarksOutcome::Clean).unwrap();
            assert!(
                said.text.contains(kind_word(kind)),
                "{kind:?}: {}",
                said.text
            );
        }
    }

    fn err(code: ErrorCode, message: &str) -> Result<Value, EngineError> {
        Err(EngineError::new(code, message))
    }

    #[test]
    fn copying_says_so_and_a_tab_with_no_page_says_that() {
        let say = |id: &str, r: &Result<Value, EngineError>| for_result(id, r).map(|n| n.text);
        assert_eq!(
            say("tab.copyAddress", &Ok(Value::Null)).as_deref(),
            Some("Address copied")
        );
        assert_eq!(
            say("tab.copyCleanLink", &Ok(Value::Null)).as_deref(),
            Some("Clean link copied")
        );
        assert_eq!(
            say("tab.copyMarkdownLink", &Ok(Value::Null)).as_deref(),
            Some("Link copied")
        );
        // Stop Sound in Tab says it paused (P3e), as Search does.
        assert_eq!(
            say("tab.stopSound", &Ok(Value::Null)).as_deref(),
            Some("Paused")
        );
        // The engine's words are never shown: the sentence is ours.
        for id in [
            "tab.duplicate",
            "tab.copyAddress",
            "tab.copyCleanLink",
            "tab.copyMarkdownLink",
        ] {
            assert_eq!(
                say(
                    id,
                    &err(ErrorCode::Unavailable, "duplicate: this is not a web page")
                )
                .as_deref(),
                Some(NO_WEB_PAGE),
                "{id}"
            );
        }
        assert_eq!(
            say(
                "tab.closeOthers",
                &err(ErrorCode::Unavailable, "no other tab to close")
            )
            .as_deref(),
            Some(NO_OTHER_TAB)
        );
        // Rename Tab… on a tab with no web page (an internal page, a blank tab) says why (P3e F3).
        assert_eq!(
            say(
                "tab.rename",
                &err(ErrorCode::Unavailable, "rename: this tab has no page yet")
            )
            .as_deref(),
            Some(NO_WEB_PAGE_TO_RENAME)
        );
        // Mute Tab: the speaker shows it worked; what is refused is said, and why.
        assert_eq!(say("tab.mute", &Ok(json!({ "muted": true }))), None);
        let no_page = err(ErrorCode::Unavailable, "mute: this is not a web page");
        assert_eq!(
            say("tab.mute", &no_page).as_deref(),
            Some(NO_WEB_PAGE_TO_MUTE)
        );
        let missing = err(ErrorCode::Unavailable, emblem_engine::cmds::CANNOT_MUTE);
        for (pc, want) in [(false, MUTE_MISSING), (true, MUTE_MISSING_PC)] {
            let said = for_result_for("tab.mute", &missing, pc).map(|n| n.text);
            assert_eq!(said.as_deref(), Some(want));
        }
        // Opening and closing say nothing when they work (the window changes), except that
        // Reopen Closed Tab keeps the last 20: more closed than that is said once.
        assert_eq!(say("tab.duplicate", &Ok(json!({ "id": 4 }))), None);
        // Close Other Tabs says only what cannot be reopened: nothing when the list holds them all.
        assert_eq!(
            say("tab.closeOthers", &Ok(json!({ "closed": 2, "lost": 0 }))),
            None
        );
        assert_eq!(
            say("tab.closeOthers", &Ok(json!({ "closed": 20, "lost": 0 }))),
            None
        );
        assert_eq!(
            say("tab.closeOthers", &Ok(json!({ "closed": 21, "lost": 1 }))).as_deref(),
            Some("Closed 21 tabs. 1 of them can't be brought back with Reopen Closed Tab.")
        );
        assert_eq!(
            say("tab.closeOthers", &Ok(json!({ "closed": 29, "lost": 9 }))).as_deref(),
            Some("Closed 29 tabs. 9 of them can't be brought back with Reopen Closed Tab.")
        );
    }

    #[test]
    fn bookmarking_says_so_and_a_refusal_says_why() {
        let text = |r: &Result<Value, EngineError>| for_result("bookmark.add", r).map(|n| n.text);
        assert_eq!(
            text(&Ok(json!({ "id": 3, "created": true }))).as_deref(),
            Some("Bookmarked")
        );
        assert_eq!(
            text(&Ok(json!({ "id": 3, "created": false }))).as_deref(),
            Some("Already bookmarked")
        );
        assert_eq!(
            text(&err(
                ErrorCode::Unavailable,
                "nothing from this tab is kept"
            ))
            .as_deref(),
            Some("Can't bookmark this page: nothing from this tab is kept.")
        );
        // A message that ends in a full stop is not given a second one.
        assert_eq!(
            text(&err(ErrorCode::Unavailable, "it is an Emblem page.")).as_deref(),
            Some("Can't bookmark this page: it is an Emblem page.")
        );
        let refused = for_result(
            "bookmark.add",
            &err(ErrorCode::NotFound, "no tab is selected"),
        );
        assert_eq!(refused.map(|n| n.kind), Some(NoticeKind::Problem));
        let done = for_result("bookmark.add", &Ok(json!({ "created": true })));
        assert_eq!(
            done.map(|n| (n.kind, n.hold)),
            Some((NoticeKind::Info, HOLD))
        );
    }

    #[test]
    fn every_error_code_has_its_words_and_none_leaks_the_developers_message() {
        let all = [
            ErrorCode::BadParams,
            ErrorCode::NotFound,
            ErrorCode::SurfaceDenied,
            ErrorCode::GestureRequired,
            ErrorCode::Unavailable,
            ErrorCode::Locked,
            ErrorCode::Store,
            ErrorCode::WebEngine,
            ErrorCode::Timeout,
            ErrorCode::Internal,
            ErrorCode::EgressDenied,
            ErrorCode::Busy,
        ];
        let mut seen = BTreeSet::new();
        for code in all {
            let words = generic(code);
            assert!(words.ends_with('.') && words.len() > 10, "{code:?}");
            seen.insert(words);
            let said = error_text("tab.navigate", code, "panicked at engine.rs:12 {secret}");
            assert_eq!(said.as_deref(), Some(words), "{code:?}");
        }
        // Several codes share a sentence; the ones that are different say different things.
        assert!(seen.len() >= 8);
    }

    #[test]
    fn the_bookmark_commands_use_their_own_reasons() {
        assert_eq!(
            error_text(
                "bookmark.move",
                ErrorCode::BadParams,
                "a folder cannot be moved into itself"
            )
            .as_deref(),
            Some("Can't change your bookmarks: a folder cannot be moved into itself.")
        );
        for id in ["bookmark.rename", "bookmark.remove", "bookmark.newFolder"] {
            assert!(
                error_text(id, ErrorCode::NotFound, "there is no such bookmark")
                    .unwrap()
                    .starts_with("Can't change your bookmarks: ")
            );
        }
        assert_eq!(
            error_text("bookmark.export", ErrorCode::Internal, "x").as_deref(),
            Some("Can't export your bookmarks: x.")
        );
        // A bookmark command that went well is silent, whatever it answered.
        for id in [
            "bookmark.move",
            "bookmark.rename",
            "bookmark.remove",
            "bookmark.newFolder",
        ] {
            assert_eq!(for_result(id, &Ok(json!({ "id": 4 }))), None, "{id}");
        }
    }

    #[test]
    fn the_queries_of_every_keystroke_stay_quiet() {
        for id in QUIET {
            assert_eq!(for_result(id, &err(ErrorCode::Internal, "x")), None, "{id}");
            assert_eq!(for_result(id, &Ok(json!([]))), None, "{id}");
        }
        // Another command that failed is told, in the words of its code.
        let n = for_result("tab.close", &err(ErrorCode::NotFound, "no tab 9")).unwrap();
        assert_eq!(n.text, "That is no longer there.");
        assert_eq!(n.kind, NoticeKind::Problem);
        assert_eq!(for_result("tab.close", &Ok(json!({}))), None);
    }

    #[test]
    fn an_import_says_what_it_found_or_why_not() {
        let ok = for_result(
            "bookmark.import",
            &Ok(json!({ "added": 2, "skipped": 0, "folder": 9 })),
        )
        .unwrap();
        assert_eq!(
            (ok.text.as_str(), ok.kind),
            ("Imported 2 bookmarks.", NoticeKind::Info)
        );
        let refused = for_result(
            "bookmark.import",
            &err(ErrorCode::BadParams, "the file has no bookmarks to import"),
        )
        .unwrap();
        assert_eq!(refused.kind, NoticeKind::Problem);
        assert!(
            refused.text.starts_with("Nothing was imported"),
            "{}",
            refused.text
        );
    }

    #[test]
    fn launch_says_what_could_not_be_read_and_what_was_mended() {
        let none = BTreeSet::new();
        assert_eq!(startup(&none, BookmarksOutcome::Clean), None);
        let n = startup(
            &BTreeSet::from([RecordKind::Bookmarks]),
            BookmarksOutcome::Clean,
        )
        .unwrap();
        assert_eq!(
            n.text,
            "Your saved bookmarks couldn't be read. Changes this session won't be saved."
        );
        assert_eq!((n.kind, n.hold), (NoticeKind::Problem, STARTUP_HOLD));
        let n = startup(
            &BTreeSet::from([RecordKind::Session]),
            BookmarksOutcome::Clean,
        )
        .unwrap();
        assert!(
            n.text.starts_with("Your saved tabs couldn't be read."),
            "{}",
            n.text
        );
        let n = startup(
            &BTreeSet::from([RecordKind::Settings]),
            BookmarksOutcome::Clean,
        )
        .unwrap();
        assert!(n.text.starts_with("Your saved settings couldn't be read."));
        let all = BTreeSet::from([
            RecordKind::Session,
            RecordKind::Settings,
            RecordKind::Bookmarks,
        ]);
        assert_eq!(
            startup(&all, BookmarksOutcome::Clean).unwrap().text,
            "Your saved tabs, settings and bookmarks couldn't be read. Changes this session won't be saved."
        );
        let two = BTreeSet::from([RecordKind::Session, RecordKind::Settings]);
        assert!(
            startup(&two, BookmarksOutcome::Clean)
                .unwrap()
                .text
                .starts_with("Your saved tabs and settings couldn't be read.")
        );
        // The bookmarks' reader: mended, or set aside.
        assert_eq!(
            startup(&none, BookmarksOutcome::Repaired).unwrap().text,
            "Some bookmarks were repaired. A copy of the original was kept."
        );
        let aside = startup(&none, BookmarksOutcome::SetAside).unwrap().text;
        assert!(
            aside.contains("started without them") && aside.contains("A copy"),
            "{aside}"
        );
        // Both at once are one notice, in order.
        let both = startup(
            &BTreeSet::from([RecordKind::Settings]),
            BookmarksOutcome::Repaired,
        )
        .unwrap()
        .text;
        assert!(
            both.starts_with("Your saved settings") && both.ends_with("was kept."),
            "{both}"
        );
        // A bookmarks read that failed says nothing of what the reader did.
        let failed = startup(
            &BTreeSet::from([RecordKind::Bookmarks]),
            BookmarksOutcome::Repaired,
        )
        .unwrap()
        .text;
        assert!(!failed.contains("repaired"), "{failed}");
    }

    #[test]
    fn a_pick_says_how_to_choose_and_how_it_ended() {
        let said = picking();
        assert_eq!(said.text, "Click what you want to hide. Esc cancels.");
        assert_eq!(
            (said.kind, said.hold),
            (NoticeKind::Info, Duration::from_secs(60))
        );
        let text = |r: &Result<Value, EngineError>| for_result("curtain.pick", r).map(|n| n.text);
        // Hidden says so; Esc, the timeout and a second press say nothing.
        let hidden_ok = Ok(json!({ "outcome": "hidden", "label": "div Ad" }));
        assert_eq!(
            text(&hidden_ok).as_deref(),
            Some(crate::ui::os_copy::current().curtain_hidden)
        );
        assert_eq!(
            for_result_for("curtain.pick", &hidden_ok, false)
                .map(|n| n.text)
                .as_deref(),
            Some(HIDDEN)
        );
        assert_eq!(
            for_result_for("curtain.pick", &hidden_ok, true)
                .map(|n| n.text)
                .as_deref(),
            Some("Hidden. Ctrl+Shift+U shows what you have hidden.")
        );
        assert!(HIDDEN.contains('\u{21e7}') && HIDDEN.contains('U'));
        for outcome in ["cancelled", "timedOut"] {
            assert_eq!(text(&Ok(json!({ "outcome": outcome }))), None, "{outcome}");
        }
        // The engine's reasons are the sentence; a page that moved on is not news.
        assert_eq!(
            text(&err(
                ErrorCode::BadParams,
                "it is already hidden on this site"
            ))
            .as_deref(),
            Some("Can't hide that: it is already hidden on this site.")
        );
        assert_eq!(
            text(&err(
                ErrorCode::Unavailable,
                "an internal page has nothing to hide"
            ))
            .as_deref(),
            Some("Can't hide that: an internal page has nothing to hide.")
        );
        assert_eq!(
            text(&err(
                ErrorCode::NotFound,
                "the page changed since the pick began"
            )),
            None
        );
        assert_eq!(
            text(&err(
                ErrorCode::WebEngine,
                "the picker could not run in this page"
            ))
            .as_deref(),
            Some("Emblem could not pick an element on this page.")
        );
        let refused = for_result("curtain.pick", &err(ErrorCode::Unavailable, "x")).unwrap();
        assert_eq!(refused.kind, NoticeKind::Problem);
        // A list that moved: the item is already gone. Another failure is generic.
        let gone = for_result(
            "curtain.remove",
            &err(ErrorCode::NotFound, "that item is already gone"),
        );
        assert_eq!(
            gone.map(|n| n.text).as_deref(),
            Some("That is already gone.")
        );
        assert_eq!(for_result("curtain.remove", &Ok(json!({}))), None);
        assert_eq!(for_result("curtain.list", &Ok(json!({ "id": 3 }))), None);
    }

    #[test]
    fn launch_says_what_the_hidden_items_reader_did() {
        let none = BTreeSet::new();
        let load = |repaired, set_aside| CurtainLoad {
            curtain: Default::default(),
            repaired,
            set_aside,
        };
        let say = |read_only: &BTreeSet<RecordKind>, l: &CurtainLoad| {
            startup_with_curtain(read_only, BookmarksOutcome::Clean, l).map(|n| n.text)
        };
        assert_eq!(say(&none, &load(0, 0)), None);
        assert_eq!(
            say(&none, &load(2, 0)).as_deref(),
            Some("Some hidden items were repaired. A copy of the original was kept.")
        );
        let aside = say(&none, &load(0, 1)).unwrap();
        assert!(
            aside.contains("couldn't be read") && aside.contains("A copy was kept"),
            "{aside}"
        );
        // A table that could not be read at all says only that nothing is saved, in the list of kinds.
        let failed = BTreeSet::from([RecordKind::Curtain]);
        assert_eq!(
            say(&failed, &load(0, 0)).as_deref(),
            Some("Your saved hidden items couldn't be read. Changes this session won't be saved.")
        );
        let with_tabs = BTreeSet::from([RecordKind::Session, RecordKind::Curtain]);
        assert!(
            say(&with_tabs, &load(5, 5))
                .unwrap()
                .starts_with("Your saved tabs and hidden items couldn't be read."),
        );
        assert!(!say(&failed, &load(5, 5)).unwrap().contains("repaired"));
        // The kind is announced like the others: its word is in the launch notice.
        assert!(
            say(&failed, &load(0, 0))
                .unwrap()
                .contains(kind_word(RecordKind::Curtain))
        );
    }

    /// What the window says of a pick that ended the way the real engine ended it: a stale pick (the
    /// page navigated, the tab went) says nothing; a refusal says why, in the engine's own words.
    #[test]
    fn a_stale_pick_is_silent_and_a_refusal_speaks_with_the_engines_own_words() {
        use emblem_domain::BrowserState;
        use emblem_engine::{Call, Engine, Outcome, Registry, WebEvent, cmds};
        use emblem_primitives::SiteUrl;
        use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
        use std::sync::Arc;

        let engine_with = |state: BrowserState| {
            Engine::new(
                Registry::build(cmds::all()).unwrap(),
                state,
                Arc::new(FakeClock::new(0)),
            )
        };
        let (mut web, mut host) = (FakeWeb::new(), FakeHost::new());
        let mut engine = engine_with(BrowserState::default());
        let ui = |engine: &mut Engine, web: &mut FakeWeb, host: &mut FakeHost, id, params| {
            engine.execute(id, params, Call::ui(), web, host)
        };
        let opened = ui(
            &mut engine,
            &mut web,
            &mut host,
            "tab.new",
            json!({ "url": "https://a.example/" }),
        )
        .unwrap();
        let Outcome::Ready(opened) = opened else {
            panic!("tab.new is ready");
        };
        let tab = opened["id"].as_u64().unwrap();
        let reply_of = |host: &FakeHost, reply| {
            host.replies
                .iter()
                .find(|(r, _)| *r == reply)
                .map(|(_, v)| v.clone())
        };

        // The page navigates during a pick: the reply says nothing to the person.
        let Ok(Outcome::Pending(reply)) = ui(
            &mut engine,
            &mut web,
            &mut host,
            "curtain.pick",
            json!({ "id": tab }),
        ) else {
            panic!("a pick is pending");
        };
        engine
            .on_web_event(
                WebEvent::Committed {
                    tab: emblem_primitives::TabId(tab),
                    url: SiteUrl::parse("https://b.example/").unwrap(),
                },
                &mut web,
                &mut host,
            )
            .unwrap();
        let answer = reply_of(&host, reply).expect("the pick was answered");
        assert!(answer.is_err(), "{answer:?}");
        assert_eq!(for_result("curtain.pick", &answer), None, "{answer:?}");

        // The tab closes during a pick: the same.
        let Ok(Outcome::Pending(reply)) = ui(
            &mut engine,
            &mut web,
            &mut host,
            "curtain.pick",
            json!({ "id": tab }),
        ) else {
            panic!("a pick is pending");
        };
        ui(
            &mut engine,
            &mut web,
            &mut host,
            "tab.close",
            json!({ "id": tab }),
        )
        .unwrap();
        let answer = reply_of(&host, reply).expect("the pick was answered");
        assert_eq!(for_result("curtain.pick", &answer), None, "{answer:?}");

        // A refusal speaks, in the words the engine gave: here, no way to hide by sheet.
        let mut engine = engine_with(BrowserState {
            sheets_missing: true,
            ..BrowserState::default()
        });
        ui(
            &mut engine,
            &mut web,
            &mut host,
            "tab.new",
            json!({ "url": "https://a.example/" }),
        )
        .unwrap();
        let refused = ui(&mut engine, &mut web, &mut host, "curtain.pick", json!({})).unwrap_err();
        let refused_err = Err(refused);
        let said = for_result("curtain.pick", &refused_err).unwrap();
        assert_eq!(said.kind, NoticeKind::Problem);
        assert_eq!(said.text, crate::ui::os_copy::current().curtain_no_os);
        assert_eq!(
            for_result_for("curtain.pick", &refused_err, false)
                .unwrap()
                .text,
            "Can't hide that: this version of macOS cannot hide parts of a page."
        );
        assert_eq!(
            for_result_for("curtain.pick", &refused_err, true)
                .unwrap()
                .text,
            "Can't hide that: hiding parts of a page is not available on Windows yet."
        );
    }

    #[test]
    fn a_notice_is_held_for_five_seconds_unless_it_says_otherwise() {
        assert_eq!(Notice::info("x").hold, Duration::from_secs(5));
        assert_eq!(Notice::problem("x").hold, Duration::from_secs(5));
        assert_eq!(
            Notice::info("x").held_for(Duration::from_secs(1)).hold,
            Duration::from_secs(1)
        );
    }
    #[test]
    fn the_updater_says_only_fixed_sentences() {
        use emblem_domain::update::UpdateFailure;
        let ok = |command: &str, report: Value| for_result(command, &Ok(report)).map(|n| n.text);
        // What a check found, in words; the version only as digits and dots.
        assert_eq!(
            ok("update.checkNow", json!({"state": "upToDate"})).as_deref(),
            Some("Emblem is up to date.")
        );
        assert_eq!(
            ok(
                "update.checkNow",
                json!({"state": "offer", "version": "0.1.1", "build": 1001})
            )
            .as_deref(),
            Some("Version 0.1.1 is ready. Open Settings to install it.")
        );
        // Where the app's folder cannot be written the offer does not send the person to Install.
        assert_eq!(
            ok(
                "update.checkNow",
                json!({"state": "offer", "version": "0.1.1", "canInstall": false})
            )
            .as_deref(),
            Some("Version 0.1.1 is ready, but Emblem can't update itself here.")
        );
        let needs_os = Ok(json!({"state": "needsNewerMacOs"}));
        assert_eq!(
            ok("update.checkNow", json!({"state": "needsNewerMacOs"})).as_deref(),
            Some(crate::ui::os_copy::current().update_needs_os)
        );
        assert_eq!(
            for_result_for("update.checkNow", &needs_os, false)
                .map(|n| n.text)
                .as_deref(),
            Some("A newer version of Emblem needs a newer macOS.")
        );
        assert_eq!(
            for_result_for("update.checkNow", &needs_os, true)
                .map(|n| n.text)
                .as_deref(),
            Some("A newer version of Emblem needs a newer version of Windows.")
        );
        assert_eq!(
            ok(
                "update.checkNow",
                json!({"state": "downloading", "version": "0.1.1"})
            )
            .as_deref(),
            Some("Downloading the update\u{2026}")
        );
        assert_eq!(
            ok(
                "update.install",
                json!({"state": "staged", "version": "0.1.1"})
            )
            .as_deref(),
            Some("Version 0.1.1 will be installed the next time you open Emblem.")
        );
        // A version that is not digits and dots (a page-like string) is never put in a sentence.
        assert_eq!(
            ok(
                "update.checkNow",
                json!({"state": "offer", "version": "<b>9</b>"})
            ),
            None
        );
        assert_eq!(ok("update.checkNow", json!({"state": "checking"})), None);
        // Failures: each fixed sentence is shown as it is; an unknown message never is.
        for why in UpdateFailure::ALL {
            let shown = for_result(
                "update.checkNow",
                &Err(EngineError::new(why.code(), why.sentence())),
            )
            .map(|n| n.text);
            assert_eq!(shown.as_deref(), Some(why.sentence()), "{why:?}");
        }
        let hostile = for_result(
            "update.install",
            &Err(EngineError::new(
                ErrorCode::Unavailable,
                "<script>x</script> from the network",
            )),
        )
        .map(|n| n.text);
        assert_eq!(hostile.as_deref(), Some(generic(ErrorCode::Unavailable)));
        // "Updates are not set up in this build." is what the menu item says when there is no feed.
        let off = for_result(
            "update.checkNow",
            &Err(EngineError::new(
                ErrorCode::Unavailable,
                "Updates are not set up in this build.",
            )),
        )
        .map(|n| n.text);
        assert_eq!(
            off.as_deref(),
            Some("Updates are not set up in this build.")
        );
        assert_eq!(
            for_result(
                "update.install",
                &Err(EngineError::new(
                    ErrorCode::Unavailable,
                    emblem_engine::cmds::NO_UPDATE_MESSAGE
                ))
            )
            .map(|n| n.text)
            .as_deref(),
            Some("There is no update to install.")
        );
    }

    /// `tab.moveToSpace` answers `{tab, space, name}` for this notice: "Moved to <name>", the
    /// name exactly as the engine gave it (it is the space's own, already cleaned).
    #[test]
    fn moving_a_tab_to_a_space_says_where_it_went() {
        let answer = |name: &str| Ok(json!({ "tab": 7, "space": 3, "name": name }));
        let said = for_result("tab.moveToSpace", &answer("Work")).unwrap();
        assert_eq!(said.text, "Moved to Work");
        assert_eq!(said.kind, NoticeKind::Info);
        assert_eq!(said.hold, HOLD);
        for name in [
            "Banking \u{1f3e6}",
            r#"The "big" one"#,
            r"a\b",
            "\u{4f5c}\u{696d}",
        ] {
            let said = for_result("tab.moveToSpace", &answer(name)).unwrap();
            assert_eq!(said.text, format!("Moved to {name}"));
        }
        // An answer with no name (a script's older shape) says nothing rather than "Moved to ".
        assert_eq!(
            for_result("tab.moveToSpace", &Ok(json!({ "tab": 7, "space": 3 }))),
            None
        );
        assert_eq!(
            for_result("tab.moveToSpace", &Ok(json!({ "name": 5 }))),
            None
        );
        // A refusal says what refusals say (the generic sentence), never "Moved".
        let refused = for_result(
            "tab.moveToSpace",
            &Err(EngineError::new(
                ErrorCode::Unavailable,
                "a private tab belongs to no space",
            )),
        )
        .unwrap();
        assert_eq!(refused.kind, NoticeKind::Problem);
        assert!(!refused.text.contains("Moved"), "{}", refused.text);
        // Only that command says it: a space switch is silent as before.
        assert_eq!(
            for_result("space.enter", &Ok(json!({ "name": "Work" }))),
            None
        );
    }

    /// `profile.switch`, `profile.new` and `profile.delete` answer `downloadsStopped: n` when a
    /// running download was cancelled by leaving the profile (the engine omits it at 0): the notice
    /// is the engine's own line, said only for a count above zero and only by those three commands.
    #[test]
    fn leaving_a_profile_with_downloads_running_says_they_stopped() {
        for command in ["profile.switch", "profile.new", "profile.delete"] {
            let said = for_result(command, &Ok(json!({ "downloadsStopped": 2 }))).unwrap();
            assert_eq!(
                said.text,
                emblem_engine::cmds::DOWNLOADS_STOPPED,
                "{command}"
            );
            assert_eq!(said.text, "Downloads stopped");
            assert_eq!(said.kind, NoticeKind::Info);
            assert_eq!(said.hold, HOLD);
            // Said whatever else the answer carries.
            let with_more = for_result(
                command,
                &Ok(json!({ "profile": "p2", "name": "Alt", "downloadsStopped": 1 })),
            );
            assert_eq!(
                with_more.map(|n| n.text).as_deref(),
                Some("Downloads stopped")
            );
            // Nothing stopped: silence (absent, zero, or not a count).
            for quiet in [
                json!({ "profile": "p2" }),
                json!({ "downloadsStopped": 0 }),
                json!({ "downloadsStopped": "2" }),
                json!({ "downloadsStopped": -1 }),
                json!({ "downloadsStopped": null }),
                json!(null),
            ] {
                assert_eq!(
                    for_result(command, &Ok(quiet.clone())),
                    None,
                    "{command} {quiet}"
                );
            }
        }
        // Only those commands say it.
        for other in ["profile.rename", "space.enter", "tab.close"] {
            assert_eq!(
                for_result(other, &Ok(json!({ "downloadsStopped": 3 }))),
                None,
                "{other}"
            );
        }
        // A refusal says what refusals say, never "Downloads stopped".
        let refused = for_result(
            "profile.switch",
            &Err(EngineError::new(
                ErrorCode::Unavailable,
                emblem_engine::cmds::CLOSE_PRIVATE_FIRST,
            )),
        )
        .unwrap();
        assert_eq!(refused.kind, NoticeKind::Problem);
        assert!(!refused.text.contains("Downloads"), "{}", refused.text);
    }
    /// P5 review M2: the 33rd space and the 17th profile are told with their numbers, in the
    /// words the review asked for, and not as "busy" or "not possible right now". The refusals
    /// are the REAL engine's (flag on, the limit reached through the commands).
    #[test]
    fn the_limits_are_told_with_their_numbers() {
        use emblem_domain::BrowserState;
        use emblem_engine::{Call, Engine, Registry, cmds};
        use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
        use std::sync::Arc;

        assert_eq!(
            spaces_full(),
            "You have 32 spaces. Delete one to make another."
        );
        assert_eq!(
            profiles_full(),
            "You have 16 profiles. Delete one to make another."
        );
        let mut state = BrowserState::default();
        state.settings.flags.spaces = true;
        let mut engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            state,
            Arc::new(FakeClock::new(0)),
        );
        let (mut web, mut host) = (FakeWeb::new(), FakeHost::new());
        let mut ui = |id: &str, params: Value| {
            engine
                .execute(id, params, Call::ui(), &mut web, &mut host)
                .map(|_| ())
        };
        // One space exists; the engine's limit is the card's and the notice's number.
        for n in 1..crate::ui::space_forms::SPACE_CAP {
            ui("space.new", json!({ "name": format!("S{n}") })).unwrap();
        }
        let full = ui("space.new", json!({ "name": "One too many" })).unwrap_err();
        assert_eq!(full.code, ErrorCode::Busy);
        let said = for_result("space.new", &Err(full)).unwrap();
        assert_eq!(said.text, spaces_full());
        assert_eq!(said.kind, NoticeKind::Problem);
        for n in 1..cmds::MAX_PROFILES {
            ui("profile.new", json!({ "name": format!("P{n}") })).unwrap();
        }
        let full = ui("profile.new", json!({ "name": "One too many" })).unwrap_err();
        assert_eq!(full.code, ErrorCode::Unavailable);
        assert_eq!(
            full.message, PROFILE_CAP_MESSAGE,
            "the engine's sentence moved"
        );
        let said = for_result("profile.new", &Err(full)).unwrap();
        assert_eq!(said.text, profiles_full());
        assert!(!said.text.contains("busy") && !said.text.contains("not possible"));
        // Only the two commands, for those refusals: any other `Busy` or `Unavailable` keeps its
        // own words, and a profile refused for another reason does not claim a limit.
        assert_eq!(
            for_result("tab.new", &Err(EngineError::new(ErrorCode::Busy, "x")))
                .unwrap()
                .text,
            generic(ErrorCode::Busy)
        );
        assert_eq!(
            for_result(
                "profile.new",
                &Err(EngineError::new(ErrorCode::Unavailable, "spaces are off"))
            )
            .unwrap()
            .text,
            generic(ErrorCode::Unavailable)
        );
    }

    /// P5 review L3 (F1 adds the answer field): a deleted profile whose folder could not be removed
    /// says so, before "Downloads stopped"; a clean delete says nothing of files.
    #[test]
    fn a_profile_folder_that_could_not_be_removed_is_told() {
        let said = for_result("profile.delete", &Ok(json!({ "filesNotRemoved": true }))).unwrap();
        assert_eq!(
            said.text,
            "Profile files could not be removed. Emblem will try again at the next launch."
        );
        assert_eq!(said.kind, NoticeKind::Info);
        // With downloads stopped too, the files line wins (it is about what is left on the disk).
        let both = for_result(
            "profile.delete",
            &Ok(json!({ "filesNotRemoved": true, "downloadsStopped": 2 })),
        )
        .unwrap();
        assert_eq!(both.text, FILES_NOT_REMOVED);
        // False, absent or not a boolean: no files line (the downloads line still shows).
        for quiet in [
            json!({ "filesNotRemoved": false }),
            json!({ "filesNotRemoved": "yes" }),
            json!({ "filesNotRemoved": 1 }),
            json!({}),
        ] {
            assert_eq!(
                for_result("profile.delete", &Ok(quiet.clone())),
                None,
                "{quiet}"
            );
        }
        assert_eq!(
            for_result(
                "profile.delete",
                &Ok(json!({ "filesNotRemoved": false, "downloadsStopped": 1 }))
            )
            .map(|n| n.text)
            .as_deref(),
            Some("Downloads stopped")
        );
        // Only `profile.delete` says it.
        for other in [
            "profile.switch",
            "profile.new",
            "profile.rename",
            "space.delete",
        ] {
            assert_eq!(
                for_result(other, &Ok(json!({ "filesNotRemoved": true }))),
                None,
                "{other}"
            );
        }
    }

    const EVERY_FAILURE: [LoadFailure; 5] = [
        LoadFailure::NotFound,
        LoadFailure::Refused,
        LoadFailure::TimedOut,
        LoadFailure::Offline,
        LoadFailure::Other,
    ];

    /// The words the QA pass looks for: one fixed sentence per reason, with the host.
    #[test]
    fn a_failed_load_is_told_in_its_reasons_sentence_with_the_host() {
        let url = SiteUrl::parse("http://example.test/").unwrap();
        let said = |why| load_failed(Some(&url), why);
        assert_eq!(
            said(LoadFailure::NotFound).text,
            "Can't reach example.test: no server has that name."
        );
        assert_eq!(
            said(LoadFailure::Refused).text,
            "Can't reach example.test: the server refused the connection."
        );
        assert_eq!(
            said(LoadFailure::TimedOut).text,
            "Can't reach example.test: the server took too long to answer."
        );
        assert_eq!(
            said(LoadFailure::Offline).text,
            "Can't reach example.test: you are not connected to the internet."
        );
        assert_eq!(
            said(LoadFailure::Other).text,
            "Couldn't load the page from example.test."
        );
        for why in EVERY_FAILURE {
            assert_eq!(said(why).kind, NoticeKind::Problem, "{why:?}");
            assert_eq!(said(why).hold, FAILED_LOAD_HOLD, "{why:?}");
        }
        // No address that could be read: the same reasons, with no host.
        assert_eq!(
            load_failed(None, LoadFailure::Refused).text,
            "Can't reach the site: the server refused the connection."
        );
        assert_eq!(
            load_failed(None, LoadFailure::Other).text,
            "Couldn't load the page."
        );
    }

    /// Only the host is ever shown: never the credentials, the port, the path, the query or the
    /// fragment of the address that failed.
    #[test]
    fn a_failed_load_shows_the_host_and_nothing_else_of_the_address() {
        let url = SiteUrl::parse(
            "https://alice:hunter2@shop.example.test:8443/basketq/4271?tokenx=s3cr3t&refz=mailq#payz",
        )
        .unwrap();
        for why in EVERY_FAILURE {
            let text = load_failed(Some(&url), why).text;
            assert!(text.contains("shop.example.test"), "{why:?}: {text}");
            for leak in [
                "alice", "hunter2", "8443", "basketq", "4271", "tokenx", "s3cr3t", "refz", "mailq",
                "payz", "?", "#", "@", "/", "=", "&",
            ] {
                assert!(!text.contains(leak), "{why:?} shows {leak:?}: {text}");
            }
        }
        // An IP address is a host too.
        let local = SiteUrl::parse("http://127.0.0.1:9/x").unwrap();
        assert_eq!(
            load_failed(Some(&local), LoadFailure::Refused).text,
            "Can't reach 127.0.0.1: the server refused the connection."
        );
    }

    fn failure(url: &str, why: LoadFailure, serial: u64) -> LoadFailed {
        LoadFailed {
            url: SiteUrl::parse(url).ok(),
            why,
            serial,
        }
    }

    /// The failure is said once when it is the selected tab's; it is not said again while it
    /// stands (after its notice timed out, or after every other call); it goes down as soon as
    /// it no longer stands, so a page that loaded is never followed by a stale "Can't reach".
    #[test]
    fn a_failed_loads_notice_follows_the_failure_and_never_outlives_it() {
        let mut board = Board::default();
        let mut watch = FailureNotice::default();
        let a = TabId(1);
        let b = TabId(2);
        let refused = failure("http://a.test/", LoadFailure::Refused, 1);

        // Nothing failed: nothing said.
        assert_eq!(watch.follow(&mut board, None), None);
        assert_eq!(board.showing(), None);

        // The selected tab's load fails: said, once.
        let up = watch.follow(&mut board, Some((a, &refused)));
        assert_eq!(up, Some(board.serial()));
        let text = board.showing().map(|n| n.text.clone());
        assert_eq!(
            text.as_deref(),
            Some("Can't reach a.test: the server refused the connection.")
        );
        assert_eq!(watch.follow(&mut board, Some((a, &refused))), None);
        // Its timer took it down: not said again for the same failure.
        assert_eq!(board.take_down(up), Down::Cleared);
        assert_eq!(watch.follow(&mut board, Some((a, &refused))), None);
        assert_eq!(board.showing(), None);

        // The same address fails again (a new failure): said again.
        let again = failure("http://a.test/", LoadFailure::Refused, 2);
        assert!(watch.follow(&mut board, Some((a, &again))).is_some());
        assert!(board.showing().is_some());

        // A page loaded (the failure is gone): the notice goes at once, not after its time.
        assert_eq!(watch.follow(&mut board, None), None);
        assert_eq!(board.showing(), None, "a stale failure is still said");

        // A notice the person's own command put up since is not taken down with it.
        let timed_out = failure("https://b.test/x", LoadFailure::TimedOut, 3);
        watch.follow(&mut board, Some((b, &timed_out)));
        board.show(Notice::info("Bookmarked"));
        watch.follow(&mut board, None);
        assert_eq!(board.showing().map(|n| n.text.as_str()), Some("Bookmarked"));
        board.take_down(None);

        // Another tab is selected: its failure is said in place of the first one's, and the
        // first one's is said again when the person comes back to that tab.
        watch.follow(&mut board, Some((a, &again)));
        watch.follow(&mut board, Some((b, &timed_out)));
        assert_eq!(
            board.showing().map(|n| n.text.as_str()),
            Some("Can't reach b.test: the server took too long to answer.")
        );
        // A tab that did not fail: nothing is said of the other one's.
        assert_eq!(watch.follow(&mut board, None), None);
        assert_eq!(board.showing(), None);
        assert!(watch.follow(&mut board, Some((a, &again))).is_some());
        let text = board.showing().map(|n| n.text.clone());
        assert_eq!(
            text.as_deref(),
            Some("Can't reach a.test: the server refused the connection.")
        );
    }

    /// When the failure's notice goes down, a notice that waited for the bar goes up and needs
    /// its timer.
    #[test]
    fn a_notice_that_waited_goes_up_when_the_failure_ends() {
        let mut board = Board::default();
        let mut watch = FailureNotice::default();
        let offline = failure("https://a.test/", LoadFailure::Offline, 1);
        watch.follow(&mut board, Some((TabId(1), &offline)));
        assert_eq!(board.offer(Notice::info("waiting")), None);
        let up = watch.follow(&mut board, None);
        assert_eq!(up, Some(board.serial()));
        assert_eq!(board.showing().map(|n| n.text.as_str()), Some("waiting"));
    }
    fn offered(
        version: &str,
        build: u32,
        apply_here: bool,
    ) -> emblem_domain::update::UpdateRuntime {
        use emblem_domain::update::{Offer, SignedFeed, UpdateRuntime, UpdateState};
        UpdateRuntime {
            state: UpdateState::Offer(Box::new(Offer {
                version: version.to_owned(),
                build,
                url: emblem_primitives::SiteUrl::parse(
                    "https://github.com/o/r/releases/download/v1/E.zip",
                )
                .unwrap(),
                sha256: "0".repeat(64),
                min_os: "14.0".to_owned(),
                notes: String::new(),
                signed: SignedFeed {
                    feed: String::new(),
                    sig: String::new(),
                },
            })),
            apply_here,
            ..UpdateRuntime::default()
        }
    }

    /// 0.1.1 backlog: the daily check found a newer build and said nothing, so a person who never opens
    /// Settings never learned of it. It says it once per build, in the words of the menu's check.
    #[test]
    fn a_background_check_that_finds_a_build_says_so_once() {
        let rt = offered("0.1.1", 1001, true);
        let (build, said) = update_found(&rt, false, None).unwrap();
        assert_eq!(build, 1001);
        assert_eq!(
            said.text,
            "Version 0.1.1 is ready. Open Settings to install it."
        );
        // Told already: silent. A newer build is news again.
        assert!(update_found(&rt, false, Some(1001)).is_none());
        assert!(update_found(&offered("0.1.2", 1002, true), false, Some(1001)).is_some());
        // Where nothing can be installed it does not send the person to a button that is not there.
        let (_, here) = update_found(&offered("0.1.1", 1001, false), false, None).unwrap();
        assert_eq!(
            here.text,
            "Version 0.1.1 is ready, but Emblem can't update itself here."
        );
        // The same words as the menu's check.
        assert_eq!(
            said.text,
            update_notice(&json!({"state": "offer", "version": "0.1.1", "canInstall": true}))
                .unwrap()
                .text
        );
    }

    #[test]
    fn the_background_update_notice_stays_quiet_when_it_would_repeat_or_mislead() {
        use emblem_domain::update::{UpdateRuntime, UpdateState};
        // With "Install updates automatically" the download has its own notice.
        assert!(update_found(&offered("0.1.1", 1001, true), true, None).is_none());
        // Only an offer is news.
        for state in [
            UpdateState::Idle,
            UpdateState::Checking,
            UpdateState::UpToDate,
            UpdateState::Downloading {
                version: "0.1.1".into(),
                build: 1001,
            },
            UpdateState::Staged {
                version: "0.1.1".into(),
                build: 1001,
            },
        ] {
            let rt = UpdateRuntime {
                state,
                ..UpdateRuntime::default()
            };
            assert!(update_found(&rt, false, None).is_none());
        }
        // A version that is not digits and dots (the feed is signed, but the notice takes no free text).
        assert!(update_found(&offered("0.1.1 <b>x</b>", 1001, true), false, None).is_none());
    }
}
