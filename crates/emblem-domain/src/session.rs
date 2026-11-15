//! The session document: what comes back after a restart.
//!
//! `SessionDoc::capture` turns a `Strip` into a small document (URL, title, pinned, in order, and
//! which tab was selected); `from_json` reads one back and `restore` turns it into a `Strip`.
//!
//! What a session keeps, and what it does not:
//! - **Private and bench tabs are left out** (R4, `Tab::persistence() == Never`).
//! - **No credentials.** Every URL goes in with `user:pass@` removed, in memory (`capture`) and
//!   on the wire (`SessionTab` serialises through `display_without_credentials`), so a session
//!   never has a password in it, however the document was built.
//! - **Not kept at all:** `last_used` (a restored tab starts at `now`), the life, the surface and
//!   the holds (a restored tab is a `Record`, or `Internal` for an `emblem://` page), and the
//!   closed-tab list.
//! - **Internal pages** are kept by their URL (`emblem://history`, ...) and come back as
//!   `Life::Internal`, never with a web view. A reader tab (`emblem://reader?tab=N`) is not kept:
//!   it names a tab by an id that only lasts one run.
//!
//! Reading never crashes (Review Focus 1). `from_json` returns `SessionError::Unreadable` for
//! bytes that are not a session and `SessionError::NewerVersion` for one a later Emblem wrote, so
//! the store (Task 10) can set the file aside instead of overwriting it. `SessionDoc` is
//! `Serialize` only: there is no `Deserialize`, so `from_json` is the one way in and its version
//! check cannot be skipped.

use emblem_primitives::{IdGen, Millis, SiteUrl};
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::Persistence;
use crate::internal::InternalPage;
use crate::tabs::{Life, Strip, Tab};

/// The version `capture` writes and the only one `from_json` reads.
pub const SESSION_VERSION: u32 = 1;

/// Why a session could not be read. Neither is a reason to crash: the store keeps the file aside
/// (quarantine) and the app starts with a blank strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    /// Not a session this version can use: not JSON, not an object, no usable `version` (missing,
    /// `0`, not a whole number) or no `tabs` list.
    #[error("the session document is unreadable")]
    Unreadable,
    /// A later Emblem wrote it (`version` is above `SESSION_VERSION`); it is not read, so a
    /// downgrade does not misread or overwrite it. A version too big for a `u32` reads as
    /// `u32::MAX`.
    #[error("the session document is from a newer version ({0})")]
    NewerVersion(u32),
}

/// One tab as the session keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionTab {
    /// `None` for a blank tab. Written without credentials, whatever is in the field.
    #[serde(serialize_with = "serialize_without_credentials")]
    pub url: Option<SiteUrl>,
    pub title: String,
    pub pinned: bool,
}

/// The session: the persisted tabs in strip order (pinned first) and which one was selected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionDoc {
    /// `SESSION_VERSION`.
    pub version: u32,
    pub tabs: Vec<SessionTab>,
    /// An index into `tabs`; `None` when no tab was selected or the selected tab is not kept
    /// (a private or bench tab).
    pub selected: Option<usize>,
}

impl SessionDoc {
    /// The session of `strip`: every tab whose `persistence()` is `Always`, in order, with its
    /// URL (credentials removed), title and pin. `selected` is the selected tab's place among
    /// them, or `None` when the selected tab is not kept; a selected reader tab (not kept) stands
    /// for the tab it reads, when that is kept.
    pub fn capture(strip: &Strip) -> SessionDoc {
        let mut tabs = Vec::new();
        let mut selected = None;
        // The tab whose place is `selected`: the selected one, or the one a selected reader reads.
        let shown = strip
            .selected_tab()
            .map(|t| t.reader_source().unwrap_or(t.id));
        for tab in &strip.tabs {
            if tab.persistence() == Persistence::Never || !keeps(tab.url.as_ref()) {
                continue;
            }
            if shown == Some(tab.id) {
                selected = Some(tabs.len());
            }
            tabs.push(SessionTab {
                url: tab.url.as_ref().and_then(without_credentials),
                title: tab.title.clone(),
                pinned: tab.pinned,
            });
        }
        SessionDoc {
            version: SESSION_VERSION,
            tabs,
            selected,
        }
    }

    /// The strip this session stands for, with fresh tab ids from `ids`.
    ///
    /// - Every tab is `Life::Record` (`Life::Internal` for an internal page) with no surface, no
    ///   holds, not private, `TabOrigin::User` and `last_used == now`.
    /// - Pinned tabs come first, each group in document order (the strip's rule), so a document
    ///   that lists them otherwise is put right.
    /// - `strip.selected` is the tab `selected` points at, `None` when that is out of range or
    ///   `None`. A blank strip for an empty session is the app's job, not this function's.
    /// - **The selected tab is still a `Record`**, not `Active`: it has no web view yet.
    ///   `lifecycle::on_select` says `Wake` for it, and the engine (Task 13) applies that.
    pub fn restore(self, ids: &mut IdGen, now: Millis) -> Strip {
        // Built here, not through `Strip::insert_after_selected`, which looks for the tab among
        // the others and so costs a pass over the strip per tab. The strip's rules hold anyway:
        // ids are new (so unique), pins go first, `selected` is a tab that is there.
        let mut pins = Vec::new();
        let mut others = Vec::new();
        let mut selected = None;
        for (index, stored) in self.tabs.into_iter().enumerate() {
            let mut tab = Tab::new(ids.next_tab(), now);
            tab.life = Life::dormant(stored.url.as_ref());
            tab.url = stored.url;
            tab.title = stored.title;
            tab.pinned = stored.pinned;
            if self.selected == Some(index) {
                selected = Some(tab.id);
            }
            if tab.pinned {
                pins.push(tab);
            } else {
                others.push(tab);
            }
        }
        pins.append(&mut others);
        Strip {
            tabs: pins,
            selected,
            ..Strip::default()
        }
    }

    /// Reads a session from the bytes the store holds. Total: no input panics.
    ///
    /// - Not JSON, or not a JSON object (an array, `null`, a number, a string), or a `version`
    ///   that is missing, `0` or not a whole number, or `tabs` missing or not a list:
    ///   `Unreadable`.
    /// - `version` above `SESSION_VERSION`: `NewerVersion(version)`, before anything else is
    ///   looked at, since a later version may lay the rest out differently.
    /// - Each entry of `tabs` is read on its own, as `Settings` reads its fields, so one bad entry
    ///   costs that tab and not the session. **An entry is dropped** when it is not an object, or
    ///   its `url` is not a string that `SiteUrl::parse` accepts (a `javascript:` or `data:` URL,
    ///   garbage, a number), or is an `emblem:` URL that a session does not keep (a reader, or no
    ///   page at all). A missing or `null` `url` is a blank tab, not a bad one. A missing or
    ///   mistyped `title` or `pinned` takes its default (`""`, `false`). Unknown fields are
    ///   ignored.
    /// - URLs lose any credentials in the file.
    /// - `selected` follows its tab when entries before it are dropped. It is `None` when it is
    ///   missing, not a non-negative whole number, out of range, or points at a dropped entry.
    pub fn from_json(bytes: &[u8]) -> Result<SessionDoc, SessionError> {
        // `serde_json` stops at a nesting depth of 128, so hostile input is an error, not a
        // stack overflow.
        let value: Value = serde_json::from_slice(bytes).map_err(|_| SessionError::Unreadable)?;
        let Value::Object(mut object) = value else {
            return Err(SessionError::Unreadable);
        };
        match object.get("version").and_then(Value::as_u64) {
            None | Some(0) => return Err(SessionError::Unreadable),
            Some(v) if v > u64::from(SESSION_VERSION) => {
                return Err(SessionError::NewerVersion(
                    u32::try_from(v).unwrap_or(u32::MAX),
                ));
            }
            Some(_) => {}
        }
        let Some(Value::Array(entries)) = object.remove("tabs") else {
            return Err(SessionError::Unreadable);
        };
        let selected = object
            .get("selected")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok());

        let mut tabs = Vec::with_capacity(entries.len());
        let mut kept_selected = None;
        for (index, entry) in entries.into_iter().enumerate() {
            let Some(tab) = read_tab(entry) else {
                continue;
            };
            if selected == Some(index) {
                kept_selected = Some(tabs.len());
            }
            tabs.push(tab);
        }
        Ok(SessionDoc {
            version: SESSION_VERSION,
            tabs,
            selected: kept_selected,
        })
    }
}

/// Does a session keep a tab at `url`? Every web page and blank tab, and the internal pages
/// that stand on their own (`emblem://history`, `bookmarks`, `downloads`, `settings`, `hidden`). Not a
/// reader (`emblem://reader?tab=N`), which names a tab by an id that a restart does not keep, nor
/// an `emblem:` URL that is no page at all.
fn keeps(url: Option<&SiteUrl>) -> bool {
    match url {
        Some(url) if url.is_internal() => matches!(
            InternalPage::from_url(url),
            Some(
                InternalPage::History
                    | InternalPage::Bookmarks
                    | InternalPage::Downloads
                    | InternalPage::Settings
                    | InternalPage::Hidden
            )
        ),
        _ => true,
    }
}

/// The longest address a session keeps whole, in bytes: 32 KiB. A longer one is kept as its origin
/// (`SiteUrl::origin`), so a tab that a page took to a very long address (the web engine refuses
/// those over 2 MiB, which is still too big for a document of many tabs) cannot make the document
/// too large to write (`StoreError::TooLarge`, over 16 MiB) and stop every other tab from being
/// saved. History, bookmarks and the icon links already keep at most 2,048 bytes.
pub const MAX_SESSION_URL_BYTES: usize = 32 * 1024;

/// `url` without its username and password, or `None` if what is left will not parse (it always
/// does: the parts removed are not what the scheme check looks at). The fallback is a blank tab,
/// never a leak. An address over `MAX_SESSION_URL_BYTES` is its origin, which has none of either.
fn without_credentials(url: &SiteUrl) -> Option<SiteUrl> {
    // `None` for an address whose origin is over the limit too (a host of megabytes): a blank tab.
    let url = url.or_origin_over(MAX_SESSION_URL_BYTES)?;
    SiteUrl::parse(&url.display_without_credentials()).ok()
}

fn serialize_without_credentials<S: Serializer>(
    url: &Option<SiteUrl>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match url {
        Some(url) => serializer.serialize_str(&url.display_without_credentials()),
        None => serializer.serialize_none(),
    }
}

/// One entry of `tabs`, or `None` if it is to be dropped.
fn read_tab(entry: Value) -> Option<SessionTab> {
    // Not `serde`'s derive: it would read an array as a list of fields.
    let Value::Object(mut fields) = entry else {
        return None;
    };
    let url = match fields.remove("url") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(SiteUrl::parse(&text).ok()?),
        Some(_) => return None,
    };
    if !keeps(url.as_ref()) {
        return None;
    }
    let title = match fields.remove("title") {
        Some(Value::String(title)) => title,
        _ => String::new(),
    };
    let pinned = matches!(fields.remove("pinned"), Some(Value::Bool(true)));
    Some(SessionTab {
        url: url.as_ref().and_then(without_credentials),
        title,
        pinned,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::fixtures::{ids, strip, tab, url};
    use crate::tabs::{Life, TabOrigin, Transition, on_select};
    use emblem_primitives::TabId;

    fn pinned(mut t: Tab) -> Tab {
        t.pinned = true;
        t
    }

    fn with_url(mut t: Tab, u: &str) -> Tab {
        t.url = Some(url(u));
        t
    }

    fn titled(mut t: Tab, title: &str) -> Tab {
        t.title = title.to_owned();
        t
    }

    #[test]
    fn a_tab_on_a_very_long_address_is_kept_by_its_origin() {
        // `capture` keeps an address up to 32 KiB whole and a longer one as `scheme://host[:port]/`,
        // so one hostile tab can never make the document too big to write.
        let padded = |user: &str, len: usize| {
            let head = format!("https://{user}long.example:8443/p?q=");
            format!("{head}{}", "a".repeat(len - head.len()))
        };
        let long =
            |n: u64, user: &str, len: usize| with_url(tab(n, Life::Record, 0), &padded(user, len));
        let s = strip(
            vec![
                // 32 KiB exactly stays; one byte over is the origin; so is 20 MiB, credentials or not.
                long(1, "", 32 * 1024),
                long(2, "", 32 * 1024 + 1),
                long(3, "", 20 << 20),
                long(4, "user:pw@", 20 << 20),
            ],
            None,
        );
        let doc = SessionDoc::capture(&s);
        let kept = urls(&doc);
        assert_eq!(kept[0].as_deref().map(str::len), Some(32 * 1024));
        for other in &kept[1..] {
            assert_eq!(other.as_deref(), Some("https://long.example:8443/"));
        }
        // The written document is small, whatever the tabs were on, and no tab is lost.
        let written = serde_json::to_vec(&doc).unwrap();
        assert!(written.len() < 100 * 1024, "{} bytes", written.len());
        assert_eq!(doc.tabs.len(), 4);
    }

    /// WA-3: a tab on an address whose HOST is 20 MiB has an origin as long as the address: over the
    /// limit even as an origin, so the session keeps it as a blank tab, not as 20 MiB.
    #[test]
    fn a_tab_on_a_20_mib_host_is_kept_as_a_blank_tab() {
        let long = format!("https://{}.test/", "a".repeat(20 << 20));
        let s = strip(
            vec![
                with_url(tab(1, Life::Record, 0), "https://fine.example/page"),
                with_url(tab(2, Life::Record, 0), &long),
            ],
            None,
        );
        let doc = SessionDoc::capture(&s);
        assert_eq!(
            urls(&doc),
            [Some("https://fine.example/page".to_owned()), None]
        );
        let written = serde_json::to_vec(&doc).unwrap();
        assert!(written.len() < 1024, "{} bytes", written.len());
        assert_eq!(doc.tabs.len(), 2);
    }

    /// Reads a session from JSON text.
    fn read(text: &str) -> Result<SessionDoc, SessionError> {
        SessionDoc::from_json(text.as_bytes())
    }

    /// The urls of the document's tabs, as text.
    fn urls(doc: &SessionDoc) -> Vec<Option<String>> {
        doc.tabs
            .iter()
            .map(|t| t.url.as_ref().map(|u| u.as_str().to_owned()))
            .collect()
    }

    fn some(u: &str) -> Option<String> {
        Some(u.to_owned())
    }

    /// The strip's rules as `Strip` states them, for what `restore` builds.
    fn assert_strip_rules(s: &Strip) {
        let pins = s.tabs.iter().take_while(|t| t.pinned).count();
        assert!(s.tabs[pins..].iter().all(|t| !t.pinned), "pins first");
        let mut seen = ids(s);
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), s.tabs.len(), "ids are unique");
        assert!(s.selected.is_none_or(|id| s.position(id).is_some()));
    }

    #[test]
    fn capture_skips_private_and_bench() {
        let mut private = with_url(tab(2, Life::Background, 0), "https://private.example/");
        private.private = true;
        let mut bench = with_url(tab(3, Life::Background, 0), "https://bench.example/");
        bench.origin = TabOrigin::Bench;
        let mut both = with_url(tab(4, Life::Sleeping, 0), "https://both.example/");
        both.private = true;
        both.origin = TabOrigin::Bench;
        let s = strip(
            vec![
                with_url(tab(1, Life::Active, 0), "https://one.example/"),
                private,
                bench,
                both,
                with_url(tab(5, Life::Background, 0), "https://five.example/"),
            ],
            Some(1),
        );

        let doc = SessionDoc::capture(&s);

        assert_eq!(doc.version, 1);
        assert_eq!(
            urls(&doc),
            [some("https://one.example/"), some("https://five.example/")]
        );
        assert_eq!(doc.selected, Some(0));
        let json = serde_json::to_string(&doc).unwrap();
        assert!(!json.contains("private.example"), "{json}");
        assert!(!json.contains("bench.example"), "{json}");
        assert!(!json.contains("both.example"), "{json}");
    }

    #[test]
    fn capture_selection_is_the_place_among_the_kept_tabs() {
        let mut private = tab(1, Life::Background, 0);
        private.private = true;
        let s = strip(
            vec![
                private,
                tab(2, Life::Background, 0),
                tab(3, Life::Active, 0),
            ],
            Some(3),
        );
        // Tab 3 is the second kept tab, though it is the third in the strip.
        assert_eq!(SessionDoc::capture(&s).selected, Some(1));
    }

    #[test]
    fn capture_selected_private_tab_selects_nothing() {
        let mut private = tab(2, Life::Active, 0);
        private.private = true;
        let s = strip(vec![tab(1, Life::Background, 0), private], Some(2));
        let doc = SessionDoc::capture(&s);
        assert_eq!(doc.tabs.len(), 1);
        assert_eq!(doc.selected, None);
    }

    #[test]
    fn a_selected_reader_stands_for_the_page_it_reads() {
        // The reader is not kept, but quitting with it on screen should bring back the page it
        // reads, not whichever tab is first.
        let s = strip(
            vec![
                with_url(tab(1, Life::Background, 0), "https://one.example/"),
                with_url(tab(2, Life::Background, 0), "https://two.example/"),
                with_url(tab(3, Life::Active, 0), "emblem://reader?tab=2"),
            ],
            Some(3),
        );
        let doc = SessionDoc::capture(&s);
        assert_eq!(
            urls(&doc),
            [some("https://one.example/"), some("https://two.example/")]
        );
        assert_eq!(doc.selected, Some(1));
        // A reader of a tab that is gone, or private, selects nothing.
        let gone = strip(
            vec![
                with_url(tab(1, Life::Background, 0), "https://one.example/"),
                with_url(tab(3, Life::Active, 0), "emblem://reader?tab=9"),
            ],
            Some(3),
        );
        assert_eq!(SessionDoc::capture(&gone).selected, None);
        let mut private = with_url(tab(2, Life::Background, 0), "https://private.example/");
        private.private = true;
        let mut reader = with_url(tab(3, Life::Active, 0), "emblem://reader?tab=2");
        reader.private = true;
        let s = strip(vec![private, reader], Some(3));
        assert_eq!(SessionDoc::capture(&s).selected, None);
    }

    #[test]
    fn session_restores_internal_tabs() {
        let mut history = with_url(tab(2, Life::Internal, 0), "emblem://history");
        history.title = "History".to_owned();
        let settings = with_url(tab(3, Life::Internal, 0), "emblem://settings");
        let hidden = with_url(tab(5, Life::Internal, 0), "emblem://hidden");
        // A reader names a tab by its id, which a restart does not keep: it is left out. (It is a
        // web-view tab, not an internal page: it has a view while it is open.)
        let reader = with_url(tab(4, Life::Background, 0), "emblem://reader?tab=1");
        let s = strip(
            vec![
                with_url(tab(1, Life::Background, 0), "https://one.example/"),
                history,
                settings,
                reader,
                hidden,
            ],
            Some(2),
        );

        let doc = SessionDoc::capture(&s);
        assert_eq!(
            urls(&doc),
            [
                some("https://one.example/"),
                some("emblem://history"),
                some("emblem://settings"),
                some("emblem://hidden"),
            ]
        );
        assert_eq!(doc.selected, Some(1));

        // Through the bytes the store keeps, and back into a strip.
        let json = serde_json::to_string(&doc).unwrap();
        let back = SessionDoc::from_json(json.as_bytes()).unwrap();
        assert_eq!(back, doc);
        let mut ids = IdGen::new();
        let restored = back.restore(&mut ids, Millis(5));
        let lives: Vec<Life> = restored.tabs.iter().map(|t| t.life).collect();
        assert_eq!(
            lives,
            [Life::Record, Life::Internal, Life::Internal, Life::Internal],
            "an emblem:// tab comes back as Internal"
        );
        assert!(restored.tabs.iter().all(|t| t.surface.is_none()));
        let selected = restored.selected_tab().unwrap();
        assert_eq!(selected.title, "History");
        // The selected internal tab is not woken: it never gets a view.
        assert_eq!(on_select(None, selected), []);
    }

    #[test]
    fn a_file_with_an_unknown_or_reader_page_drops_that_tab() {
        let doc = read(
            r#"{"version":1,"tabs":[
                {"url":"emblem://reader?tab=2"},
                {"url":"emblem://reader"},
                {"url":"emblem://history/today"},
                {"url":"emblem://evil"},
                {"url":"emblem://downloads"}
            ],"selected":4}"#,
        )
        .unwrap();
        assert_eq!(urls(&doc), [some("emblem://downloads")]);
        assert_eq!(doc.selected, Some(0));
    }

    #[test]
    fn capture_of_an_empty_strip_is_an_empty_session() {
        let doc = SessionDoc::capture(&Strip::default());
        assert_eq!(doc.version, 1);
        assert!(doc.tabs.is_empty());
        assert_eq!(doc.selected, None);
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"version":1,"tabs":[],"selected":null}"#
        );
    }

    #[test]
    fn capture_strips_credentials() {
        let s = strip(
            vec![
                with_url(
                    tab(1, Life::Active, 0),
                    "https://alice:hunter2@bank.example/a?q=1",
                ),
                with_url(tab(2, Life::Background, 0), "http://bob@files.example/x"),
                with_url(tab(3, Life::Background, 0), "https://plain.example/"),
            ],
            Some(1),
        );

        let doc = SessionDoc::capture(&s);

        assert_eq!(
            urls(&doc),
            [
                some("https://bank.example/a?q=1"),
                some("http://files.example/x"),
                some("https://plain.example/"),
            ]
        );
        let json = serde_json::to_string(&doc).unwrap();
        for secret in ["hunter2", "alice", "bob", "@"] {
            assert!(!json.contains(secret), "{secret} in {json}");
        }
        // The original strip is not touched: navigation still has what it needs.
        assert_eq!(
            s.tabs[0].url.as_ref().map(SiteUrl::as_str),
            Some("https://alice:hunter2@bank.example/a?q=1")
        );
    }

    #[test]
    fn a_hand_built_document_still_writes_no_credentials() {
        let doc = SessionDoc {
            version: 1,
            tabs: vec![SessionTab {
                url: Some(url("https://alice:hunter2@bank.example/")),
                title: String::new(),
                pinned: false,
            }],
            selected: None,
        };
        let json = serde_json::to_string(&doc).unwrap();
        assert!(
            !json.contains("hunter2") && !json.contains("alice"),
            "{json}"
        );
        assert!(json.contains("https://bank.example/"), "{json}");
    }

    #[test]
    fn credentials_in_a_file_are_dropped_on_read() {
        let doc = read(
            r#"{"version":1,"tabs":[{"url":"https://alice:hunter2@bank.example/","title":"","pinned":false}]}"#,
        )
        .unwrap();
        assert_eq!(urls(&doc), [some("https://bank.example/")]);
    }

    #[test]
    fn round_trip_keeps_order_pins_selection() {
        let s = strip(
            vec![
                pinned(titled(
                    with_url(tab(10, Life::Background, 5), "https://mail.example/"),
                    "Mail",
                )),
                pinned(titled(
                    with_url(tab(11, Life::Sleeping, 6), "https://cal.example/"),
                    "Calendar",
                )),
                titled(
                    with_url(tab(12, Life::Active, 7), "https://news.example/a?b=1#c"),
                    "News",
                ),
                tab(13, Life::Background, 8),
                titled(
                    with_url(tab(14, Life::Background, 9), "about:blank"),
                    "Blank",
                ),
            ],
            Some(12),
        );
        let doc = SessionDoc::capture(&s);
        let json = serde_json::to_vec(&doc).unwrap();

        let back = SessionDoc::from_json(&json).unwrap();
        assert_eq!(back, doc);

        let restored = back.restore(&mut IdGen::new(), Millis(1000));
        assert_eq!(restored.tabs.len(), 5);
        let shape: Vec<_> = restored
            .tabs
            .iter()
            .map(|t| {
                (
                    t.url.as_ref().map(|u| u.as_str().to_owned()),
                    t.title.as_str(),
                    t.pinned,
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                (some("https://mail.example/"), "Mail", true),
                (some("https://cal.example/"), "Calendar", true),
                (some("https://news.example/a?b=1#c"), "News", false),
                (None, "", false),
                (some("about:blank"), "Blank", false),
            ]
        );
        // The selection is the same tab, under its new id.
        let picked = restored.selected_tab().unwrap();
        assert_eq!(picked.title, "News");
        assert_strip_rules(&restored);
    }

    #[test]
    fn wire_form_is_stable() {
        let s = strip(
            vec![
                pinned(titled(
                    with_url(tab(1, Life::Active, 0), "https://a.example/"),
                    "A",
                )),
                tab(2, Life::Background, 0),
            ],
            Some(1),
        );
        assert_eq!(
            serde_json::to_string(&SessionDoc::capture(&s)).unwrap(),
            concat!(
                r#"{"version":1,"tabs":["#,
                r#"{"url":"https://a.example/","title":"A","pinned":true},"#,
                r#"{"url":null,"title":"","pinned":false}],"#,
                r#""selected":0}"#
            )
        );
    }

    #[test]
    fn restore_makes_records() {
        let mut s = strip(
            vec![
                pinned(with_url(tab(1, Life::Background, 10), "https://a.example/")),
                with_url(tab(2, Life::Active, 20), "https://b.example/"),
                with_url(tab(3, Life::Sleeping, 30), "https://c.example/"),
                with_url(
                    tab(
                        4,
                        Life::Crashed {
                            auto_reloaded: true,
                        },
                        40,
                    ),
                    "https://d.example/",
                ),
            ],
            Some(2),
        );
        for t in &mut s.tabs {
            t.hold.audio = true;
            t.hold.keep_awake = true;
        }
        let doc = SessionDoc::capture(&s);

        let mut generator = IdGen::new();
        // Ids already issued are not reused.
        generator.next_tab();
        generator.next_tab();
        let restored = doc.restore(&mut generator, Millis(5000));

        assert_eq!(restored.tabs.len(), 4);
        for t in &restored.tabs {
            assert_eq!(t.life, Life::Record);
            assert_eq!(t.surface, None);
            assert!(!t.hold.any());
            assert!(!t.private);
            assert_eq!(t.origin, TabOrigin::User);
            assert_eq!(t.last_used, Millis(5000), "last_used is not persisted");
        }
        assert_eq!(ids(&restored), [3, 4, 5, 6]);
        assert!(restored.closed.is_empty());
        assert_strip_rules(&restored);
        assert_eq!(generator.next_tab(), TabId(7), "the generator moved on");

        // The selected tab is the second one, still a Record that `on_select` will wake.
        let picked = restored.selected_tab().unwrap();
        assert_eq!(picked.id, TabId(4));
        assert_eq!(picked.life, Life::Record);
        assert_eq!(on_select(None, picked), [Transition::Wake(picked.id)]);
    }

    #[test]
    fn restore_puts_pinned_tabs_first() {
        let tab_of = |u: &str, pinned: bool| SessionTab {
            url: Some(url(u)),
            title: String::new(),
            pinned,
        };
        let doc = SessionDoc {
            version: 1,
            tabs: vec![
                tab_of("https://a.example/", false),
                tab_of("https://b.example/", true),
                tab_of("https://c.example/", false),
                tab_of("https://d.example/", true),
            ],
            selected: Some(2),
        };
        let restored = doc.restore(&mut IdGen::new(), Millis(0));
        let order: Vec<_> = restored
            .tabs
            .iter()
            .map(|t| t.url.as_ref().unwrap().host_str().unwrap().to_owned())
            .collect();
        assert_eq!(order, ["b.example", "d.example", "a.example", "c.example"]);
        assert_strip_rules(&restored);
        // The selection followed its tab ("c") through the reorder.
        assert_eq!(restored.selected_tab().unwrap().host(), Some("c.example"));
    }

    #[test]
    fn restore_clamps_a_bad_selection_to_none() {
        let two = |selected| SessionDoc {
            version: 1,
            tabs: vec![
                SessionTab {
                    url: None,
                    title: String::new(),
                    pinned: false,
                };
                2
            ],
            selected,
        };
        assert!(
            two(Some(1))
                .restore(&mut IdGen::new(), Millis(0))
                .selected
                .is_some()
        );
        assert_eq!(
            two(Some(2)).restore(&mut IdGen::new(), Millis(0)).selected,
            None
        );
        assert_eq!(
            two(Some(usize::MAX))
                .restore(&mut IdGen::new(), Millis(0))
                .selected,
            None
        );
        assert_eq!(
            two(None).restore(&mut IdGen::new(), Millis(0)).selected,
            None
        );
        // An empty session is an empty strip with nothing selected.
        let empty = SessionDoc {
            version: 1,
            tabs: Vec::new(),
            selected: Some(0),
        };
        let restored = empty.restore(&mut IdGen::new(), Millis(0));
        assert!(restored.tabs.is_empty());
        assert_eq!(restored.selected, None);
    }

    #[test]
    fn session_rejects_newer_version() {
        assert_eq!(
            read(r#"{"version":2,"tabs":[]}"#),
            Err(SessionError::NewerVersion(2))
        );
        // Nothing else is looked at, so a layout from the future is still a newer version.
        assert_eq!(
            read(r#"{"version":7,"windows":{"a":[1,2]}}"#),
            Err(SessionError::NewerVersion(7))
        );
        // Too big for a u32 saturates.
        assert_eq!(
            read(r#"{"version":18446744073709551615}"#),
            Err(SessionError::NewerVersion(u32::MAX))
        );
    }

    #[test]
    fn missing_or_zero_version_is_unreadable() {
        for text in [
            r#"{"tabs":[]}"#,
            r#"{"version":0,"tabs":[]}"#,
            r#"{"version":null,"tabs":[]}"#,
            r#"{"version":"1","tabs":[]}"#,
            r#"{"version":1.5,"tabs":[]}"#,
            r#"{"version":-1,"tabs":[]}"#,
            r#"{"version":true,"tabs":[]}"#,
            r#"{"version":[1],"tabs":[]}"#,
        ] {
            assert_eq!(read(text), Err(SessionError::Unreadable), "{text}");
        }
    }

    #[test]
    fn garbage_is_unreadable() {
        for bytes in [
            &b""[..],
            b"   ",
            b"not json",
            b"{",
            b"{\"version\":1,\"tabs\":[",
            b"\xff\xfe\x00\x01",
            b"\0\0\0\0",
            b"{\"version\":1,\"tabs\":[]} trailing",
        ] {
            assert_eq!(
                SessionDoc::from_json(bytes),
                Err(SessionError::Unreadable),
                "{bytes:?}"
            );
        }
    }

    #[test]
    fn a_record_that_is_not_an_object_is_unreadable() {
        for text in [
            "[]",
            "[1,2,3]",
            r#"[{"version":1,"tabs":[]}]"#,
            r#"[1,[]]"#,
            "null",
            "42",
            "1",
            "true",
            r#""version""#,
        ] {
            assert_eq!(read(text), Err(SessionError::Unreadable), "{text}");
        }
    }

    #[test]
    fn deeply_nested_input_is_unreadable_not_a_crash() {
        let deep = format!("{}{}", "[".repeat(200_000), "]".repeat(200_000));
        assert_eq!(read(&deep), Err(SessionError::Unreadable));
        let deep_tab = format!(
            r#"{{"version":1,"tabs":[{{"url":null,"title":{}{}}}]}}"#,
            "[".repeat(200_000),
            "]".repeat(200_000)
        );
        assert_eq!(read(&deep_tab), Err(SessionError::Unreadable));
    }

    #[test]
    fn tabs_must_be_a_list() {
        for text in [
            r#"{"version":1}"#,
            r#"{"version":1,"tabs":null}"#,
            r#"{"version":1,"tabs":{}}"#,
            r#"{"version":1,"tabs":"x"}"#,
            r#"{"version":1,"tabs":3}"#,
        ] {
            assert_eq!(read(text), Err(SessionError::Unreadable), "{text}");
        }
        let empty = read(r#"{"version":1,"tabs":[]}"#).unwrap();
        assert!(empty.tabs.is_empty());
        assert_eq!(empty.selected, None);
    }

    #[test]
    fn bad_tab_url_drops_only_that_tab() {
        let doc = read(
            r#"{"version":1,"selected":3,"tabs":[
                {"url":"https://one.example/","title":"One","pinned":true},
                {"url":"javascript:alert(1)","title":"Evil","pinned":false},
                {"url":"https://two.example/","title":"Two","pinned":false},
                {"url":"not a url","title":"Junk","pinned":false},
                {"url":"https://three.example/","title":"Three","pinned":false},
                {"url":"data:text/html,hi"},
                {"url":"ftp://h.example/"},
                {"url":42},
                {"url":["https://x.example/"]},
                {"url":{"href":"https://x.example/"}},
                {"url":true},
                {"url":""}
            ]}"#,
        )
        .unwrap();

        let titles: Vec<_> = doc.tabs.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["One", "Two", "Three"]);
        assert!(doc.tabs[0].pinned);
        assert_eq!(
            urls(&doc),
            [
                some("https://one.example/"),
                some("https://two.example/"),
                some("https://three.example/")
            ]
        );
        // `selected` was entry 3 ("Junk"), which is gone.
        assert_eq!(doc.selected, None);
    }

    #[test]
    fn selection_follows_its_tab_when_earlier_entries_are_dropped() {
        let doc = read(
            r#"{"version":1,"selected":4,"tabs":[
                {"url":"https://one.example/"},
                {"url":"javascript:1"},
                {"url":"https://two.example/"},
                {"url":"nope"},
                {"url":"https://three.example/"},
                {"url":"https://four.example/"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(doc.tabs.len(), 4);
        assert_eq!(doc.selected, Some(2));
        let restored = doc.restore(&mut IdGen::new(), Millis(0));
        assert_eq!(
            restored.selected_tab().unwrap().host(),
            Some("three.example")
        );
    }

    #[test]
    fn a_tab_entry_that_is_not_an_object_is_dropped() {
        let doc = read(
            r#"{"version":1,"tabs":[
                null, 7, "https://x.example/", [], ["https://x.example/","t",true], true,
                {"url":"https://ok.example/","title":"Ok"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(urls(&doc), [some("https://ok.example/")]);
    }

    #[test]
    fn blank_and_partial_tab_entries_are_read_not_dropped() {
        let doc = read(
            r#"{"version":1,"tabs":[
                {"url":null,"title":"New","pinned":false},
                {"title":"No url"},
                {},
                {"url":"https://a.example/","title":7,"pinned":"yes"},
                {"url":"https://b.example/","title":null,"pinned":null,"future":[1,2]}
            ]}"#,
        )
        .unwrap();
        let shape: Vec<_> = doc
            .tabs
            .iter()
            .map(|t| (t.url.is_some(), t.title.as_str(), t.pinned))
            .collect();
        assert_eq!(
            shape,
            [
                (false, "New", false),
                (false, "No url", false),
                (false, "", false),
                (true, "", false),
                (true, "", false),
            ]
        );
    }

    #[test]
    fn selected_that_is_unusable_is_none() {
        for selected in [
            "2",
            "99",
            "18446744073709551615",
            "-1",
            "1.5",
            "null",
            r#""0""#,
            "true",
            "[0]",
            "{}",
        ] {
            let text = format!(
                r#"{{"version":1,"selected":{selected},"tabs":[{{"url":null}},{{"url":null}}]}}"#
            );
            assert_eq!(read(&text).unwrap().selected, None, "{selected}");
        }
        // Missing too.
        assert_eq!(
            read(r#"{"version":1,"tabs":[{"url":null}]}"#)
                .unwrap()
                .selected,
            None
        );
        // And in range is kept.
        assert_eq!(
            read(r#"{"version":1,"selected":1,"tabs":[{"url":null},{"url":null}]}"#)
                .unwrap()
                .selected,
            Some(1)
        );
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let doc = read(
            r#"{"version":1,"future":{"a":1},"tabs":[{"url":"https://a.example/","icon":"x"}],"selected":0}"#,
        )
        .unwrap();
        assert_eq!(doc.tabs.len(), 1);
        assert_eq!(doc.selected, Some(0));
        assert_eq!(doc.version, 1);
    }

    #[test]
    fn errors_say_what_happened() {
        assert_eq!(
            SessionError::Unreadable.to_string(),
            "the session document is unreadable"
        );
        assert!(
            SessionError::NewerVersion(3)
                .to_string()
                .contains("newer version (3)")
        );
    }
}
