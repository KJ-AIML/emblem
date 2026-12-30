//! The session document: what comes back after a restart.
//!
//! `SessionDoc::capture` turns a `Strip` into a small document (URL, title, pinned, in order, and
//! which tab was selected); `from_json` reads one back and `restore` turns it into a `Strip`.
//!
//! **Spaces (P5).** The document keeps `tabs` and `selected` as the CURRENT space's, so an older
//! build, and a document written before spaces, still read and write as they did. It adds
//! `current_space` (which space those tabs are in) and `spaces` (the tabs of each parked space, by
//! space id, `SessionSpace`), written only when there is something to say (a person with one space
//! has a document byte for byte as before; `SESSION_VERSION` stays 1, and a reader ignores fields
//! it does not know). `capture_all` writes the whole state; `restore_spaces` makes a strip for each
//! space the person has, and no web view for any of them (R1: a restored tab is a `Record`).
//!
//! What a session keeps, and what it does not:
//! - **Private and bench tabs are left out** (R4, `Tab::persistence() == Never`), in every space.
//! - **No credentials.** Every URL goes in with `user:pass@` removed, in memory (`capture`) and
//!   on the wire (`SessionTab` serialises through `display_without_credentials`), so a session
//!   never has a password in it, however the document was built.
//! - **Not kept at all:** `last_used` (a restored tab starts at `now`), the life, the surface and
//!   the holds (a restored tab is a `Record`, or `Internal` for an `emblem://` page), and the
//!   closed-tab list.
//! - **Internal pages** are kept by their URL (`emblem://history`, ...) and come back as
//!   `Life::Internal`, never with a web view. A reader tab (`emblem://reader?tab=N`) is not kept:
//!   it names a tab by an id that only lasts one run. Neither is the Welcome page
//!   (`emblem://welcome`): it is shown once.
//! - **Split view (#28).** `splits` (the document's, and each space's) names each pair by the places
//!   of its pages among that strip's SAVED tabs, so a private or bench tab before it does not count
//!   and a pair with a page that is not saved is not written. Absent when there is no pair: such a
//!   document is byte for byte what it was before. 0.1.3 ignores the field and keeps both tabs.
//! - **Several windows (#29).** The document's own tabs and spaces are those of the window that has
//!   been open the longest (`windows[..]` holds the others, in the order they opened, and `front`
//!   which of them was in front), so a build that knows one window reads a real one. A document of
//!   one window is byte for byte what it was before.
//!
//! Reading never crashes (Review Focus 1). `from_json` returns `SessionError::Unreadable` for
//! bytes that are not a session and `SessionError::NewerVersion` for one a later Emblem wrote, so
//! the store (Task 10) can set the file aside instead of overwriting it. `SessionDoc` is
//! `Serialize` only: there is no `Deserialize`, so `from_json` is the one way in and its version
//! check cannot be skipped.

use std::collections::BTreeMap;

use emblem_primitives::{IdGen, Millis, SiteUrl, SpaceId, TabId};
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::Persistence;
use crate::browser_windows::{WindowFrame, WindowView};
use crate::internal::InternalPage;
use crate::spaces::Spaces;
use crate::state::BrowserState;
use crate::tabs::{Life, PAIR_EVEN, Strip, Tab};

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
    /// The name the person gave the tab (P3e); `None` (and not written) for a tab with none. An
    /// older document has no such field and loads with `None`; the format stamp is unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The person muted the tab (#6). Written only when it is, so a document with no muted tab is
    /// the one an older Emblem wrote.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
}

fn is_columns(axis: &crate::tabs::SplitAxis) -> bool {
    *axis == crate::tabs::SplitAxis::Columns
}

/// A split-view pair (#28) as the session keeps it: indices into the same strip's SAVED `tabs`
/// (after private, bench and unkept tabs are left out), the first page's share, and the axis
/// (written only when `Rows`, so `Columns` documents stay byte-identical).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SessionPair {
    pub left: usize,
    pub right: usize,
    pub permille: u16,
    #[serde(default, skip_serializing_if = "is_columns")]
    pub axis: crate::tabs::SplitAxis,
}

/// The persisted tabs of one parked space: the same fields as the document's own, for the
/// space `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionSpace {
    pub id: SpaceId,
    pub tabs: Vec<SessionTab>,
    /// An index into `tabs`, as for the document's own.
    pub selected: Option<usize>,
    /// The space's split-view pairs, as for the document's own. Not written when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub splits: Vec<SessionPair>,
}

/// One window (#29) as the session keeps it: the fields the document has for the first one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionWindow {
    /// The space it shows, whose tabs are `tabs`.
    pub current_space: SpaceId,
    pub tabs: Vec<SessionTab>,
    /// An index into `tabs`, as for the document's own.
    pub selected: Option<usize>,
    /// Its tabs in the other spaces.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spaces: Vec<SessionSpace>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub splits: Vec<SessionPair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<WindowFrame>,
}

impl Default for SessionWindow {
    /// A window with no tab, of the first space.
    fn default() -> SessionWindow {
        SessionWindow {
            current_space: SpaceId::FIRST,
            tabs: Vec::new(),
            selected: None,
            spaces: Vec::new(),
            splits: Vec::new(),
            frame: None,
        }
    }
}

impl SessionWindow {
    /// The window `view`: every tab of it that is kept (`SessionDoc::capture_all`'s rules).
    pub fn capture(view: &WindowView<'_>, known: &Spaces) -> SessionWindow {
        let shown = SessionDoc::capture(view.strip);
        SessionWindow {
            current_space: view.space,
            tabs: shown.tabs,
            selected: shown.selected,
            splits: shown.splits,
            spaces: view
                .parked
                .iter()
                .filter(|(id, _)| **id != view.space && known.get(**id).is_some())
                .map(|(id, strip)| {
                    let one = SessionDoc::capture(strip);
                    SessionSpace {
                        id: *id,
                        tabs: one.tabs,
                        selected: one.selected,
                        splits: one.splits,
                    }
                })
                .filter(|space| !space.tabs.is_empty())
                .collect(),
            frame: view.frame,
        }
    }

    /// Has it no tab at all to bring back? (A window of private tabs only, R4.)
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty() && self.spaces.is_empty()
    }
}

/// The session: the persisted tabs in strip order (pinned first) and which one was selected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionDoc {
    /// `SESSION_VERSION`.
    pub version: u32,
    /// The tabs of the CURRENT space (`current_space`), so a build that knows no spaces reads what
    /// it always did.
    pub tabs: Vec<SessionTab>,
    /// An index into `tabs`; `None` when no tab was selected or the selected tab is not kept
    /// (a private or bench tab).
    pub selected: Option<usize>,
    /// The space `tabs` belong to. Not written for the first space (a document from before spaces
    /// has none and means the first).
    #[serde(skip_serializing_if = "is_first_space")]
    pub current_space: SpaceId,
    /// The tabs of the spaces that are not current, by space id, only those that have a tab to keep.
    /// Not written when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spaces: Vec<SessionSpace>,
    /// The current space's split-view pairs (#28), by index into `tabs`. Not written when there
    /// are none, so a document without a pair is byte for byte what it was before split view.
    /// `capture` writes a pair only when both its pages are saved (R4); `from_json` drops a bad
    /// entry; `restore` keeps the pairs that hold.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub splits: Vec<SessionPair>,
    /// Where the window was (#29). Not written while it is not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<WindowFrame>,
    /// The other windows (#29). Not written when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<SessionWindow>,
    /// Which of `windows` was in front; `None` (and not written) for the document's own window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub front: Option<usize>,
}

fn is_first_space(id: &SpaceId) -> bool {
    *id == SpaceId::FIRST
}

impl Default for SessionDoc {
    /// A document with no tab, of the first space.
    fn default() -> SessionDoc {
        SessionDoc {
            version: SESSION_VERSION,
            tabs: Vec::new(),
            selected: None,
            current_space: SpaceId::FIRST,
            spaces: Vec::new(),
            splits: Vec::new(),
            frame: None,
            windows: Vec::new(),
            front: None,
        }
    }
}

/// What `SessionDoc::restore_spaces` makes: a strip for each space that has a tab to restore, and
/// the space to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredSpaces {
    /// The space the saved current space stands for (the first one when it is gone).
    pub current: SpaceId,
    /// A strip of `Record` tabs for each space that has any, by space.
    pub strips: BTreeMap<SpaceId, Strip>,
}

impl SessionDoc {
    /// The session of `strip`: every tab whose `persistence()` is `Always`, in order, with its
    /// URL (credentials removed), title and pin. `selected` is the selected tab's place among
    /// them, or `None` when the selected tab is not kept; a selected reader tab (not kept) stands
    /// for the tab it reads, when that is kept.
    ///
    /// This is the session of one strip, as of the first space alone (`current_space` is the first
    /// space, no others): `capture_all` is the one for a state that has spaces.
    pub fn capture(strip: &Strip) -> SessionDoc {
        let mut tabs = Vec::new();
        let mut selected = None;
        // Where each kept tab went among the saved ones, for the pairs.
        let mut saved_at: BTreeMap<TabId, usize> = BTreeMap::new();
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
            if !strip.splits.is_empty() {
                saved_at.insert(tab.id, tabs.len());
            }
            tabs.push(SessionTab {
                url: tab.url.as_ref().and_then(without_credentials),
                title: tab.title.clone(),
                pinned: tab.pinned,
                name: tab.name.clone(),
                muted: tab.muted,
            });
        }
        // A pair is written only when both its pages are (R4: a private pair never is), by their
        // places among the saved tabs.
        let splits = strip
            .splits
            .iter()
            .filter_map(|pair| {
                let left = *saved_at.get(&pair.left)?;
                let right = *saved_at.get(&pair.right)?;
                (left.checked_add(1) == Some(right)).then_some(SessionPair {
                    left,
                    right,
                    permille: pair.permille,
                    axis: pair.axis,
                })
            })
            .collect();
        SessionDoc {
            version: SESSION_VERSION,
            tabs,
            selected,
            splits,
            ..SessionDoc::default()
        }
    }

    /// The session of the whole state: the current space's tabs as `tabs` and `selected`
    /// (`current_space` says which space that is), and the tabs of each parked space under its id,
    /// every one as `capture` makes it (private and bench tabs left out, credentials removed). A space
    /// with nothing to keep leaves no entry, and neither does a strip parked under a space the list
    /// does not have.
    ///
    /// Of several windows (#29) that is the one open the longest, whichever is in front; the others
    /// are `windows`. A window with nothing to keep leaves no entry (its private tabs leave no trace,
    /// R4), and should it be the first one, the next takes its place. The saved windows that are not
    /// open (`Windows::dormant`) follow, unchanged.
    pub fn capture_all(state: &BrowserState) -> SessionDoc {
        let views = state.window_views();
        let mut windows: Vec<(bool, SessionWindow)> = views
            .iter()
            .map(|view| {
                (
                    view.id == state.windows.front(),
                    SessionWindow::capture(view, &state.spaces),
                )
            })
            .collect();
        if windows.iter().any(|(_, w)| !w.is_empty()) {
            windows.retain(|(_, w)| !w.is_empty());
        } else {
            windows.truncate(1);
        }
        let front = windows.iter().position(|(front, _)| *front);
        let mut windows = windows.into_iter().map(|(_, w)| w);
        let first = windows.next().unwrap_or_default();
        SessionDoc {
            windows: windows
                .chain(state.windows.dormant().iter().cloned())
                .collect(),
            front: front.and_then(|i| i.checked_sub(1)),
            ..SessionDoc::of_window(first)
        }
    }

    /// The document of one window.
    fn of_window(window: SessionWindow) -> SessionDoc {
        SessionDoc {
            tabs: window.tabs,
            selected: window.selected,
            current_space: window.current_space,
            spaces: window.spaces,
            splits: window.splits,
            frame: window.frame,
            ..SessionDoc::default()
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
        restore_strip(self.tabs, self.selected, &self.splits, ids, now)
    }

    /// A strip for each of the person's spaces (`known`) that has tabs to restore, each as `restore`
    /// makes one, with fresh tab ids from `ids` (in the order of the list of spaces). No tab has a
    /// view, in any space: only the one the engine selects and wakes gets one (R1).
    ///
    /// - The space to open is `current_space` when `known` has it, else the first space.
    /// - A document from before spaces has no `current_space` and no `spaces`: all of it is the first
    ///   space's.
    /// - Nothing is lost when the file and the list of spaces disagree: the tabs of a space that
    ///   `known` does not have (one that was deleted, or a list that could not be read) go to the
    ///   first space, after its own, in the order the document has them (the saved current space's
    ///   first). The selection is the first space's own, or that of the first such group when the
    ///   first space has none.
    ///
    /// This is the document's own window; each of `windows` is restored the same way
    /// (`SessionWindow::restore_spaces`).
    pub fn restore_spaces(self, ids: &mut IdGen, now: Millis, known: &Spaces) -> RestoredSpaces {
        let current = known
            .get(self.current_space)
            .map_or(SpaceId::FIRST, |space| space.id);
        let mut groups = vec![Group {
            id: self.current_space,
            tabs: self.tabs,
            selected: self.selected,
            splits: self.splits,
        }];
        groups.extend(self.spaces.into_iter().map(|s| Group {
            id: s.id,
            tabs: s.tabs,
            selected: s.selected,
            splits: s.splits,
        }));
        let mut per_space: BTreeMap<SpaceId, Group> = BTreeMap::new();
        let mut orphans = Vec::new();
        for group in groups {
            if known.get(group.id).is_none() {
                orphans.push(group);
            } else {
                // The first group of a space is the one that counts (a repeat adds nothing).
                per_space.entry(group.id).or_insert(group);
            }
        }
        for orphan in orphans {
            let home = per_space.entry(SpaceId::FIRST).or_insert(Group {
                id: SpaceId::FIRST,
                tabs: Vec::new(),
                selected: None,
                splits: Vec::new(),
            });
            if home.tabs.is_empty() {
                home.selected = orphan.selected;
            }
            // Its pairs follow its tabs to their new places.
            let offset = home.tabs.len();
            home.splits
                .extend(orphan.splits.iter().filter_map(|p| p.shifted(offset)));
            home.tabs.extend(orphan.tabs);
        }
        let mut strips = BTreeMap::new();
        for space in known.list() {
            if let Some(group) = per_space.remove(&space.id)
                && !group.tabs.is_empty()
            {
                strips.insert(
                    space.id,
                    restore_strip(group.tabs, group.selected, &group.splits, ids, now),
                );
            }
        }
        RestoredSpaces { current, strips }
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
    /// - `current_space` is the first space when it is missing or not a whole number. `spaces` is read
    ///   an entry at a time, tabs as above: an entry with no whole-number `id` or no `tabs` list,
    ///   one that is not an object, a repeat of an id and an entry for `current_space` itself (its
    ///   tabs are the document's own) are dropped; `spaces` that is not a list is none.
    /// - `windows` is read an entry at a time, each as the document's own fields are: one that is not
    ///   an object, has no `tabs` list or keeps no tab is dropped, and `front` follows its window. A
    ///   `frame` that is not four numbers of a window (`WindowFrame::sane`) is none.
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
        let own = read_window(&mut object).ok_or(SessionError::Unreadable)?;
        // The other windows (#29), an entry at a time. A document from before them has none.
        let front = object.get("front").and_then(read_index);
        let mut windows = Vec::new();
        let mut kept_front = None;
        if let Some(Value::Array(entries)) = object.remove("windows") {
            for (index, entry) in entries.into_iter().enumerate() {
                let Value::Object(mut fields) = entry else {
                    continue;
                };
                let Some(window) = read_window(&mut fields).filter(|w| !w.is_empty()) else {
                    continue;
                };
                if front == Some(index) {
                    kept_front = Some(windows.len());
                }
                windows.push(window);
            }
        }
        Ok(SessionDoc {
            windows,
            front: kept_front,
            ..SessionDoc::of_window(own)
        })
    }
}

impl SessionWindow {
    /// `SessionDoc::restore_spaces` for this window.
    pub fn restore_spaces(self, ids: &mut IdGen, now: Millis, known: &Spaces) -> RestoredSpaces {
        SessionDoc::of_window(self).restore_spaces(ids, now, known)
    }
}

/// The strip of `tabs` as `restore` makes it: every tab a `Record` (`Internal` for an internal
/// page) with a new id from `ids`, pinned tabs first, `selected` the tab that index pointed at.
fn restore_strip(
    tabs: Vec<SessionTab>,
    selected_index: Option<usize>,
    splits: &[SessionPair],
    ids: &mut IdGen,
    now: Millis,
) -> Strip {
    // Built here, not through `Strip::insert_after_selected`, which looks for the tab among
    // the others and so costs a pass over the strip per tab. The strip's rules hold anyway:
    // ids are new (so unique), pins go first, `selected` is a tab that is there.
    let mut pins = Vec::new();
    let mut others = Vec::new();
    let mut selected = None;
    // The new id of the tab at each place of the document, for the pairs.
    let mut id_at = Vec::with_capacity(tabs.len());
    for (index, stored) in tabs.into_iter().enumerate() {
        let mut tab = Tab::new(ids.next_tab(), now);
        id_at.push(tab.id);
        tab.life = Life::dormant(stored.url.as_ref());
        tab.url = stored.url;
        tab.title = stored.title;
        tab.pinned = stored.pinned;
        tab.name = stored.name;
        tab.muted = stored.muted;
        if selected_index == Some(index) {
            selected = Some(tab.id);
        }
        if tab.pinned {
            pins.push(tab);
        } else {
            others.push(tab);
        }
    }
    pins.append(&mut others);
    let mut strip = Strip {
        tabs: pins,
        selected,
        ..Strip::default()
    };
    // Only the pairs that hold in the strip as it is now come back (`Strip::make_pair` refuses the
    // rest: a pin, an internal page, pages the pins' move set apart, a page in a pair already).
    for pair in splits {
        if let (Some(left), Some(right)) = (id_at.get(pair.left), id_at.get(pair.right)) {
            strip.make_pair_with_axis(*left, *right, pair.permille, pair.axis);
        }
    }
    strip
}

/// One space's part of a document, on its way to a strip (`SessionDoc::restore_spaces`).
struct Group {
    id: SpaceId,
    tabs: Vec<SessionTab>,
    selected: Option<usize>,
    splits: Vec<SessionPair>,
}

impl SessionPair {
    /// The pair with both places moved on by `offset` (its tabs were put after `offset` others).
    fn shifted(&self, offset: usize) -> Option<SessionPair> {
        Some(SessionPair {
            left: self.left.checked_add(offset)?,
            right: self.right.checked_add(offset)?,
            permille: self.permille,
            axis: self.axis,
        })
    }
}

/// Does a session keep a tab at `url`? Every web page and blank tab, and the internal pages
/// that stand on their own (`emblem://history`, `bookmarks`, `downloads`, `settings`, `hidden`,
/// `passwords`). Not the Welcome page (`emblem://welcome`), which is shown once and is not brought
/// back by a relaunch, nor a reader (`emblem://reader?tab=N`), which names a tab by an id that a restart does not keep, nor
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
                    | InternalPage::Passwords
            )
        ),
        // The Welcome page and a reader are not kept (see above).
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

/// The fields one window has, of the document itself or of an entry of `windows`. `None` with no
/// `tabs` list.
fn read_window(object: &mut serde_json::Map<String, Value>) -> Option<SessionWindow> {
    let Some(Value::Array(entries)) = object.remove("tabs") else {
        return None;
    };
    let selected = object.get("selected").and_then(read_index);
    let (tabs, selected, kept_at) = read_tabs(entries, selected);
    let splits = read_splits(object.get("splits"), &kept_at);
    // The spaces (P5): a document from before them has neither field. A `current_space` that
    // is not a whole number is the first space; `spaces` that is not a list is none.
    let current_space = object
        .get("current_space")
        .and_then(Value::as_u64)
        .map_or(SpaceId::FIRST, SpaceId::from_raw);
    let mut spaces: Vec<SessionSpace> = Vec::new();
    if let Some(Value::Array(entries)) = object.remove("spaces") {
        for entry in entries {
            let Some(space) = read_space(entry) else {
                continue;
            };
            // The current space's tabs are the window's own, and a space is listed once.
            if space.id != current_space && !spaces.iter().any(|s| s.id == space.id) {
                spaces.push(space);
            }
        }
    }
    let frame = object
        .remove("frame")
        .and_then(|value| serde_json::from_value::<WindowFrame>(value).ok())
        .filter(WindowFrame::sane);
    Some(SessionWindow {
        current_space,
        tabs,
        selected,
        spaces,
        splits,
        frame,
    })
}

/// `selected` as an index: a non-negative whole number that fits a `usize`.
fn read_index(value: &Value) -> Option<usize> {
    value.as_u64().and_then(|n| usize::try_from(n).ok())
}

/// Each entry of a `tabs` list read on its own (`read_tab`), where `selected` ended up among
/// the entries that were kept, and where each entry went (`None` for a dropped one).
fn read_tabs(
    entries: Vec<Value>,
    selected: Option<usize>,
) -> (Vec<SessionTab>, Option<usize>, Vec<Option<usize>>) {
    let mut tabs = Vec::with_capacity(entries.len());
    let mut kept_selected = None;
    let mut kept_at = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        let Some(tab) = read_tab(entry) else {
            kept_at.push(None);
            continue;
        };
        if selected == Some(index) {
            kept_selected = Some(tabs.len());
        }
        kept_at.push(Some(tabs.len()));
        tabs.push(tab);
    }
    (tabs, kept_selected, kept_at)
}

/// The `splits` of a document or a space (#28), read an entry at a time, with their places moved to
/// the kept tabs (`kept_at`, from `read_tabs`). An entry is dropped when it is not an object, its
/// `left` or `right` is not a whole number, they are not next to each other in the document
/// (`right == left + 1`), either names an entry that is out of range or was dropped, or either
/// place is in an earlier pair. A missing or bad `permille` is an even split; any other is clamped.
/// `splits` that is not a list is none. (Whether the pair holds in the strip, a pin, an internal
/// page, is for `restore` to say.)
fn read_splits(value: Option<&Value>, kept_at: &[Option<usize>]) -> Vec<SessionPair> {
    let Some(Value::Array(entries)) = value else {
        return Vec::new();
    };
    let mut pairs: Vec<SessionPair> = Vec::new();
    for entry in entries {
        let Value::Object(fields) = entry else {
            continue;
        };
        let (Some(left), Some(right)) = (
            fields.get("left").and_then(read_index),
            fields.get("right").and_then(read_index),
        ) else {
            continue;
        };
        if left.checked_add(1) != Some(right) {
            continue;
        }
        let (Some(Some(left)), Some(Some(right))) = (kept_at.get(left), kept_at.get(right)) else {
            continue;
        };
        let (left, right) = (*left, *right);
        if pairs
            .iter()
            .any(|p| [p.left, p.right].iter().any(|i| *i == left || *i == right))
        {
            continue;
        }
        let permille = fields
            .get("permille")
            .and_then(Value::as_u64)
            .map_or(PAIR_EVEN, |p| {
                crate::tabs::split::clamp_permille(u16::try_from(p).unwrap_or(u16::MAX))
            });
        let axis = match fields.get("axis").and_then(Value::as_str) {
            Some("rows") => crate::tabs::SplitAxis::Rows,
            _ => crate::tabs::SplitAxis::Columns,
        };
        pairs.push(SessionPair {
            left,
            right,
            permille,
            axis,
        });
    }
    pairs
}

/// One entry of `spaces`, or `None` if it is to be dropped: not an object, no whole-number `id`, or
/// no `tabs` list. Its tabs are read as the document's own are.
fn read_space(entry: Value) -> Option<SessionSpace> {
    let Value::Object(mut fields) = entry else {
        return None;
    };
    let id = SpaceId::from_raw(fields.get("id").and_then(Value::as_u64)?);
    let Some(Value::Array(entries)) = fields.remove("tabs") else {
        return None;
    };
    let selected = fields.get("selected").and_then(read_index);
    let (tabs, selected, kept_at) = read_tabs(entries, selected);
    let splits = read_splits(fields.get("splits"), &kept_at);
    Some(SessionSpace {
        id,
        tabs,
        selected,
        splits,
    })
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
    // A name that is not a string, or nothing once cleaned, is no name.
    let name = match fields.remove("name") {
        Some(Value::String(name)) => crate::tabs::clean_tab_name(&name),
        _ => None,
    };
    let muted = matches!(fields.remove("muted"), Some(Value::Bool(true)));
    Some(SessionTab {
        url: url.as_ref().and_then(without_credentials),
        title,
        pinned,
        name,
        muted,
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
        // The Welcome page is shown once: a relaunch does not bring it back.
        let welcome = with_url(tab(6, Life::Internal, 0), "emblem://welcome");
        let s = strip(
            vec![
                with_url(tab(1, Life::Background, 0), "https://one.example/"),
                history,
                settings,
                reader,
                welcome,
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
                name: None,
                muted: false,
            }],
            selected: None,
            ..SessionDoc::default()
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
    fn a_muted_tab_comes_back_muted_and_an_old_document_loads_with_none() {
        let mut quiet = titled(with_url(tab(1, Life::Active, 0), "https://a.example/"), "A");
        quiet.muted = true;
        let heard = titled(with_url(tab(2, Life::Record, 0), "https://b.example/"), "B");
        let json = serde_json::to_string(&SessionDoc::capture(&strip(vec![quiet, heard], Some(1))))
            .unwrap();
        // Written for the muted tab only.
        assert_eq!(json.matches(r#""muted""#).count(), 1, "{json}");
        let muted = |json: &str| -> Vec<bool> {
            let doc = SessionDoc::from_json(json.as_bytes()).unwrap();
            let strip = doc.restore(&mut IdGen::default(), Millis(0));
            strip.tabs.iter().map(|t| t.muted).collect()
        };
        assert_eq!(muted(&json), [true, false]);
        // No field, or one that is not `true`: heard.
        let old = r#"{"version":1,"selected":0,"tabs":[
            {"url":"https://a.example/","title":"A","pinned":false},
            {"url":"https://b.example/","title":"B","pinned":false,"muted":"yes"}]}"#;
        assert_eq!(muted(old), [false, false]);
    }

    #[test]
    fn a_tabs_name_round_trips_and_an_old_document_loads_without_one() {
        let mut named = titled(with_url(tab(1, Life::Active, 0), "https://a.example/"), "A");
        named.name = Some("Mine".to_owned());
        let plain = with_url(tab(2, Life::Background, 0), "https://b.example/");
        let s = strip(vec![named, plain], Some(1));
        let doc = SessionDoc::capture(&s);
        let json = serde_json::to_string(&doc).unwrap();
        // Written only for the tab that has one.
        assert_eq!(json.matches(r#""name""#).count(), 1, "{json}");
        assert!(json.contains(r#""name":"Mine""#), "{json}");
        let back = SessionDoc::from_json(json.as_bytes()).unwrap();
        assert_eq!(back, doc);
        let restored = back.restore(&mut IdGen::new(), Millis(0));
        let names: Vec<Option<&str>> = restored.tabs.iter().map(|t| t.name.as_deref()).collect();
        assert_eq!(names, [Some("Mine"), None]);
        // An older document (no `name`) loads with none; a name that is not a string, or nothing
        // once cleaned, is none; a name is cleaned as it is read.
        let old = read(concat!(
            r#"{"version":1,"tabs":["#,
            r#"{"url":"https://a.example/","title":"A","pinned":false},"#,
            r#"{"url":"https://b.example/","title":"B","pinned":false,"name":7},"#,
            r#"{"url":"https://c.example/","title":"C","pinned":false,"name":"  \u0007 "},"#,
            r#"{"url":"https://d.example/","title":"D","pinned":false,"name":"  Work "}"#,
            r#"]}"#
        ))
        .unwrap();
        let names: Vec<Option<&str>> = old.tabs.iter().map(|t| t.name.as_deref()).collect();
        assert_eq!(names, [None, None, None, Some("Work")]);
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
            name: None,
            muted: false,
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
            ..SessionDoc::default()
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
                    name: None,
                    muted: false,
                };
                2
            ],
            selected,
            ..SessionDoc::default()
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
            ..SessionDoc::default()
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

    // ---- spaces (P5): the whole state's session, and reading it back ------------------------------

    use crate::{BrowserState, Space, Spaces};
    use emblem_primitives::SpaceId;

    fn sid(n: u64) -> SpaceId {
        SpaceId::from_raw(n)
    }

    fn space_of(id: u64, name: &str) -> Space {
        Space {
            id: sid(id),
            name: name.to_owned(),
            icon: "💼".to_owned(),
            shares_sign_ins: true,
            agent: false,
            accent: 0,
            new_tab: None,
        }
    }

    fn at(t: Tab, u: &str) -> Tab {
        with_url(t, u)
    }

    /// Three spaces; the second is current. Space 1 (parked): pin a, b (selected). Space 2: c, d
    /// (selected, `Active`). Space 3 (parked): e.
    fn spread() -> BrowserState {
        let mut st = BrowserState {
            strip: strip(
                vec![
                    at(tab(3, Life::Background, 0), "https://c.example/"),
                    at(tab(4, Life::Active, 0), "https://d.example/"),
                ],
                Some(4),
            ),
            spaces: Spaces::from_parts(
                vec![
                    space_of(1, "Personal"),
                    space_of(2, "Work"),
                    space_of(3, "Play"),
                ],
                sid(2),
            ),
            ..BrowserState::default()
        };
        st.parked.insert(
            sid(1),
            strip(
                vec![
                    pinned(at(tab(1, Life::Sleeping, 0), "https://a.example/")),
                    at(tab(2, Life::Background, 0), "https://b.example/"),
                ],
                Some(2),
            ),
        );
        st.parked.insert(
            sid(3),
            strip(
                vec![at(tab(5, Life::Record, 0), "https://e.example/")],
                None,
            ),
        );
        st
    }

    fn hosts(tabs: &[SessionTab]) -> Vec<String> {
        tabs.iter()
            .map(|t| t.url.as_ref().unwrap().host_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn capture_all_keeps_the_current_spaces_tabs_on_top_and_the_others_by_space() {
        let doc = SessionDoc::capture_all(&spread());
        assert_eq!(doc.version, SESSION_VERSION);
        assert_eq!(doc.current_space, sid(2));
        // An older build reads `tabs` and `selected`: the current space's.
        assert_eq!(hosts(&doc.tabs), ["c.example", "d.example"]);
        assert_eq!(doc.selected, Some(1));
        let ids_of: Vec<u64> = doc.spaces.iter().map(|s| s.id.get()).collect();
        assert_eq!(ids_of, [1, 3]);
        assert_eq!(hosts(&doc.spaces[0].tabs), ["a.example", "b.example"]);
        assert!(doc.spaces[0].tabs[0].pinned);
        assert_eq!(doc.spaces[0].selected, Some(1));
        assert_eq!(hosts(&doc.spaces[1].tabs), ["e.example"]);
        assert_eq!(doc.spaces[1].selected, None);
    }

    /// Split view (#28), Task 0: a document with no pair is byte for byte what 0.1.3 wrote (no
    /// `splits` key anywhere), and it reads back to the same document and the same bytes.
    #[test]
    fn a_document_without_splits_round_trips_byte_identically() {
        let doc = SessionDoc::capture_all(&spread());
        assert!(doc.splits.is_empty());
        assert!(doc.spaces.iter().all(|s| s.splits.is_empty()));
        let bytes = serde_json::to_vec(&doc).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(!text.contains("splits"), "{text}");
        let back = SessionDoc::from_json(&bytes).unwrap();
        assert_eq!(back, doc);
        assert_eq!(serde_json::to_vec(&back).unwrap(), bytes);
        // The same holds for the plainest document, and for 0.1.3's own text.
        let plain = br#"{"version":1,"tabs":[{"url":"https://a.example/","title":"A","pinned":false}],"selected":0}"#;
        let read = SessionDoc::from_json(plain).unwrap();
        assert_eq!(serde_json::to_vec(&read).unwrap(), plain.to_vec());
    }

    /// Split view (#28): `splits` is read with its places, for the document and for each space; a
    /// `splits` that is not a list is none, and costs no tab.
    #[test]
    fn the_reader_reads_splits_and_keeps_both_tabs() {
        let text = br#"{"version":1,"tabs":[{"url":"https://a.example/"},{"url":"https://b.example/"}],"selected":1,"splits":[{"left":0,"right":1,"permille":400}],"current_space":2,"spaces":[{"id":1,"tabs":[{"url":"https://c.example/"}],"selected":0,"splits":"bad"}]}"#;
        let doc = SessionDoc::from_json(text).unwrap();
        assert_eq!(hosts(&doc.tabs), ["a.example", "b.example"]);
        assert_eq!(doc.selected, Some(1));
        assert_eq!(
            doc.splits,
            [SessionPair {
                left: 0,
                right: 1,
                permille: 400,
                axis: crate::tabs::SplitAxis::Columns,
            }]
        );
        assert_eq!(doc.spaces.len(), 1);
        assert!(doc.spaces[0].splits.is_empty());
        // Written back under `splits`, with its places.
        let json = serde_json::to_value(&doc).unwrap();
        assert_eq!(
            json["splits"],
            serde_json::json!([{ "left": 0, "right": 1, "permille": 400 }])
        );
    }

    /// A pair whose entries are bad is dropped on read, and only it: out of range, equal, not next
    /// to each other, naming a dropped entry, a place in an earlier pair, not an object. A pair
    /// whose places moved because an entry before them was dropped follows its tabs. The share is
    /// clamped, and a missing one is even.
    #[test]
    fn bad_split_entries_are_dropped_on_read() {
        let text = br#"{"version":1,"tabs":[
            {"url":"javascript:alert(1)"},
            {"url":"https://a.example/"},{"url":"https://b.example/"},
            {"url":"https://c.example/"},{"url":"data:,x"},{"url":"https://d.example/"},
            {"url":"https://e.example/"},{"url":"https://f.example/"}],
            "splits":[
              {"left":1,"right":2,"permille":5000},
              {"left":2,"right":3},
              {"left":3,"right":4},
              {"left":3,"right":5},
              {"left":5,"right":5},
              {"left":8,"right":9},
              {"left":-1,"right":0},
              "pair",
              {"left":6,"right":7},
              {"left":0,"right":1}
            ]}"#;
        let doc = SessionDoc::from_json(text).unwrap();
        assert_eq!(
            hosts(&doc.tabs),
            [
                "a.example",
                "b.example",
                "c.example",
                "d.example",
                "e.example",
                "f.example"
            ]
        );
        assert_eq!(
            doc.splits,
            [
                SessionPair {
                    left: 0,
                    right: 1,
                    permille: PAIR_MAX_TEST,
                    axis: crate::tabs::SplitAxis::Columns,
                },
                SessionPair {
                    left: 4,
                    right: 5,
                    permille: PAIR_EVEN,
                    axis: crate::tabs::SplitAxis::Columns,
                },
            ]
        );
    }

    const PAIR_MAX_TEST: u16 = crate::tabs::PAIR_MAX;

    fn paired(st: &mut Strip, left: u64, right: u64, permille: u16) {
        assert!(st.make_pair(TabId(left), TabId(right), permille));
    }

    /// Capture writes a pair by the places of its pages among the SAVED tabs: private and bench
    /// tabs before it are not counted, and a private pair is not written at all (R4). A document
    /// with a pair restores it, with fresh ids and its share; a pair that no longer holds (a
    /// pinned page, which restore moves to the front) does not come back.
    #[test]
    fn a_pair_is_saved_by_its_saved_places_and_comes_back() {
        let mut private = with_url(tab(2, Life::Record, 0), "https://secret.example/");
        private.private = true;
        let mut bench = with_url(tab(3, Life::Record, 0), "https://bench.example/");
        bench.origin = TabOrigin::Bench;
        let mut p1 = with_url(tab(6, Life::Record, 0), "https://p1.example/");
        p1.private = true;
        let mut p2 = with_url(tab(7, Life::Record, 0), "https://p2.example/");
        p2.private = true;
        let mut s = strip(
            vec![
                with_url(tab(1, Life::Record, 0), "https://a.example/"),
                private,
                bench,
                with_url(tab(4, Life::Record, 0), "https://l.example/"),
                with_url(tab(5, Life::Record, 0), "https://r.example/"),
                p1,
                p2,
            ],
            Some(4),
        );
        paired(&mut s, 4, 5, 300);
        paired(&mut s, 6, 7, 500);
        let doc = SessionDoc::capture(&s);
        assert_eq!(hosts(&doc.tabs), ["a.example", "l.example", "r.example"]);
        assert_eq!(
            doc.splits,
            [SessionPair {
                left: 1,
                right: 2,
                permille: 300,
                axis: crate::tabs::SplitAxis::Columns,
            }]
        );
        let text = serde_json::to_string(&doc).unwrap();
        assert!(
            !text.contains("\"axis\""),
            "Columns omits `axis` so old documents stay byte-identical: {text}"
        );
        // A Rows pair writes `"axis":"rows"` and round-trips back to Rows; an unknown axis falls
        // back to Columns while keeping both tabs.
        let mut s_rows = s.clone();
        s_rows.splits[0].axis = crate::tabs::SplitAxis::Rows;
        let rows_doc = SessionDoc::capture(&s_rows);
        assert_eq!(rows_doc.splits[0].axis, crate::tabs::SplitAxis::Rows);
        let rows_json = serde_json::to_string(&rows_doc).unwrap();
        assert!(rows_json.contains("\"axis\":\"rows\""), "{rows_json}");
        let parsed = SessionDoc::from_json(rows_json.as_bytes()).unwrap();
        assert_eq!(parsed.splits[0].axis, crate::tabs::SplitAxis::Rows);
        let restored = parsed.restore(&mut IdGen::default(), Millis(0));
        assert_eq!(restored.splits[0].axis, crate::tabs::SplitAxis::Rows);
        let bad_axis = br#"{"version":1,"tabs":[{"url":"https://a.example/"},{"url":"https://b.example/"}],"selected":0,"splits":[{"left":0,"right":1,"permille":400,"axis":"diagonal"}]}"#;
        let fallback = SessionDoc::from_json(bad_axis).unwrap();
        assert_eq!(fallback.splits[0].axis, crate::tabs::SplitAxis::Columns);
        assert_eq!(hosts(&fallback.tabs), ["a.example", "b.example"]);
        assert!(
            !text.contains("p1.example") && !text.contains("secret"),
            "{text}"
        );
        // Back through the bytes, then into a strip.
        let back = SessionDoc::from_json(text.as_bytes()).unwrap();
        assert_eq!(back, doc);
        let restored = back.restore(&mut IdGen::new(), Millis(0));
        assert_eq!(restored.splits.len(), 1);
        let pair = restored.splits[0];
        assert_eq!(restored.get(pair.left).unwrap().host(), Some("l.example"));
        assert_eq!(restored.get(pair.right).unwrap().host(), Some("r.example"));
        assert_eq!(pair.permille, 300);
        // A hand-made document that pairs a pin with its neighbour: restore drops the pair.
        let pinned = br#"{"version":1,"tabs":[{"url":"https://a.example/"},{"url":"https://b.example/","pinned":true},{"url":"https://c.example/"}],"splits":[{"left":1,"right":2}]}"#;
        let doc = SessionDoc::from_json(pinned).unwrap();
        assert_eq!(
            doc.splits.len(),
            1,
            "read: the file's places are next to each other"
        );
        assert!(
            doc.restore(&mut IdGen::new(), Millis(0)).splits.is_empty(),
            "restored: a pin is never a page of a pair"
        );
        // An internal page is never one either.
        let internal = br#"{"version":1,"tabs":[{"url":"emblem://history"},{"url":"https://b.example/"}],"splits":[{"left":0,"right":1}]}"#;
        let doc = SessionDoc::from_json(internal).unwrap();
        assert!(doc.restore(&mut IdGen::new(), Millis(0)).splits.is_empty());
    }

    /// Each parked space keeps its own pairs, and an orphan space's pairs follow its tabs into the
    /// first space.
    #[test]
    fn spaces_keep_their_pairs_and_an_orphans_pairs_follow_its_tabs() {
        let text = br#"{"version":1,"tabs":[{"url":"https://a.example/"}],"current_space":1,
            "spaces":[
              {"id":9,"tabs":[{"url":"https://x.example/"},{"url":"https://y.example/"}],"splits":[{"left":0,"right":1,"permille":700}]}
            ]}"#;
        let doc = SessionDoc::from_json(text).unwrap();
        assert_eq!(doc.spaces[0].splits.len(), 1);
        let restored = doc.restore_spaces(
            &mut IdGen::new(),
            Millis(0),
            &Spaces::from_parts(vec![space_of(1, "Personal")], SpaceId::FIRST),
        );
        let first = &restored.strips[&SpaceId::FIRST];
        assert_eq!(first.tabs.len(), 3);
        assert_eq!(first.splits.len(), 1);
        let pair = first.splits[0];
        assert_eq!(first.get(pair.left).unwrap().host(), Some("x.example"));
        assert_eq!(first.get(pair.right).unwrap().host(), Some("y.example"));
        assert_eq!(pair.permille, 700);
    }

    /// P6: a space's accent colour is the registry's (`SpacesDoc`), not the session's: the session
    /// keeps only which tabs are in which space.
    #[test]
    fn the_session_document_does_not_carry_a_spaces_accent() {
        let mut st = spread();
        st.spaces = Spaces::from_parts(
            st.spaces
                .list()
                .iter()
                .cloned()
                .map(|mut s| {
                    s.accent = 5;
                    s
                })
                .collect(),
            sid(2),
        );
        let json = serde_json::to_string(&SessionDoc::capture_all(&st)).unwrap();
        assert!(!json.contains("accent"), "{json}");
    }

    #[test]
    fn capture_all_leaves_private_and_bench_tabs_out_of_every_space() {
        let mut st = spread();
        let mut private = at(tab(6, Life::Background, 0), "https://private.example/");
        private.private = true;
        let mut bench = at(tab(7, Life::Background, 0), "https://bench.example/");
        bench.origin = TabOrigin::Bench;
        st.strip.tabs.push(private.clone());
        st.parked.get_mut(&sid(1)).unwrap().tabs.push(private);
        st.parked.get_mut(&sid(3)).unwrap().tabs.push(bench);
        // A space of only such tabs leaves no entry at all.
        let mut only_private = at(tab(8, Life::Background, 0), "https://only.example/");
        only_private.private = true;
        st.spaces.add(space_of(4, "Quiet"));
        st.parked.insert(sid(4), strip(vec![only_private], Some(8)));
        let doc = SessionDoc::capture_all(&st);
        let json = serde_json::to_string(&doc).unwrap();
        for hidden in ["private.example", "bench.example", "only.example"] {
            assert!(!json.contains(hidden), "{hidden} in {json}");
        }
        assert_eq!(doc.tabs.len(), 2);
        let ids_of: Vec<u64> = doc.spaces.iter().map(|s| s.id.get()).collect();
        assert_eq!(ids_of, [1, 3]);
        assert_eq!(doc.spaces[0].tabs.len(), 2);
        assert_eq!(doc.spaces[1].tabs.len(), 1);
    }

    #[test]
    fn a_strip_parked_under_a_space_that_is_gone_is_not_written() {
        let mut st = spread();
        st.parked.insert(
            sid(9),
            strip(
                vec![at(tab(9, Life::Record, 0), "https://x.example/")],
                None,
            ),
        );
        let doc = SessionDoc::capture_all(&st);
        assert!(!serde_json::to_string(&doc).unwrap().contains("x.example"));
    }

    #[test]
    fn the_session_of_one_strip_is_the_first_space_alone_and_reads_as_before() {
        let s = strip(
            vec![at(tab(1, Life::Active, 0), "https://a.example/")],
            Some(1),
        );
        let doc = SessionDoc::capture(&s);
        assert_eq!(doc.current_space, SpaceId::FIRST);
        assert!(doc.spaces.is_empty());
        // Byte for byte what a build without spaces writes: nothing new in the file for a
        // person with one space.
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            concat!(
                r#"{"version":1,"tabs":[{"url":"https://a.example/","title":"","pinned":false}],"#,
                r#""selected":0}"#
            )
        );
    }

    #[test]
    fn the_current_space_and_the_others_round_trip_through_the_bytes_the_store_keeps() {
        let doc = SessionDoc::capture_all(&spread());
        let json = serde_json::to_string(&doc).unwrap();
        assert!(json.contains(r#""current_space":2"#), "{json}");
        assert!(json.contains(r#""spaces":[{"id":1,"#), "{json}");
        assert_eq!(SessionDoc::from_json(json.as_bytes()).unwrap(), doc);
        // Still version 1: an older build reads it and ignores what it does not know.
        assert_eq!(doc.version, 1);
    }

    #[test]
    fn a_document_without_the_new_fields_is_the_first_space_alone() {
        let doc = read(r#"{"version":1,"tabs":[{"url":"https://a.example/","title":"A","pinned":false}],"selected":0}"#)
            .unwrap();
        assert_eq!(doc.current_space, SpaceId::FIRST);
        assert!(doc.spaces.is_empty());
        assert_eq!(doc.tabs.len(), 1);
        assert_eq!(doc.selected, Some(0));
    }

    #[test]
    fn the_spaces_of_a_document_are_read_one_entry_at_a_time() {
        let doc = read(
            r#"{"version":1,"tabs":[],"current_space":2,"spaces":[
                {"id":1,"tabs":[{"url":"https://a.example/"},{"url":"javascript:alert(1)"},{"url":"https://b.example/"}],"selected":2},
                {"tabs":[{"url":"https://no-id.example/"}]},
                {"id":"x","tabs":[]},
                {"id":3},
                7,
                {"id":1,"tabs":[{"url":"https://again.example/"}]},
                {"id":2,"tabs":[{"url":"https://top-level-wins.example/"}]},
                {"id":4,"tabs":[{"url":"https://c.example/"}],"selected":"0"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(doc.current_space, sid(2));
        let kept: Vec<u64> = doc.spaces.iter().map(|s| s.id.get()).collect();
        assert_eq!(
            kept,
            [1, 4],
            "no id, no tabs list, a repeat, the current space's own id: dropped"
        );
        // The bad address costs that tab only, and the selection follows its tab.
        assert_eq!(hosts(&doc.spaces[0].tabs), ["a.example", "b.example"]);
        assert_eq!(doc.spaces[0].selected, Some(1));
        assert_eq!(doc.spaces[1].selected, None);
        // A `spaces` that is not a list, and a `current_space` that is not a number, are the old
        // document.
        let odd =
            read(r#"{"version":1,"tabs":[],"current_space":"two","spaces":{"id":1}}"#).unwrap();
        assert_eq!(odd.current_space, SpaceId::FIRST);
        assert!(odd.spaces.is_empty());
    }

    #[test]
    fn restoring_all_the_spaces_makes_a_record_strip_for_each_with_new_ids() {
        let doc = SessionDoc::capture_all(&spread());
        let known = spread().spaces;
        let mut generator = IdGen::new();
        let restored = doc.restore_spaces(&mut generator, Millis(7), &known);
        assert_eq!(restored.current, sid(2));
        let by_space: Vec<(u64, Vec<u64>)> = restored
            .strips
            .iter()
            .map(|(id, s)| (id.get(), ids(s)))
            .collect();
        // Fresh ids, in the order of the list of spaces: 1, 2, 3.
        assert_eq!(by_space, [(1, vec![1, 2]), (2, vec![3, 4]), (3, vec![5])],);
        for strip in restored.strips.values() {
            assert_strip_rules(strip);
            for t in &strip.tabs {
                assert_eq!(t.life, Life::Record);
                assert_eq!(t.surface, None, "no view for a restored tab, in any space");
                assert_eq!(t.last_used, Millis(7));
            }
        }
        assert_eq!(
            restored.strips[&sid(1)].selected_tab().unwrap().host(),
            Some("b.example")
        );
        assert_eq!(
            restored.strips[&sid(2)].selected_tab().unwrap().host(),
            Some("d.example")
        );
        assert_eq!(restored.strips[&sid(3)].selected, None);
        assert!(restored.strips[&sid(1)].tabs[0].pinned);
        assert_eq!(
            generator.next_tab(),
            TabId(6),
            "the generator moved on past all five"
        );
    }

    #[test]
    fn an_old_single_strip_document_restores_into_the_first_space() {
        let doc = read(
            r#"{"version":1,"tabs":[{"url":"https://a.example/","title":"A","pinned":false},{"url":"https://b.example/","title":"B","pinned":false}],"selected":1}"#,
        )
        .unwrap();
        // The person has two spaces now (a profile from before, with spaces added since).
        let known = Spaces::from_parts(vec![space_of(1, "Personal"), space_of(2, "Work")], sid(2));
        let restored = doc.restore_spaces(&mut IdGen::new(), Millis(0), &known);
        assert_eq!(
            restored.current,
            SpaceId::FIRST,
            "an old document is the first space's"
        );
        assert_eq!(ids(&restored.strips[&sid(1)]), [1, 2]);
        assert_eq!(
            restored.strips[&sid(1)].selected_tab().unwrap().host(),
            Some("b.example")
        );
        assert!(
            restored
                .strips
                .get(&sid(2))
                .is_none_or(|s| s.tabs.is_empty())
        );
    }

    #[test]
    fn a_current_space_that_no_longer_exists_falls_back_to_the_first_and_loses_no_tab() {
        let doc = SessionDoc::capture_all(&spread());
        // Space 2 (current when this was written) and space 3 are gone from the list now.
        let known = Spaces::from_parts(vec![space_of(1, "Personal")], sid(1));
        let restored = doc.restore_spaces(&mut IdGen::new(), Millis(0), &known);
        assert_eq!(restored.current, SpaceId::FIRST);
        assert_eq!(restored.strips.len(), 1);
        let first = &restored.strips[&sid(1)];
        // Its own tabs, then the tabs of the spaces that are gone (the old current space's, then
        // the others in the order they were written).
        let tabs: Vec<&str> = first.tabs.iter().map(|t| t.host().unwrap()).collect();
        assert_eq!(
            tabs,
            [
                "a.example",
                "b.example",
                "c.example",
                "d.example",
                "e.example"
            ]
        );
        assert_eq!(
            first.selected_tab().unwrap().host(),
            Some("b.example"),
            "the first space's own"
        );
        assert_strip_rules(first);
    }

    #[test]
    fn the_tabs_of_a_gone_current_space_are_the_first_spaces_when_it_has_none_of_its_own() {
        let doc = read(
            r#"{"version":1,"tabs":[{"url":"https://a.example/"},{"url":"https://b.example/"}],"selected":1,"current_space":5}"#,
        )
        .unwrap();
        let restored = doc.restore_spaces(&mut IdGen::new(), Millis(0), &Spaces::default());
        assert_eq!(restored.current, SpaceId::FIRST);
        let first = &restored.strips[&sid(1)];
        assert_eq!(first.tabs.len(), 2);
        assert_eq!(first.selected_tab().unwrap().host(), Some("b.example"));
    }

    #[test]
    fn a_state_survives_a_round_trip_with_every_space_intact() {
        let before = spread();
        let json = serde_json::to_string(&SessionDoc::capture_all(&before)).unwrap();
        let restored = SessionDoc::from_json(json.as_bytes())
            .unwrap()
            .restore_spaces(&mut IdGen::new(), Millis(0), &before.spaces);
        let hosts_of = |s: &Strip| -> Vec<String> {
            s.tabs
                .iter()
                .map(|t| t.host().unwrap().to_owned())
                .collect()
        };
        assert_eq!(
            hosts_of(&restored.strips[&sid(1)]),
            ["a.example", "b.example"]
        );
        assert_eq!(
            hosts_of(&restored.strips[&sid(2)]),
            ["c.example", "d.example"]
        );
        assert_eq!(hosts_of(&restored.strips[&sid(3)]), ["e.example"]);
        assert_eq!(restored.current, before.spaces.current());
    }
}
