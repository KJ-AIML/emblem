//! Reading mode (F9, inv #13), the pure half: `extract` takes the article out of a page's HTML and
//! `render` writes it as the HTML of a reader page. The web engine shows that page in a locked-down
//! view (JavaScript off, a data store of its own); the engine's `reader.toggle` asks for the page's
//! HTML and puts the result in a tab.
//!
//! The page is untrusted, so the article is *data*, never markup:
//! - `extract` parses the HTML with a real HTML5 parser (`dom`) and keeps text, headings, quotes,
//!   list items, preformatted text and images (`Block`). No link, no `href`, no attribute of the
//!   page survives: anchor text stays as text.
//! - `render` writes the blocks into one fixed template, with `& < > " '` escaped everywhere. An
//!   image is written only if its address is `http` or `https`, and only as `src` and `alt`. The
//!   page carries a `Content-Security-Policy` of `default-src 'none'; img-src http: https:;
//!   style-src 'unsafe-inline'` and a no-referrer policy as a second line of defence.
//!
//! **Bounded work (R5).** A hostile page of up to `MAX_HTML_CHARS` characters is read in bounded
//! memory and in bounded time. What bounds what:
//! - *Memory.* The HTML is capped (`MAX_HTML_CHARS`). The parse keeps at most `MAX_NODES` nodes and
//!   ignores what is nested deeper than `MAX_DEPTH` (a browser's own limit). It keeps an attribute
//!   only where reading mode reads it (a per-tag allowlist, `dom`), cut to a few hundred characters
//!   a value, and at most `MAX_ATTR_BYTES` of attribute text in all (counted in the arena:
//!   `html5ever` re-creates an unclosed formatting element, with its attributes, for every block
//!   that follows, so the page's size does not bound them). The article is cut at `MAX_BLOCKS`
//!   blocks, `MAX_BLOCK_CHARS` characters a block, `MAX_TEXT_CHARS` in all, `MAX_IMAGES` images,
//!   and `MAX_RENDERED_BYTES` of output.
//! - *Time.* The caller passes a `Budget` (the domain reads no clock: the engine supplies one backed
//!   by a real `Instant`, about 250 ms for a whole extraction). It is asked between the 4 KB chunks
//!   the parse is fed in (one tag with a hundred thousand attributes costs the tokenizer the square
//!   of that, and makes no node to stop at), and every few hundred steps of the walk and of the
//!   scoring. When it is spent the parse stops, the walk stops, the scoring stops, and what was
//!   read is what is used (the first chunk, the first slice of each stage, always is: a page whose
//!   article is at the top is read however hostile the rest). Our own stages (the walk, the
//!   scoring, the render) are linear in what they were given. The parse is `html5ever`'s, and
//!   two of its shapes are not: one tag with very many attributes (the tokenizer's duplicate check)
//!   and many unclosed formatting elements over many blocks (re-created for each block, depth x
//!   tags); those are bounded only by the clock, so a hostile page costs up to the budget and then
//!   is read as far as it got.
//! - *Stack.* Every walk keeps its own stack: nothing recurses (a stack overflow aborts, no
//!   `catch_unwind` sees it), and the arena has a flat drop.
//!
//! Nothing here indexes a slice or unwraps.
//!
//! **Is it an article?** `extract` answers `None` ("reading mode is not available on this page")
//! unless the article has at least `ARTICLE_MIN_CHARS` characters of prose in at least
//! `ARTICLE_MIN_PARAGRAPHS` paragraphs. Prose is scored per container (`extract`): the text of the
//! page's paragraphs, minus what is link, and a paragraph that is mostly link counts for nothing.

mod dom;
mod extract;
mod render;

use std::collections::BTreeMap;

use emblem_primitives::{SiteUrl, TabId};

pub use extract::extract;
pub use render::render;

/// Whether the time `extract` was given is spent. The domain reads no clock (it is pure): the caller
/// passes one that does, and `extract` asks it between chunks of the parse and every few hundred
/// steps of what follows. Once it answers `true` it should go on answering `true`.
pub trait Budget {
    fn spent(&self) -> bool;
}

/// A `Budget` that is never spent: for a caller with no clock (a test, a page already known small).
/// The caps still hold; only the time is not bounded.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unlimited;

impl Budget for Unlimited {
    fn spent(&self) -> bool {
        false
    }
}

/// Budgets for the tests of this module: deterministic, no clock.
#[cfg(test)]
pub(crate) mod testing {
    use std::cell::Cell;

    use super::Budget;

    /// Not spent for the first `n` questions, spent from then on.
    pub(crate) struct After(pub Cell<usize>);

    impl After {
        pub(crate) fn new(n: usize) -> After {
            After(Cell::new(n))
        }
    }

    impl Budget for After {
        fn spent(&self) -> bool {
            match self.0.get() {
                0 => true,
                n => {
                    self.0.set(n - 1);
                    false
                }
            }
        }
    }
}

/// The longest page `extract` reads, in characters. The script that reads the page's HTML refuses
/// a longer one too (`engine`'s `reader.toggle`), so a huge page is never copied across.
pub const MAX_HTML_CHARS: usize = 2_000_000;

/// The most nodes the parse keeps: past it the parse stops (what was read so far is still read).
pub const MAX_NODES: usize = 200_000;

/// The most attribute text the parse keeps, in bytes, all elements together: past it elements get
/// no attributes (the page is read as if it had none).
pub const MAX_ATTR_BYTES: usize = 8 * 1024 * 1024;

/// How deep the parse nests. A browser flattens at 512 too; deeper content is ignored.
pub const MAX_DEPTH: usize = 512;

/// The most blocks an article has.
pub const MAX_BLOCKS: usize = 2_000;

/// The most characters one block has: a longer one is cut.
pub const MAX_BLOCK_CHARS: usize = 20_000;

/// The most characters of text an article has in all.
pub const MAX_TEXT_CHARS: usize = 300_000;

/// The most images an article has: each one is a request the reader page makes.
pub const MAX_IMAGES: usize = 40;

/// The most bytes `render` writes. The reader tab keeps its HTML for as long as it lives, so this
/// is also the most a reader tab costs in kept text.
pub const MAX_RENDERED_BYTES: usize = 1_000_000;

/// An article has at least this many characters of prose (paragraph text), or the page is not one.
pub const ARTICLE_MIN_CHARS: usize = 200;

/// An article has at least this many paragraphs, or the page is not one.
pub const ARTICLE_MIN_PARAGRAPHS: usize = 3;

/// One piece of an article.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A heading. `level` is the page's (1 to 6); the page is written with `h2` to `h6` (the
    /// article's own title is its `h1`).
    Heading { level: u8, text: String },
    /// A paragraph. A line break inside it is a `\n`.
    Paragraph(String),
    /// A quotation.
    Quote(String),
    /// One item of a list; neighbours of the same kind are written as one list.
    ListItem { ordered: bool, text: String },
    /// Preformatted text (code): its own spaces and line breaks.
    Preformatted(String),
    /// A picture: `src` is `http` or `https` (`extract` keeps nothing else; `render` checks again)
    /// and read against the page's address.
    Image { src: SiteUrl, alt: String },
}

/// The article of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Article {
    pub title: String,
    pub byline: Option<String>,
    pub blocks: Vec<Block>,
}

/// How the reader page is coloured. One template: `Auto` follows the system's light or dark
/// appearance with a `prefers-color-scheme` query, the other two fix it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReaderTheme {
    #[default]
    Auto,
    Light,
    Dark,
}

/// The reading page a reader tab shows, kept in memory for as long as the tab lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderPage {
    /// The tab that was read: the `N` of `emblem://reader?tab=N`.
    pub source: TabId,
    /// The reader tab itself.
    pub tab: TabId,
    /// The address of the page that was read (the web view's base URL).
    pub url: SiteUrl,
    /// What `render` wrote, at most `MAX_RENDERED_BYTES`.
    pub html: String,
}

/// The reading pages that are open, one per tab that was read (R1: a reader tab sleeps with its
/// view destroyed and wakes from this). Runtime only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Readers {
    pages: BTreeMap<TabId, ReaderPage>,
}

impl Readers {
    /// Keeps `html` as the page tab `tab` shows for tab `source` (read at `url`), in place of
    /// whatever either tab had. Nothing over `MAX_RENDERED_BYTES` is kept.
    pub fn keep(&mut self, source: TabId, tab: TabId, url: &SiteUrl, html: &str) {
        if html.len() > MAX_RENDERED_BYTES {
            return;
        }
        self.drop_tab(tab);
        self.pages.insert(
            source,
            ReaderPage {
                source,
                tab,
                url: url.clone(),
                html: html.to_owned(),
            },
        );
    }

    /// The page open for the tab `source`, if there is one.
    pub fn of_source(&self, source: TabId) -> Option<&ReaderPage> {
        self.pages.get(&source)
    }

    /// The page the reader tab `tab` shows.
    pub fn of_tab(&self, tab: TabId) -> Option<&ReaderPage> {
        self.pages.values().find(|p| p.tab == tab)
    }

    /// Forgets the page of the reader tab `tab` (it closed, or went to another page).
    pub fn drop_tab(&mut self, tab: TabId) {
        self.pages.retain(|_, p| p.tab != tab);
    }

    /// How many pages are open.
    pub fn len(&self) -> usize {
        self.pages.len()
    }

    /// Is no page open?
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }
}
