//! Bookmarks (F8, inv #18): a tree of folders and links the person keeps, the Bar folder that backs
//! the bookmarks bar, and the Netscape file (`netscape`) that other browsers read and write.
//!
//! - `BookmarkTree` holds the nodes, each with an id (`BookmarkId`) that never changes and is
//!   never given to another node; the counter that makes them is part of the document. The tree
//!   always has a root folder ("Bookmarks", id 1) and a folder under it, the Bar (id 2): neither
//!   can be renamed, moved or removed.
//! - `Node` is a node without an id: what an import reads and what a tree gives back for an export.
//! - `netscape::import` and `netscape::export` are pure text in, text out.
//!
//! **Limits** (a hostile file or a long life must not make the tree unbounded):
//! - at most `MAX_NODES` (20,000) nodes, the root and the Bar included;
//! - no node deeper than `MAX_DEPTH` (32): the root is at depth 0, so a chain of 32 folders below it
//!   is the longest. Nothing here recurses deeper than that, and imports and exports use an
//!   explicit stack as well;
//! - a title is at most `MAX_TITLE_CHARS` (300) characters, an address at most `MAX_URL_BYTES`
//!   (2,048) bytes;
//! - the document, as JSON, at most `MAX_DOC_BYTES` (4 MiB): the store sets a bigger one aside, so
//!   the engine refuses a change that would make one (`BookmarkTree::encoded_len`).
//!
//! **What may be bookmarked.** A web page: `SiteUrl` with the scheme `http` or `https`. `javascript:`
//! (bookmarklets), `data:`, `file:`, `about:` and `emblem:` pages never are (`bookmark_url`), however
//! they arrive: a click, an import, a document read from the disk. The address is kept without its
//! credentials, as the history keeps it.

pub mod netscape;
mod tree;

use emblem_blueprint::SearchEngine;
pub use emblem_primitives::BookmarkId;
use emblem_primitives::{ErrorCode, SiteUrl};

use crate::Persistence;
use crate::address::{Intent, interpret};
use crate::tabs::{Life, Tab};
pub use tree::{Added, BookmarkTree, Grafted, Item, Kind, Repairs};

/// The most nodes a tree holds (the root and the Bar count).
pub const MAX_NODES: usize = 20_000;

/// The deepest a node may be: the root is 0.
pub const MAX_DEPTH: usize = 32;

/// A title is cut to this many characters.
pub const MAX_TITLE_CHARS: usize = 300;

/// An address longer than this (bytes) is not bookmarked.
pub const MAX_URL_BYTES: usize = 2048;

/// The most the document may be as JSON (4 MiB), and the most an import file may be.
pub const MAX_DOC_BYTES: usize = 4 * 1024 * 1024;

/// A node of the tree without its id: the folders and links of a file read by `netscape::import`,
/// and what `BookmarkTree::nodes` gives back. A folder's children are in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Folder { title: String, children: Vec<Node> },
    Link { title: String, url: SiteUrl },
}

/// Why the tree refused a change. Each is the state it was left in: unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BookmarkError {
    /// No node has that id.
    #[error("there is no such bookmark or folder")]
    NotFound,
    /// The place is a link, which holds nothing.
    #[error("that is a bookmark, not a folder")]
    NotAFolder,
    /// The root and the Bar stay where they are, with their names.
    #[error("the Bookmarks folder and the Bar cannot be renamed, moved or removed")]
    Protected,
    /// A folder cannot go into itself or into a folder inside it.
    #[error("a folder cannot be moved into itself or into a folder inside it")]
    IntoItself,
    /// The node is a folder where a bookmark was asked for (`BookmarkTree::edit`).
    #[error("that is a folder, not a bookmark")]
    NotALink,
    /// The folder a bookmark was to go in has been removed.
    #[error("that folder is no longer there")]
    FolderGone,
    /// Another bookmark of the same page is in that folder.
    #[error("this page is already in that folder")]
    Twice,
    /// The folders would nest deeper than `MAX_DEPTH`.
    #[error("folders may nest 32 deep at most")]
    TooDeep,
    /// Only a web page (`http`, `https`, up to 2,048 bytes) can be bookmarked.
    #[error("only a web page (http or https) can be bookmarked")]
    BadUrl,
    /// A folder needs a name.
    #[error("a folder needs a name")]
    BadTitle,
    /// The tree holds `MAX_NODES` nodes already.
    #[error("there are as many bookmarks as Emblem keeps (20,000)")]
    Full,
}

impl BookmarkError {
    /// The code a command answers with: `NotFound` for a missing node, `Unavailable` when the tree
    /// is full, `BadParams` for the rest (the caller asked for something that cannot be).
    pub fn code(self) -> ErrorCode {
        match self {
            BookmarkError::NotFound | BookmarkError::FolderGone => ErrorCode::NotFound,
            BookmarkError::Full => ErrorCode::Unavailable,
            BookmarkError::NotAFolder
            | BookmarkError::NotALink
            | BookmarkError::Twice
            | BookmarkError::Protected
            | BookmarkError::IntoItself
            | BookmarkError::TooDeep
            | BookmarkError::BadUrl
            | BookmarkError::BadTitle => ErrorCode::BadParams,
        }
    }
}

/// A title as it is kept: control characters and runs of blanks become one space, the ends are
/// trimmed, and it is cut to `MAX_TITLE_CHARS` characters (on a character, never in the middle of
/// one). A title that is all blanks is empty.
pub fn clean_title(raw: &str) -> String {
    let mut out = String::new();
    let mut count = 0_usize;
    let mut gap = false;
    for c in raw.chars() {
        if c.is_control() || c.is_whitespace() {
            gap = true;
            continue;
        }
        let space = gap && !out.is_empty();
        if count + usize::from(space) + 1 > MAX_TITLE_CHARS {
            break;
        }
        if space {
            out.push(' ');
            count += 1;
        }
        gap = false;
        out.push(c);
        count += 1;
    }
    out
}

/// The address a bookmark keeps for `url`: the page without its credentials. `BadUrl` for a scheme
/// other than `http` and `https` (`javascript:`, `data:`, `file:`, `about:`, `emblem:`, ...) and for
/// an address over `MAX_URL_BYTES`.
pub fn bookmark_url(url: &SiteUrl) -> Result<SiteUrl, BookmarkError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(BookmarkError::BadUrl);
    }
    let clean = if url.has_credentials() {
        SiteUrl::parse(&url.display_without_credentials()).map_err(|_| BookmarkError::BadUrl)?
    } else {
        url.clone()
    };
    if clean.as_str().len() > MAX_URL_BYTES {
        return Err(BookmarkError::BadUrl);
    }
    Ok(clean)
}

/// The address a person typed for a bookmark: read as the address field reads it (`interpret`, so
/// `example.com` is `https://example.com/`), then held to `bookmark_url`. `BadUrl` for text the field
/// would search for, for one of Emblem's own pages, and for anything that is not a web page.
pub fn typed_address(text: &str) -> Result<SiteUrl, BookmarkError> {
    // The engine is only for a search's address, which is refused here whichever it is.
    match interpret(text, SearchEngine::DuckDuckGo) {
        Intent::Go(url) => bookmark_url(&url),
        Intent::Search { .. } | Intent::UnknownPage { .. } | Intent::Empty => {
            Err(BookmarkError::BadUrl)
        }
    }
}

/// The page of `tab` as a bookmark would keep it, or a short reason a person can read why nothing
/// is kept of it: a private or a bench tab (R4), a tab with no page, an Emblem page, not a web page.
pub fn page_to_keep(tab: &Tab) -> Result<SiteUrl, &'static str> {
    if tab.persistence() == Persistence::Never {
        return Err("nothing from this tab is kept");
    }
    let url = tab.url.as_ref().ok_or("the tab has no page yet")?;
    if tab.life == Life::Internal || url.is_internal() {
        return Err("it is an Emblem page");
    }
    bookmark_url(url).map_err(|_| "only web pages (http or https) can be bookmarked")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    #[test]
    fn errors_map_to_the_codes_a_command_answers_with() {
        for (e, code) in [
            (BookmarkError::NotFound, ErrorCode::NotFound),
            (BookmarkError::Full, ErrorCode::Unavailable),
            (BookmarkError::NotAFolder, ErrorCode::BadParams),
            (BookmarkError::NotALink, ErrorCode::BadParams),
            (BookmarkError::FolderGone, ErrorCode::NotFound),
            (BookmarkError::Twice, ErrorCode::BadParams),
            (BookmarkError::Protected, ErrorCode::BadParams),
            (BookmarkError::IntoItself, ErrorCode::BadParams),
            (BookmarkError::TooDeep, ErrorCode::BadParams),
            (BookmarkError::BadUrl, ErrorCode::BadParams),
            (BookmarkError::BadTitle, ErrorCode::BadParams),
        ] {
            assert_eq!(e.code(), code, "{e:?}");
            assert!(!e.to_string().is_empty());
        }
    }

    #[test]
    fn a_title_is_one_clean_line_of_at_most_300_characters() {
        assert_eq!(clean_title("  a \n\t b\u{0}\u{7}c  "), "a b c");
        assert_eq!(clean_title(""), "");
        assert_eq!(clean_title(" \n "), "");
        // A non-breaking space and an ideographic one are blanks too.
        assert_eq!(clean_title("a\u{a0}\u{3000}b"), "a b");
        let long = "x".repeat(1_000);
        assert_eq!(clean_title(&long).chars().count(), MAX_TITLE_CHARS);
        // The cut counts the blanks it keeps, and never ends in one.
        let spaced = "ab ".repeat(200);
        let cut = clean_title(&spaced);
        assert!(cut.chars().count() <= MAX_TITLE_CHARS);
        assert!(!cut.ends_with(' '));
        // Whole characters, not bytes.
        assert_eq!(clean_title(&"\u{1f980}".repeat(400)).chars().count(), 300);
    }

    #[test]
    fn only_http_and_https_pages_are_kept_and_without_credentials() {
        assert_eq!(
            bookmark_url(&url("https://u:p@a.example/x?y#z"))
                .unwrap()
                .as_str(),
            "https://a.example/x?y#z"
        );
        assert_eq!(
            bookmark_url(&url("http://a.example/")).unwrap().as_str(),
            "http://a.example/"
        );
        for bad in [
            "about:blank",
            "file:///x",
            "emblem://settings",
            "emblem://bookmarks",
        ] {
            assert_eq!(bookmark_url(&url(bad)), Err(BookmarkError::BadUrl), "{bad}");
        }
    }

    #[test]
    fn a_typed_address_is_read_as_the_address_field_reads_it() {
        for (typed, kept) in [
            ("https://a.example/x?y#z", "https://a.example/x?y#z"),
            ("  example.com/a ", "https://example.com/a"),
            ("localhost:3000", "http://localhost:3000/"),
        ] {
            let got = typed_address(typed).map(|u| u.as_str().to_owned());
            assert_eq!(got.as_deref(), Ok(kept), "{typed}");
        }
        for bad in [
            "",
            "   ",
            "rust book",
            "nonsense",
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/hosts",
            "about:blank",
            "emblem://history",
            "emblem://nonsense",
            "https://",
        ] {
            assert_eq!(typed_address(bad), Err(BookmarkError::BadUrl), "{bad}");
        }
        let long = format!("https://a.example/{}", "x".repeat(MAX_URL_BYTES));
        assert_eq!(typed_address(&long), Err(BookmarkError::BadUrl));
    }
}
