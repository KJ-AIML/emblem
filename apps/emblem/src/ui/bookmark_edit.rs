//! The edit of one bookmark that is open in the window (issue #7): what the person has typed so far
//! and what is wrong with it. Pure: `Browser` holds it, `ui::bookmark_card` draws it, and
//! `bookmark.edit` saves it.
//!
//! - It is opened on a bookmark's id (`Browser::edit_bookmark`), by ⇧⌘B on a page that is
//!   bookmarked and by **Edit…** on the Bookmarks page, so there is one card for both.
//! - It is kept outside the card because the card leaves the screen while the address field is
//!   edited or a page's question is up (`ui::ask_bar`), and what was typed must come back with it.
//! - It ends (`stands`) when its bookmark is removed, and when another tab, space or profile comes
//!   on screen, as an edit of the address field does.
//! - `fault` asks the same functions that the command does (`typed_address`,
//!   `BookmarkTree::check_edit`), so what the card says and what a save would answer are one thing.

use emblem_domain::bookmarks::{BookmarkError, Kind, typed_address};
use emblem_domain::{BookmarkTree, BrowserState};
use emblem_primitives::{BookmarkId, ProfileId, SpaceId, TabId};
use serde_json::{Value, json};

/// What the card's three fields hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub title: String,
    pub address: String,
    pub folder: BookmarkId,
}

/// What was on screen when the edit began.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    profile: ProfileId,
    space: SpaceId,
    tab: Option<TabId>,
}

impl Place {
    fn of(state: &BrowserState) -> Place {
        Place {
            profile: state.profiles.current().clone(),
            space: state.spaces.current(),
            tab: state.strip.selected,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkEdit {
    serial: u64,
    id: BookmarkId,
    place: Place,
    draft: Draft,
    /// Why the last save was refused, until something is typed. What `fault` can tell is said
    /// before a save, so this is the rest: bookmarks that would be too big to keep.
    refused: Option<String>,
}

impl BookmarkEdit {
    /// The edit of the bookmark `id`; `None` for a folder and for an id that is not there.
    pub fn open(state: &BrowserState, id: BookmarkId, serial: u64) -> Option<BookmarkEdit> {
        let item = state.bookmarks.get(id)?;
        let Kind::Link(url) = &item.kind else {
            return None;
        };
        Some(BookmarkEdit {
            serial,
            id,
            place: Place::of(state),
            draft: Draft {
                title: item.title.clone(),
                address: url.as_str().to_owned(),
                folder: item.parent.unwrap_or(BookmarkTree::ROOT),
            },
            refused: None,
        })
    }

    /// Which showing of the card this is: a new one has the keyboard.
    pub fn serial(&self) -> u64 {
        self.serial
    }

    pub fn id(&self) -> BookmarkId {
        self.id
    }

    pub fn draft(&self) -> &Draft {
        &self.draft
    }

    /// The person asked for the same card again: it stays as it is, and takes the keyboard.
    pub fn show_again(&mut self, serial: u64) {
        self.serial = serial;
    }

    /// The fields hold `draft` now. True when that is a change.
    pub fn set_draft(&mut self, draft: Draft) -> bool {
        if self.draft == draft {
            return false;
        }
        self.draft = draft;
        self.refused = None;
        true
    }

    /// The command did not save it, for `why` (its own words).
    pub fn refuse(&mut self, why: &str) {
        self.refused = Some(sentence(why));
    }

    /// Does the edit still belong on screen?
    pub fn stands(&self, state: &BrowserState) -> bool {
        state.bookmarks.get(self.id).is_some() && self.place == Place::of(state)
    }

    /// What is wrong with what the fields hold, in the card's words; `None` when it can be saved.
    pub fn fault(&self, tree: &BookmarkTree) -> Option<String> {
        let checked = typed_address(&self.draft.address)
            .and_then(|url| tree.check_edit(self.id, &url, self.draft.folder));
        match checked {
            Ok(()) => None,
            Err(BookmarkError::BadUrl) => {
                Some("Type the address of a web page, such as https://example.com.".to_owned())
            }
            Err(BookmarkError::FolderGone) => {
                Some("That folder is no longer there. Choose another one.".to_owned())
            }
            Err(e) => Some(sentence(&e.to_string())),
        }
    }

    /// Why the last save was refused, if nothing was typed since.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// `bookmark.edit`'s params.
    pub fn save_params(&self) -> Value {
        json!({
            "id": self.id.0,
            "title": self.draft.title,
            "parent": self.draft.folder.0,
            "url": self.draft.address,
        })
    }
}

/// `why` as a sentence of its own.
fn sentence(why: &str) -> String {
    let mut chars = why.chars();
    let first = chars.next().map(char::to_uppercase);
    format!(
        "{}{}.",
        first.into_iter().flatten().collect::<String>(),
        chars.as_str()
    )
}

/// The line the card has for a page that is bookmarked more than once: where else the page of `id`
/// is, so that nobody takes this card for all of them. `None` when this is the only one.
pub fn also_in(tree: &BookmarkTree, id: BookmarkId) -> Option<String> {
    let Kind::Link(url) = &tree.get(id)?.kind else {
        return None;
    };
    let mut others = tree
        .links_to(url)
        .filter(|other| *other != id)
        .filter_map(|other| tree.get(tree.get(other)?.parent?));
    let first = &others.next()?.title;
    Some(match others.count() {
        0 => format!("Also in \u{201c}{first}\u{201d}. Only this one changes."),
        1 => format!("Also in \u{201c}{first}\u{201d} and one more folder. Only this one changes."),
        n => {
            format!("Also in \u{201c}{first}\u{201d} and {n} more folders. Only this one changes.")
        }
    })
}

/// The most folders the card lists (as many as the Bookmarks page has rows).
pub const MAX_FOLDERS: usize = 500;

/// The folders a bookmark can go in, in tree order: `(id, label)`, a folder inside another set in
/// under it; and how many there were past `MAX_FOLDERS`. `chosen` is listed whatever its place.
pub fn folder_labels(
    tree: &BookmarkTree,
    chosen: BookmarkId,
) -> (Vec<(BookmarkId, String)>, usize) {
    let all = tree.folders();
    let label = |(id, depth, title): &(BookmarkId, usize, &str)| {
        (*id, format!("{}{title}", "\u{2003}".repeat(*depth)))
    };
    let mut listed: Vec<_> = all.iter().take(MAX_FOLDERS).map(label).collect();
    if let Some(far) = all.iter().skip(MAX_FOLDERS).find(|(id, ..)| *id == chosen) {
        listed.push(label(far));
    }
    let more = all.len() - listed.len();
    (listed, more)
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{Event, Tab};
    use emblem_engine::{Registry, cmds};
    use emblem_primitives::{Millis, SiteUrl};

    const ROOT: BookmarkId = BookmarkTree::ROOT;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    /// Tab 1 on a page that is bookmarked in the root and in "Reading"; "Other" is empty.
    struct Kept {
        state: BrowserState,
        id: BookmarkId,
        in_reading: BookmarkId,
        reading: BookmarkId,
        other: BookmarkId,
    }

    fn kept() -> Kept {
        let mut state = BrowserState::default();
        let mut tab = Tab::new(TabId(1), Millis(0));
        tab.url = Some(url("https://a.example/"));
        state.apply(&Event::TabOpened(tab));
        state.strip.selected = Some(TabId(1));
        let tree = &mut state.bookmarks;
        let id = tree.add(ROOT, "A", &url("https://a.example/")).unwrap().id;
        let reading = tree.new_folder(ROOT, "Reading").unwrap();
        let in_reading = tree
            .add(reading, "A too", &url("https://a.example/"))
            .unwrap()
            .id;
        let other = tree.new_folder(ROOT, "Other").unwrap();
        Kept {
            state,
            id,
            in_reading,
            reading,
            other,
        }
    }

    fn typed(edit: &mut BookmarkEdit, change: impl FnOnce(&mut Draft)) {
        let mut draft = edit.draft().clone();
        change(&mut draft);
        edit.set_draft(draft);
    }

    #[test]
    fn it_opens_with_what_is_kept_and_only_on_a_bookmark() {
        let k = kept();
        let edit = BookmarkEdit::open(&k.state, k.in_reading, 1).unwrap();
        assert_eq!(
            *edit.draft(),
            Draft {
                title: "A too".to_owned(),
                address: "https://a.example/".to_owned(),
                folder: k.reading,
            }
        );
        // As it opened it can be saved.
        assert_eq!(edit.fault(&k.state.bookmarks), None);
        assert_eq!(BookmarkEdit::open(&k.state, k.reading, 1), None);
        assert_eq!(BookmarkEdit::open(&k.state, BookmarkId(99), 1), None);
    }

    #[test]
    fn each_thing_that_cannot_be_saved_is_said_in_the_card() {
        let mut k = kept();
        let mut edit = BookmarkEdit::open(&k.state, k.id, 1).unwrap();
        let fault = |edit: &BookmarkEdit, k: &Kept| edit.fault(&k.state.bookmarks);
        for bad in ["", "two words", "javascript:alert(1)", "emblem://history"] {
            typed(&mut edit, |d| d.address = bad.to_owned());
            assert_eq!(
                fault(&edit, &k).as_deref(),
                Some("Type the address of a web page, such as https://example.com."),
                "{bad}"
            );
        }
        // Without a scheme, as in the address field.
        typed(&mut edit, |d| d.address = "example.com/new".to_owned());
        assert_eq!(fault(&edit, &k), None);
        // The page is in that folder already.
        typed(&mut edit, |d| {
            d.address = "https://a.example/".to_owned();
            d.folder = k.reading;
        });
        assert_eq!(
            fault(&edit, &k).as_deref(),
            Some("This page is already in that folder.")
        );
        // The folder goes while the card is open.
        typed(&mut edit, |d| d.folder = k.other);
        assert_eq!(fault(&edit, &k), None);
        k.state.bookmarks.remove(k.other).unwrap();
        assert_eq!(
            fault(&edit, &k).as_deref(),
            Some("That folder is no longer there. Choose another one.")
        );
    }

    #[test]
    fn it_ends_with_its_bookmark_and_with_the_tab_space_or_profile_it_began_on() {
        let k = kept();
        let edit = BookmarkEdit::open(&k.state, k.id, 1).unwrap();
        assert!(edit.stands(&k.state));
        // The page moving on, and other bookmarks, are nothing to it.
        let mut same = k.state.clone();
        same.strip.tabs[0].url = Some(url("https://b.example/"));
        same.bookmarks.remove(k.in_reading).unwrap();
        assert!(edit.stands(&same));

        let mut gone = k.state.clone();
        gone.bookmarks.remove(k.id).unwrap();
        assert!(!edit.stands(&gone));
        let mut tab = k.state.clone();
        tab.strip.selected = None;
        assert!(!edit.stands(&tab));
    }

    #[test]
    fn a_refusal_stays_until_something_is_typed() {
        let k = kept();
        let mut edit = BookmarkEdit::open(&k.state, k.id, 1).unwrap();
        edit.refuse("the bookmarks would be bigger than the 4 MiB Emblem keeps");
        assert_eq!(
            edit.refused(),
            Some("The bookmarks would be bigger than the 4 MiB Emblem keeps.")
        );
        assert!(!edit.set_draft(edit.draft().clone()));
        assert!(edit.refused().is_some());
        typed(&mut edit, |d| d.title.push('x'));
        assert_eq!(edit.refused(), None);
    }

    #[test]
    fn a_save_sends_the_three_together_and_passes_the_commands_schema() {
        let k = kept();
        let mut edit = BookmarkEdit::open(&k.state, k.id, 1).unwrap();
        typed(&mut edit, |d| {
            d.title = "ข่าววันนี้".to_owned();
            d.address = "example.com".to_owned();
            d.folder = k.other;
        });
        let params = edit.save_params();
        assert_eq!(
            params,
            json!({
                "id": k.id.0,
                "title": "ข่าววันนี้",
                "parent": k.other.0,
                "url": "example.com",
            })
        );
        let registry = Registry::build(cmds::all()).unwrap();
        let spec = registry.get("bookmark.edit").unwrap();
        assert!(spec.check_params(&params).is_ok());
    }

    #[test]
    fn a_page_in_two_folders_says_where_else_it_is() {
        let mut k = kept();
        let line = |k: &Kept, id| also_in(&k.state.bookmarks, id);
        assert_eq!(
            line(&k, k.id).as_deref(),
            Some("Also in \u{201c}Reading\u{201d}. Only this one changes.")
        );
        let page = url("https://a.example/");
        k.state.bookmarks.add(k.other, "A", &page).unwrap();
        assert_eq!(
            line(&k, k.id).as_deref(),
            Some("Also in \u{201c}Reading\u{201d} and one more folder. Only this one changes.")
        );
        let more = k.state.bookmarks.new_folder(ROOT, "More").unwrap();
        k.state.bookmarks.add(more, "A", &page).unwrap();
        assert_eq!(
            line(&k, k.id).as_deref(),
            Some("Also in \u{201c}Reading\u{201d} and 2 more folders. Only this one changes.")
        );
        let alone = k
            .state
            .bookmarks
            .add(ROOT, "B", &url("https://b.example/"))
            .unwrap();
        assert_eq!(line(&k, alone.id), None);
    }

    #[test]
    fn the_folders_are_listed_in_order_and_the_chosen_one_always() {
        let mut tree = BookmarkTree::new();
        let news = tree.new_folder(ROOT, "News").unwrap();
        let thai = tree.new_folder(news, "ไทย").unwrap();
        let (listed, more) = folder_labels(&tree, ROOT);
        assert_eq!(more, 0);
        assert_eq!(listed[0].0, ROOT);
        let labels: Vec<_> = listed.iter().skip(2).cloned().collect();
        assert_eq!(
            labels,
            [
                (news, "\u{2003}News".to_owned()),
                (thai, "\u{2003}\u{2003}ไทย".to_owned())
            ]
        );
        let mut last = thai;
        for n in 0..MAX_FOLDERS {
            last = tree.new_folder(ROOT, &format!("F{n}")).unwrap();
        }
        // The root, the bar, News, ไทย and the 500: four are left out, or three with the chosen.
        let (listed, more) = folder_labels(&tree, ROOT);
        assert_eq!((listed.len(), more), (MAX_FOLDERS, 4));
        let (listed, more) = folder_labels(&tree, last);
        assert_eq!((listed.len(), more), (MAX_FOLDERS + 1, 3));
        assert_eq!(listed.last().map(|(id, _)| *id), Some(last));
    }
}
