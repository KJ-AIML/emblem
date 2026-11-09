//! The notice bar: one line under the address field that says what a command the person ran did
//! when nothing else on screen shows it ("Bookmarked", "Can't bookmark this page: ...", what an
//! import found), and, at launch, that saved data could not be read. It is the one place such
//! words go, so later tasks (settings, downloads) reuse it.
//!
//! - `Notice {text, kind, hold}` is what the bar shows; `Browser` keeps at most one
//!   (`Browser::show_notice`, a new one replaces the old), draws it (`bar`) and takes it down after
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
//! - At launch, `startup` words what could not be read (the saved tabs, settings or bookmarks:
//!   their kind is read-only for the run, so nothing of them is saved) and what was repaired or set
//!   aside (the bookmarks, with a copy of the original kept).

use std::collections::BTreeSet;
use std::time::Duration;

use emblem_engine::EngineError;
use emblem_primitives::ErrorCode;
use emblem_store::BookmarksOutcome;
use gpui::{AnyElement, Entity, MouseButton, div, prelude::*, px};
use serde_json::Value;

use crate::app::{Browser, with_browser};
use crate::ui::pages::bookmarks::import_note;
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

/// The commands that run on every keystroke and say nothing, whatever they return.
const QUIET: [&str; 2] = ["field.suggest", "history.search"];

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
    }
}

/// `message` as the end of a sentence: no final full stop (the sentence adds its own).
fn reason(message: &str) -> &str {
    message.trim().trim_end_matches('.')
}

/// What the person is told when `command` (run from the window) failed with `code`, `message`.
/// `None` for a command that never speaks.
pub fn error_text(command: &str, code: ErrorCode, message: &str) -> Option<String> {
    if QUIET.contains(&command) {
        return None;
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
        _ => generic(code).to_owned(),
    })
}

/// What the person is told of an answer to a command the window ran (see the module docs); `None`
/// when there is nothing to say (most successes).
pub fn for_result(command: &str, result: &Result<Value, EngineError>) -> Option<Notice> {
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
        (_, Ok(_)) => None,
        (_, Err(e)) => error_text(command, e.code, &e.message).map(Notice::problem),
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
    }
}

/// "tabs", "tabs and settings", "tabs, settings and bookmarks".
fn list(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// What is said at launch: the kinds that could not be read (read-only for the run), and what the
/// bookmarks' reader did. `None` when everything read as it was.
pub fn startup(read_only: &BTreeSet<RecordKind>, bookmarks: BookmarksOutcome) -> Option<Notice> {
    // `RecordKind` is ordered tabs, settings, bookmarks: the order the sentence lists them in.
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
    (!parts.is_empty()).then(|| Notice::problem(parts.join(" ")).held_for(STARTUP_HOLD))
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
        .bg(theme.chrome)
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
                    emblem_sys_mac::trampoline::guard(|| {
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
    use serde_json::json;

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

    fn err(code: ErrorCode, message: &str) -> Result<Value, EngineError> {
        Err(EngineError::new(code, message))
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
    fn a_notice_is_held_for_five_seconds_unless_it_says_otherwise() {
        assert_eq!(Notice::info("x").hold, Duration::from_secs(5));
        assert_eq!(Notice::problem("x").hold, Duration::from_secs(5));
        assert_eq!(
            Notice::info("x").held_for(Duration::from_secs(1)).hold,
            Duration::from_secs(1)
        );
    }
}
