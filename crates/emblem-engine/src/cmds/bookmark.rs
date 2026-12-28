//! Bookmarks (F8, inv #18): the window's commands on the person's tree of folders and links, UI
//! only. A script cannot read, add or change a bookmark (they are the person's own; `field.suggest`
//! hides them from a script too, outside a test world). The one exception is `bookmark.addForTest`,
//! the bench's `bookmark.add` in a test world only (`Unavailable` anywhere else).
//!
//! - `bookmark.add {tab?}`: bookmarks the page of `tab` (the selected tab when left out), last in
//!   the Bar when the `bookmarks_bar` flag is on and in the root folder otherwise. The title is
//!   the tab's, or its address when the tab has none. A page that is in that folder already is not
//!   added again: the answer is its id with `created: false`, and nothing is written. Refused
//!   (`Unavailable`) for a tab that never reaches the disk (private or bench, R4), for an internal
//!   page, and for anything that is not a web page (`about:blank`, `file:`, a tab with no page yet).
//!   The messages are short reasons a person can read ("nothing from this tab is kept"): the window
//!   shows them in its notice bar.
//! - `bookmark.newFolder {title, parent?}`, `bookmark.move {id, parent, index?}`,
//!   `bookmark.rename {id, title}`, `bookmark.remove {id}`: the tree's own operations
//!   (`BookmarkTree`), each refused with the code of `BookmarkError` (`NotFound`, `BadParams`;
//!   `Unavailable` when the tree is full). A folder cannot move into itself or what it holds, and
//!   the root and the Bar cannot be renamed, moved or removed.
//! - `bookmark.edit {id, title, parent, url}`: the edit card's Save: a bookmark's name, folder and
//!   address in one change, or none of them (`BookmarkTree::edit`). The address is what the person
//!   typed, read as the address field reads it (`typed_address`: `example.com` is
//!   `https://example.com/`); text that is no web page is `BadParams`. So is a folder's id, and a
//!   folder that holds the page already; a folder that has gone is `NotFound`. A save that changes
//!   nothing writes nothing.
//! - `bookmark.import {html}`: reads a Netscape bookmarks file (`netscape::import_report`) and puts
//!   what it holds in a new folder "Imported" in the root, so it never merges into what the person
//!   has. Links that are not web pages (`javascript:`, `data:`, `file:`, ...) are left out and
//!   counted. A file that is too big, too deep, has too many nodes, or holds nothing to import is
//!   `BadParams`; one that does not fit what the tree has room for is `Unavailable`.
//! - `bookmark.export {}` (a query): the whole tree as a bookmarks file, as text.
//!
//! The commands do no I/O: the app reads the file the person picks (at most 4 MiB, `NSOpenPanel`)
//! and hands the text to `bookmark.import`, and writes the text of `bookmark.export` where the
//! person says (`NSSavePanel`).
//!
//! Every change is one `Event::BookmarksChanged` with the whole tree as it will be; the store
//! writes the whole document (the latest wins). A change that would make the document bigger than
//! `MAX_DOC_BYTES` (4 MiB, which the store would set aside on the next read), or that would make a
//! tree that fails `BookmarkTree::validate`, is refused with `Unavailable` before it is kept.

use emblem_domain::bookmarks::{
    BookmarkError, BookmarkTree, MAX_DOC_BYTES, netscape, page_to_keep, typed_address,
};
use emblem_domain::{BrowserState, Event};
use emblem_primitives::{BookmarkId, DisabledReason, ErrorCode, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NoParams, test_world_only};
use crate::{Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome, Surfaces, spec};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<BookmarkAdd>(),
        spec::<BookmarkAddForTest>(),
        spec::<BookmarkEdit>(),
        spec::<BookmarkMove>(),
        spec::<BookmarkRename>(),
        spec::<BookmarkRemove>(),
        spec::<BookmarkNewFolder>(),
        spec::<BookmarkImport>(),
        spec::<BookmarkExport>(),
    ]
}

/// The folder an import goes into (new each time, in the root).
const IMPORT_FOLDER: &str = "Imported";

fn refused(e: BookmarkError) -> CmdError {
    CmdError::new(e.code(), e.to_string())
}

/// Keeps `tree` as the person's bookmarks: one event, unless the tree breaks a rule of its own
/// (`BookmarkTree::validate`) or the document would be bigger than the store keeps.
///
/// The operations keep the rules, so a failure of the first check is a bug here; it is refused
/// (`Unavailable`) and never reaches the state or the store, because a document the next launch
/// could not read would cost the person their bookmarks. The check costs a pass over the tree, as
/// the size check does.
fn keep(ctx: &mut Ctx<'_>, tree: BookmarkTree) -> Result<(), CmdError> {
    if let Err(why) = tree.validate() {
        return Err(CmdError::new(
            ErrorCode::Unavailable,
            format!("the bookmarks would not be a valid document ({why}); nothing was changed"),
        ));
    }
    if tree.encoded_len() > MAX_DOC_BYTES {
        return Err(CmdError::new(
            ErrorCode::Unavailable,
            "the bookmarks would be bigger than the 4 MiB Emblem keeps",
        ));
    }
    ctx.emit(Event::BookmarksChanged(Box::new(tree)));
    Ok(())
}

// ---- bookmark.add -------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddParams {
    /// The tab whose page to bookmark; the selected tab when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
}

#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct Added {
    /// The bookmark: the new one, or the one that was there.
    pub id: BookmarkId,
    /// False when the page was in that folder already: nothing was made.
    pub created: bool,
}

/// `bookmark.add {tab?}` (⇧⌘B): see the module docs.
pub(crate) struct BookmarkAdd;

impl Command for BookmarkAdd {
    const ID: &'static str = "bookmark.add";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = AddParams;
    type Output = Added;

    fn examples() -> Vec<Example<AddParams>> {
        vec![
            Example::ok(AddParams::default(), "shift-cmd-B: the selected tab's page"),
            Example::ok(
                AddParams {
                    tab: Some(TabId(2)),
                },
                "the page of tab 2",
            ),
            Example::err(
                AddParams {
                    tab: Some(TabId(99)),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: AddParams) -> Result<Outcome<Added>, CmdError> {
        let st = ctx.state();
        let tab = match p.tab {
            Some(id) => st
                .strip
                .get(id)
                .ok_or_else(|| CmdError::not_found(format!("no tab {}", id.0)))?,
            None => st
                .strip
                .selected_tab()
                .ok_or_else(|| CmdError::not_found("no tab is selected"))?,
        };
        // R4: what a private or a bench tab shows is never kept, a bookmark of it included.
        let url = page_to_keep(tab)
            .map_err(|why| CmdError::new(ErrorCode::Unavailable, why.to_owned()))?;
        let parent = st.bookmark_folder();
        let mut tree = st.bookmarks.clone();
        let added = tree.add(parent, &tab.title, &url).map_err(refused)?;
        if added.created {
            keep(ctx, tree)?;
        }
        Ok(Outcome::Ready(Added {
            id: added.id,
            created: added.created,
        }))
    }
}

/// `bookmark.addForTest {tab?}`, SCRIPT, test worlds only: `bookmark.add` for a script, so the
/// bench can check that a bookmark shows up in `field.suggest`. It is `BookmarkAdd::run` itself,
/// not a copy, so a bench tab is refused here as there (R4). Anywhere but a test world it is
/// `Unavailable`; `bookmark.add` stays UI only (the bookmarks are the person's).
pub(crate) struct BookmarkAddForTest;

impl Command for BookmarkAddForTest {
    const ID: &'static str = "bookmark.addForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AddParams;
    type Output = Added;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)
    }

    fn examples() -> Vec<Example<AddParams>> {
        vec![
            Example::ok(
                AddParams::default(),
                "the selected tab's page (test worlds)",
            ),
            Example::ok(
                AddParams {
                    tab: Some(TabId(2)),
                },
                "the page of tab 2 (test worlds)",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: AddParams) -> Result<Outcome<Added>, CmdError> {
        BookmarkAdd::run(ctx, p)
    }
}

// ---- bookmark.newFolder -------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewFolderParams {
    /// The folder's name; blank is refused. At most 300 characters are kept.
    pub title: String,
    /// The folder it goes in; the root ("Bookmarks") when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<BookmarkId>,
}

#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct FolderMade {
    pub id: BookmarkId,
}

/// `bookmark.newFolder {title, parent?}`: an empty folder, last in `parent`.
pub(crate) struct BookmarkNewFolder;

impl Command for BookmarkNewFolder {
    const ID: &'static str = "bookmark.newFolder";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NewFolderParams;
    type Output = FolderMade;

    fn examples() -> Vec<Example<NewFolderParams>> {
        vec![
            Example::ok(
                NewFolderParams {
                    title: "Reading".to_owned(),
                    parent: None,
                },
                "a folder in the root",
            ),
            Example::ok(
                NewFolderParams {
                    title: "Later".to_owned(),
                    parent: Some(BookmarkTree::BAR),
                },
                "a folder in the Bar",
            ),
            Example::err(
                NewFolderParams {
                    title: "  ".to_owned(),
                    parent: None,
                },
                ErrorCode::BadParams,
                "a folder needs a name",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: NewFolderParams) -> Result<Outcome<FolderMade>, CmdError> {
        let mut tree = ctx.state().bookmarks.clone();
        let id = tree
            .new_folder(p.parent.unwrap_or(BookmarkTree::ROOT), &p.title)
            .map_err(refused)?;
        keep(ctx, tree)?;
        Ok(Outcome::Ready(FolderMade { id }))
    }
}

// ---- bookmark.move ------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveParams {
    pub id: BookmarkId,
    /// The folder it goes into.
    pub parent: BookmarkId,
    /// Its place among what is in that folder once it is out of the old one; last when left out or
    /// past the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
}

/// `bookmark.move {id, parent, index?}`: a bookmark or a folder (with what is in it) goes into
/// another folder. A folder cannot go into itself or into a folder inside it (`BadParams`), the
/// root and the Bar do not move, and nothing may end up deeper than 32 folders.
pub(crate) struct BookmarkMove;

impl Command for BookmarkMove {
    const ID: &'static str = "bookmark.move";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MoveParams;
    type Output = ();

    fn examples() -> Vec<Example<MoveParams>> {
        vec![
            Example::ok(
                MoveParams {
                    id: BookmarkId(3),
                    parent: BookmarkId(4),
                    index: None,
                },
                "a bookmark into a folder",
            ),
            Example::ok(
                MoveParams {
                    id: BookmarkId(3),
                    parent: BookmarkTree::BAR,
                    index: Some(0),
                },
                "first in the Bar",
            ),
            Example::err(
                MoveParams {
                    id: BookmarkId(4),
                    parent: BookmarkId(4),
                    index: None,
                },
                ErrorCode::BadParams,
                "a folder into itself",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: MoveParams) -> Result<Outcome<()>, CmdError> {
        let mut tree = ctx.state().bookmarks.clone();
        tree.move_to(p.id, p.parent, p.index).map_err(refused)?;
        keep(ctx, tree)?;
        Ok(Outcome::Ready(()))
    }
}

// ---- bookmark.rename ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenameParams {
    pub id: BookmarkId,
    /// The new title. A bookmark with a blank one is called by its address; a folder needs a name.
    pub title: String,
}

/// `bookmark.rename {id, title}`. The root and the Bar keep their names.
pub(crate) struct BookmarkRename;

impl Command for BookmarkRename {
    const ID: &'static str = "bookmark.rename";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = RenameParams;
    type Output = ();

    fn examples() -> Vec<Example<RenameParams>> {
        vec![
            Example::ok(
                RenameParams {
                    id: BookmarkId(3),
                    title: "Docs".to_owned(),
                },
                "a new title",
            ),
            Example::err(
                RenameParams {
                    id: BookmarkTree::ROOT,
                    title: "Mine".to_owned(),
                },
                ErrorCode::BadParams,
                "the root keeps its name",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: RenameParams) -> Result<Outcome<()>, CmdError> {
        let mut tree = ctx.state().bookmarks.clone();
        tree.rename(p.id, &p.title).map_err(refused)?;
        keep(ctx, tree)?;
        Ok(Outcome::Ready(()))
    }
}

// ---- bookmark.edit ------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditParams {
    /// The bookmark; a folder is refused (`bookmark.rename` and `bookmark.move` are for those).
    pub id: BookmarkId,
    /// The title. Blank: the address is the title.
    pub title: String,
    /// The folder it is to be in. It keeps its place there, and goes last in another one.
    pub parent: BookmarkId,
    /// The address as typed.
    pub url: String,
}

/// `bookmark.edit {id, title, parent, url}`: see the module docs.
pub(crate) struct BookmarkEdit;

impl Command for BookmarkEdit {
    const ID: &'static str = "bookmark.edit";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = EditParams;
    type Output = ();

    fn examples() -> Vec<Example<EditParams>> {
        let edit = |parent: BookmarkId, url: &str| EditParams {
            id: BookmarkId(3),
            title: "Docs".to_owned(),
            parent,
            url: url.to_owned(),
        };
        vec![
            Example::ok(
                edit(BookmarkId(4), "example.com/docs"),
                "a new title, folder and address in one change",
            ),
            Example::err(
                edit(BookmarkId(4), "javascript:alert(1)"),
                ErrorCode::BadParams,
                "not the address of a web page",
            ),
            Example::err(
                edit(BookmarkId(99), "https://example.com/"),
                ErrorCode::NotFound,
                "the folder has gone",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: EditParams) -> Result<Outcome<()>, CmdError> {
        let url = typed_address(&p.url).map_err(refused)?;
        let mut tree = ctx.state().bookmarks.clone();
        if tree.edit(p.id, &p.title, &url, p.parent).map_err(refused)? {
            keep(ctx, tree)?;
        }
        Ok(Outcome::Ready(()))
    }
}

// ---- bookmark.remove ----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveParams {
    pub id: BookmarkId,
}

#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct Removed {
    /// How many nodes went: the one named and, for a folder, everything in it.
    pub removed: usize,
}

/// `bookmark.remove {id}`: a bookmark, or a folder with everything in it. The root and the Bar stay.
pub(crate) struct BookmarkRemove;

impl Command for BookmarkRemove {
    const ID: &'static str = "bookmark.remove";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = RemoveParams;
    type Output = Removed;

    fn examples() -> Vec<Example<RemoveParams>> {
        vec![
            Example::ok(RemoveParams { id: BookmarkId(3) }, "take a bookmark out"),
            Example::err(
                RemoveParams {
                    id: BookmarkTree::BAR,
                },
                ErrorCode::BadParams,
                "the Bar stays",
            ),
            Example::err(
                RemoveParams {
                    id: BookmarkId(999),
                },
                ErrorCode::NotFound,
                "no such bookmark",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: RemoveParams) -> Result<Outcome<Removed>, CmdError> {
        let mut tree = ctx.state().bookmarks.clone();
        let removed = tree.remove(p.id).map_err(refused)?;
        keep(ctx, tree)?;
        Ok(Outcome::Ready(Removed { removed }))
    }
}

// ---- bookmark.import ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportParams {
    /// The text of a Netscape bookmarks file, at most 4 MiB.
    pub html: String,
}

#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct Imported {
    /// Folders and links made from the file (the "Imported" folder they are in is not counted).
    pub added: usize,
    /// Links left out: not a web page, or a repeat in their folder.
    pub skipped: usize,
    /// The "Imported" folder.
    pub folder: BookmarkId,
}

/// `bookmark.import {html}`: see the module docs.
pub(crate) struct BookmarkImport;

impl Command for BookmarkImport {
    const ID: &'static str = "bookmark.import";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = ImportParams;
    type Output = Imported;

    fn examples() -> Vec<Example<ImportParams>> {
        vec![
            Example::ok(
                ImportParams {
                    html: concat!(
                        "<DL><DT><H3>Reading</H3><DL>",
                        "<DT><A HREF=\"https://doc.rust-lang.org/book/\">The Rust Book</A>",
                        "<DT><A HREF=\"javascript:alert(1)\">a bookmarklet, left out</A>",
                        "</DL></DL>"
                    )
                    .to_owned(),
                },
                "a file with a folder, a link and a bookmarklet",
            ),
            Example::err(
                ImportParams {
                    html: "not a bookmarks file".to_owned(),
                },
                ErrorCode::BadParams,
                "nothing in it to import",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: ImportParams) -> Result<Outcome<Imported>, CmdError> {
        let read = netscape::import_report(&p.html)
            .map_err(|e| CmdError::new(ErrorCode::BadParams, e.to_string()))?;
        if read.nodes.is_empty() {
            return Err(CmdError::bad_params(if read.skipped > 0 {
                "the file has no web pages to import"
            } else {
                "the file has no bookmarks to import"
            }));
        }
        let mut tree = ctx.state().bookmarks.clone();
        let folder = tree
            .new_folder(BookmarkTree::ROOT, IMPORT_FOLDER)
            .map_err(refused)?;
        let grafted = tree.add_nodes(folder, &read.nodes).map_err(refused)?;
        keep(ctx, tree)?;
        Ok(Outcome::Ready(Imported {
            added: grafted.added,
            skipped: read.skipped + grafted.skipped,
            folder,
        }))
    }
}

// ---- bookmark.export ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct Exported {
    /// The bookmarks as a Netscape bookmarks file (UTF-8 HTML), titles and addresses escaped.
    pub html: String,
}

/// `bookmark.export {}`, a query: the tree as text. The app writes it to the file the person picks.
pub(crate) struct BookmarkExport;

impl Command for BookmarkExport {
    const ID: &'static str = "bookmark.export";
    const KIND: Kind = Kind::Query;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = Exported;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "the bookmarks as a file's text")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Exported>, CmdError> {
        Ok(Outcome::Ready(Exported {
            html: netscape::export(&ctx.state().bookmarks),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Surface;
    use emblem_domain::BrowserState;
    use emblem_primitives::{IdGen, Millis, SiteUrl};

    #[test]
    fn keep_refuses_invalid_document() {
        let state = BrowserState::default();
        let page = SiteUrl::parse("https://a.example/").unwrap();
        let mut tree = BookmarkTree::new();
        let id = tree.add(BookmarkTree::ROOT, "A", &page).unwrap().id;

        // A tree that is as it should be is kept: one event.
        let mut ctx = Ctx::new(&state, Millis(0), Surface::Ui, IdGen::new());
        assert!(keep(&mut ctx, tree.clone()).is_ok());
        assert_eq!(ctx.finish().events.len(), 1);

        // One a rule is broken in (a title past the limit, which the reader would have to mend on
        // the next launch) is refused: no event, so neither the state nor the store hears of it.
        tree.set_title_for_test(id, &"t".repeat(301));
        assert!(tree.validate().is_err());
        let mut ctx = Ctx::new(&state, Millis(0), Surface::Ui, IdGen::new());
        let err = keep(&mut ctx, tree).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert!(err.message.contains("valid document"), "{}", err.message);
        assert!(!ctx.has_emitted());
    }
}
