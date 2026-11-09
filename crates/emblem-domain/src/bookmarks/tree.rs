//! `BookmarkTree`: the folders and links, their order, and the rules that keep them in bounds (see
//! the module docs of `bookmarks` for the limits).
//!
//! Nodes live in a map by id; a folder lists its children's ids in order and a node knows its
//! parent. The document on disk is flat as well (one row per node, parents before children), so
//! neither writing nor reading recurses, and a hostile document cannot overflow the stack. Reading
//! is strict: a document that breaks a rule (a cycle, a repeated id, a link that is not a web page,
//! a node past the limits) is an error and is set aside whole by the store, never half-used.

use std::collections::{BTreeMap, HashSet};

use emblem_primitives::{BookmarkId, SiteUrl};
use serde::de::Error as _;
use serde::ser::{SerializeSeq, SerializeStruct};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{
    BookmarkError, MAX_DEPTH, MAX_NODES, MAX_TITLE_CHARS, Node, bookmark_url, clean_title,
};

/// The version of the document's format. A document of another version is unreadable.
const VERSION: u32 = 1;

/// What a folder created without a name in an imported file is called.
const UNTITLED: &str = "Untitled";

/// One node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The folder it is in; `None` for the root only.
    pub parent: Option<BookmarkId>,
    /// Its title (a folder's name), clean and at most 300 characters.
    pub title: String,
    pub kind: Kind,
}

/// A folder (its children, in order) or a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Folder(Vec<BookmarkId>),
    Link(SiteUrl),
}

/// What `BookmarkTree::add` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Added {
    /// The bookmark: the new one, or the one that was in that folder already.
    pub id: BookmarkId,
    /// False when the page was in the folder already and nothing was made.
    pub created: bool,
}

/// What `BookmarkTree::add_nodes` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grafted {
    /// Folders and links made.
    pub added: usize,
    /// Links left out: not a web page, or in their folder already.
    pub skipped: usize,
}

/// The bookmarks. See the module docs of `bookmarks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkTree {
    /// The id the next node gets; greater than every id in use, and never goes down.
    next: u64,
    items: BTreeMap<BookmarkId, Item>,
}

impl Default for BookmarkTree {
    fn default() -> Self {
        BookmarkTree::new()
    }
}

impl BookmarkTree {
    /// The root folder, "Bookmarks".
    pub const ROOT: BookmarkId = BookmarkId(1);
    /// The Bar, a folder in the root: what the bookmarks bar shows.
    pub const BAR: BookmarkId = BookmarkId(2);

    /// A tree with the root and the Bar, and nothing else.
    pub fn new() -> BookmarkTree {
        let mut items = BTreeMap::new();
        items.insert(
            Self::ROOT,
            Item {
                parent: None,
                title: "Bookmarks".to_owned(),
                kind: Kind::Folder(vec![Self::BAR]),
            },
        );
        items.insert(
            Self::BAR,
            Item {
                parent: Some(Self::ROOT),
                title: "Bar".to_owned(),
                kind: Kind::Folder(Vec::new()),
            },
        );
        BookmarkTree { next: 3, items }
    }

    /// How many nodes there are, the root and the Bar included (the limit counts them).
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Is there nothing but the root and the Bar?
    pub fn is_empty(&self) -> bool {
        self.items.len() <= 2
    }

    pub fn get(&self, id: BookmarkId) -> Option<&Item> {
        self.items.get(&id)
    }

    /// The ids in a folder, in order; none for a link or an id that is not there.
    pub fn children(&self, id: BookmarkId) -> &[BookmarkId] {
        match self.items.get(&id).map(|i| &i.kind) {
            Some(Kind::Folder(children)) => children,
            _ => &[],
        }
    }

    /// How deep a node is: the root is 0.
    pub fn depth(&self, id: BookmarkId) -> Option<usize> {
        let mut depth = 0;
        let mut at = self.items.get(&id)?;
        while let Some(parent) = at.parent {
            depth += 1;
            // The bound keeps a damaged tree from looping; `validate` says a real one is shorter.
            if depth > MAX_DEPTH + 1 {
                return None;
            }
            at = self.items.get(&parent)?;
        }
        Some(depth)
    }

    /// The deepest node below `id`, in levels (0 for a link and for a folder with nothing in it).
    fn height(&self, id: BookmarkId) -> usize {
        let mut deepest = 0;
        let mut stack = vec![(id, 0_usize)];
        while let Some((at, level)) = stack.pop() {
            deepest = deepest.max(level);
            for child in self.children(at) {
                stack.push((*child, level + 1));
            }
        }
        deepest
    }

    /// Is `node` `ancestor` itself, or inside it?
    fn is_within(&self, node: BookmarkId, ancestor: BookmarkId) -> bool {
        let mut at = Some(node);
        let mut steps = 0;
        while let Some(id) = at {
            if id == ancestor {
                return true;
            }
            steps += 1;
            if steps > MAX_DEPTH + 2 {
                return false;
            }
            at = self.items.get(&id).and_then(|i| i.parent);
        }
        false
    }

    fn folder(&self, id: BookmarkId) -> Result<&Vec<BookmarkId>, BookmarkError> {
        match self.items.get(&id).map(|i| &i.kind) {
            Some(Kind::Folder(children)) => Ok(children),
            Some(Kind::Link(_)) => Err(BookmarkError::NotAFolder),
            None => Err(BookmarkError::NotFound),
        }
    }

    fn alloc(&mut self) -> Result<BookmarkId, BookmarkError> {
        let id = self.next;
        self.next = id.checked_add(1).ok_or(BookmarkError::Full)?;
        Ok(BookmarkId(id))
    }

    /// Puts a new node last in `parent` (which the caller has checked is a folder).
    fn push(
        &mut self,
        parent: BookmarkId,
        title: String,
        kind: Kind,
    ) -> Result<BookmarkId, BookmarkError> {
        let id = self.alloc()?;
        self.items.insert(
            id,
            Item {
                parent: Some(parent),
                title,
                kind,
            },
        );
        if let Some(Item {
            kind: Kind::Folder(children),
            ..
        }) = self.items.get_mut(&parent)
        {
            children.push(id);
        }
        Ok(id)
    }

    /// Room for one more node in `parent`: its depth and the count.
    fn room_for_one(&self, parent: BookmarkId) -> Result<(), BookmarkError> {
        if self.depth(parent).is_none_or(|d| d + 1 > MAX_DEPTH) {
            return Err(BookmarkError::TooDeep);
        }
        if self.items.len() >= MAX_NODES {
            return Err(BookmarkError::Full);
        }
        Ok(())
    }

    /// Bookmarks `url` in the folder `parent`, last, called `title` (its address when the title is
    /// blank). A page that is in that folder already is not added again: the answer is its id, with
    /// `created` false and the old title kept. The address is kept without credentials; anything
    /// but a web page is `BadUrl`.
    pub fn add(
        &mut self,
        parent: BookmarkId,
        title: &str,
        url: &SiteUrl,
    ) -> Result<Added, BookmarkError> {
        let url = bookmark_url(url)?;
        let children = self.folder(parent)?;
        for id in children {
            if let Some(Item {
                kind: Kind::Link(have),
                ..
            }) = self.items.get(id)
                && *have == url
            {
                return Ok(Added {
                    id: *id,
                    created: false,
                });
            }
        }
        self.room_for_one(parent)?;
        let title = clean_title(title);
        let title = if title.is_empty() {
            url.as_str().to_owned()
        } else {
            title
        };
        let id = self.push(parent, title, Kind::Link(url))?;
        Ok(Added { id, created: true })
    }

    /// A new, empty folder last in `parent`. A blank name is `BadTitle`.
    pub fn new_folder(
        &mut self,
        parent: BookmarkId,
        title: &str,
    ) -> Result<BookmarkId, BookmarkError> {
        self.folder(parent)?;
        let title = clean_title(title);
        if title.is_empty() {
            return Err(BookmarkError::BadTitle);
        }
        self.room_for_one(parent)?;
        self.push(parent, title, Kind::Folder(Vec::new()))
    }

    /// Gives a node a new title. A link with a blank one is called by its address; a folder with a
    /// blank one is `BadTitle`. The root and the Bar are `Protected`.
    pub fn rename(&mut self, id: BookmarkId, title: &str) -> Result<(), BookmarkError> {
        let item = self.items.get(&id).ok_or(BookmarkError::NotFound)?;
        if id == Self::ROOT || id == Self::BAR {
            return Err(BookmarkError::Protected);
        }
        let mut title = clean_title(title);
        if title.is_empty() {
            match &item.kind {
                Kind::Link(url) => title = url.as_str().to_owned(),
                Kind::Folder(_) => return Err(BookmarkError::BadTitle),
            }
        }
        if let Some(item) = self.items.get_mut(&id) {
            item.title = title;
        }
        Ok(())
    }

    /// Moves a node into the folder `parent`, to place `index` among what is there once the node
    /// is out of it (the end when `index` is `None` or too big). Refused when the node is the root
    /// or the Bar, when `parent` is the node or inside it (`IntoItself`), and when the node and what
    /// is in it would end up deeper than `MAX_DEPTH`.
    pub fn move_to(
        &mut self,
        id: BookmarkId,
        parent: BookmarkId,
        index: Option<usize>,
    ) -> Result<(), BookmarkError> {
        if id == Self::ROOT || id == Self::BAR {
            return Err(BookmarkError::Protected);
        }
        let old_parent = self.items.get(&id).ok_or(BookmarkError::NotFound)?.parent;
        self.folder(parent)?;
        if self.is_within(parent, id) {
            return Err(BookmarkError::IntoItself);
        }
        let below = self.depth(parent).ok_or(BookmarkError::TooDeep)? + 1 + self.height(id);
        if below > MAX_DEPTH {
            return Err(BookmarkError::TooDeep);
        }
        if let Some(old) = old_parent
            && let Some(Item {
                kind: Kind::Folder(children),
                ..
            }) = self.items.get_mut(&old)
        {
            children.retain(|c| *c != id);
        }
        if let Some(Item {
            kind: Kind::Folder(children),
            ..
        }) = self.items.get_mut(&parent)
        {
            let at = index.map_or(children.len(), |i| i.min(children.len()));
            children.insert(at, id);
        }
        if let Some(item) = self.items.get_mut(&id) {
            item.parent = Some(parent);
        }
        Ok(())
    }

    /// Takes a node out, with everything inside it. How many nodes went. The root and the Bar are
    /// `Protected`. Ids are not handed out again.
    pub fn remove(&mut self, id: BookmarkId) -> Result<usize, BookmarkError> {
        let parent = self.items.get(&id).ok_or(BookmarkError::NotFound)?.parent;
        if id == Self::ROOT || id == Self::BAR {
            return Err(BookmarkError::Protected);
        }
        if let Some(parent) = parent
            && let Some(Item {
                kind: Kind::Folder(children),
                ..
            }) = self.items.get_mut(&parent)
        {
            children.retain(|c| *c != id);
        }
        let mut gone = 0;
        let mut stack = vec![id];
        while let Some(at) = stack.pop() {
            if let Some(item) = self.items.remove(&at) {
                gone += 1;
                if let Kind::Folder(children) = item.kind {
                    stack.extend(children);
                }
            }
        }
        Ok(gone)
    }

    /// Grafts the forest `nodes` into the folder `parent`, after what is there. A link that is not a
    /// web page is skipped, and so is one that is in its folder already; a folder with no name is
    /// called "Untitled". Nothing is added when the forest would make the tree too deep or hold
    /// more than `MAX_NODES` nodes (`TooDeep`, `Full`): the check is made first, on all of it.
    pub fn add_nodes(
        &mut self,
        parent: BookmarkId,
        nodes: &[Node],
    ) -> Result<Grafted, BookmarkError> {
        let existing = self.folder(parent)?;
        let (count, levels) = measure(nodes);
        let base = self.depth(parent).ok_or(BookmarkError::TooDeep)?;
        if base + levels > MAX_DEPTH {
            return Err(BookmarkError::TooDeep);
        }
        let fits = self
            .items
            .len()
            .checked_add(count)
            .is_some_and(|n| n <= MAX_NODES);
        let ids_left = self
            .next
            .checked_add(u64::try_from(count).unwrap_or(u64::MAX))
            .is_some();
        if !fits || !ids_left {
            return Err(BookmarkError::Full);
        }

        // What is in the folder being filled, so a repeat is found at once: for the folder that
        // exists, what it holds; for a new folder, nothing.
        let seen: HashSet<String> = existing
            .iter()
            .filter_map(|id| match self.items.get(id).map(|i| &i.kind) {
                Some(Kind::Link(url)) => Some(url.as_str().to_owned()),
                _ => None,
            })
            .collect();
        struct Fill<'a> {
            folder: BookmarkId,
            rest: std::slice::Iter<'a, Node>,
            seen: HashSet<String>,
        }
        let mut done = Grafted {
            added: 0,
            skipped: 0,
        };
        let mut stack = vec![Fill {
            folder: parent,
            rest: nodes.iter(),
            seen,
        }];
        while let Some(top) = stack.last_mut() {
            let Some(node) = top.rest.next() else {
                stack.pop();
                continue;
            };
            let folder = top.folder;
            match node {
                Node::Link { title, url } => {
                    let Ok(url) = bookmark_url(url) else {
                        done.skipped += 1;
                        continue;
                    };
                    if !top.seen.insert(url.as_str().to_owned()) {
                        done.skipped += 1;
                        continue;
                    }
                    let title = clean_title(title);
                    let title = if title.is_empty() {
                        url.as_str().to_owned()
                    } else {
                        title
                    };
                    self.push(folder, title, Kind::Link(url))?;
                    done.added += 1;
                }
                Node::Folder { title, children } => {
                    let title = clean_title(title);
                    let title = if title.is_empty() {
                        UNTITLED.to_owned()
                    } else {
                        title
                    };
                    let id = self.push(folder, title, Kind::Folder(Vec::new()))?;
                    done.added += 1;
                    stack.push(Fill {
                        folder: id,
                        rest: children.iter(),
                        seen: HashSet::new(),
                    });
                }
            }
        }
        Ok(done)
    }

    /// Every link, in the order they were made: `(id, title, address)`.
    pub fn links(&self) -> impl Iterator<Item = (BookmarkId, &str, &SiteUrl)> {
        self.items.iter().filter_map(|(id, item)| match &item.kind {
            Kind::Link(url) => Some((*id, item.title.as_str(), url)),
            Kind::Folder(_) => None,
        })
    }

    /// Every node but the root, in tree order: a folder, then what is in it, then the next.
    fn preorder(&self) -> Vec<BookmarkId> {
        let mut out = Vec::with_capacity(self.items.len());
        let mut stack: Vec<BookmarkId> = self.children(Self::ROOT).iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            out.push(id);
            stack.extend(self.children(id).iter().rev().copied());
        }
        out
    }

    /// Every folder, the root first, in tree order: `(id, depth, title)`. What a "Move to…" lists.
    pub fn folders(&self) -> Vec<(BookmarkId, usize, &str)> {
        let mut out = Vec::new();
        let mut stack = vec![(Self::ROOT, 0_usize)];
        while let Some((id, depth)) = stack.pop() {
            let Some(item) = self.items.get(&id) else {
                continue;
            };
            if let Kind::Folder(children) = &item.kind {
                out.push((id, depth, item.title.as_str()));
                stack.extend(children.iter().rev().map(|c| (*c, depth + 1)));
            }
        }
        out
    }

    /// The nodes that match `text`, in tree order (the root is never one): every word of `text`
    /// (split on blanks, ignoring case) must be in the node's title, or in its address for a link.
    /// Nothing typed matches every node.
    pub fn find(&self, text: &str) -> Vec<BookmarkId> {
        let terms: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
        self.preorder()
            .into_iter()
            .filter(|id| {
                let Some(item) = self.items.get(id) else {
                    return false;
                };
                if terms.is_empty() {
                    return true;
                }
                let mut hay = item.title.to_lowercase();
                if let Kind::Link(url) = &item.kind {
                    hay.push(' ');
                    hay.push_str(&url.as_str().to_lowercase());
                }
                terms.iter().all(|t| hay.contains(t.as_str()))
            })
            .collect()
    }

    /// What is in the folder `folder`, as nodes without ids (for an export). `None` for an id that
    /// is not a folder.
    pub fn nodes(&self, folder: BookmarkId) -> Option<Vec<Node>> {
        struct Frame<'a> {
            title: &'a str,
            ids: &'a [BookmarkId],
            at: usize,
            built: Vec<Node>,
        }
        self.folder(folder).ok()?;
        let mut stack = vec![Frame {
            title: "",
            ids: self.children(folder),
            at: 0,
            built: Vec::new(),
        }];
        let mut result = None;
        while let Some(top) = stack.last_mut() {
            if let Some(id) = top.ids.get(top.at).copied() {
                top.at += 1;
                let Some(item) = self.items.get(&id) else {
                    continue;
                };
                match &item.kind {
                    Kind::Link(url) => top.built.push(Node::Link {
                        title: item.title.clone(),
                        url: url.clone(),
                    }),
                    Kind::Folder(children) => stack.push(Frame {
                        title: &item.title,
                        ids: children,
                        at: 0,
                        built: Vec::new(),
                    }),
                }
            } else {
                let done = stack.pop()?;
                match stack.last_mut() {
                    Some(parent) => parent.built.push(Node::Folder {
                        title: done.title.to_owned(),
                        children: done.built,
                    }),
                    None => result = Some(done.built),
                }
            }
        }
        result
    }

    /// How many bytes the document is as JSON, counted without building it.
    pub fn encoded_len(&self) -> usize {
        struct Count(usize);
        impl std::io::Write for Count {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0 = self.0.saturating_add(buf.len());
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut count = Count(0);
        match serde_json::to_writer(&mut count, self) {
            Ok(()) => count.0,
            Err(_) => usize::MAX,
        }
    }

    /// Reads a document. Strict (see the module docs): any rule it breaks is an error.
    pub fn from_json(bytes: &[u8]) -> Result<BookmarkTree, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    /// Checks every rule of the tree: the root and the Bar are in place, every node has the parent
    /// its folder says, there are no repeats or orphans, nothing is deeper than `MAX_DEPTH`, there
    /// are at most `MAX_NODES` nodes, and the id counter is ahead of every id. The text says which
    /// rule failed. Operations keep these true; a document read from disk is held to them.
    pub fn validate(&self) -> Result<(), String> {
        if self.items.len() > MAX_NODES {
            return Err(format!("{} nodes", self.items.len()));
        }
        let root = self.items.get(&Self::ROOT).ok_or("no root")?;
        if root.parent.is_some() || !matches!(root.kind, Kind::Folder(_)) {
            return Err("the root is not a folder at the top".to_owned());
        }
        let bar = self.items.get(&Self::BAR).ok_or("no bar")?;
        if bar.parent != Some(Self::ROOT) || !matches!(bar.kind, Kind::Folder(_)) {
            return Err("the bar is not a folder in the root".to_owned());
        }
        if self.items.keys().any(|id| id.0 >= self.next || id.0 == 0) {
            return Err("an id is not below the counter".to_owned());
        }
        let mut seen = HashSet::new();
        let mut stack = vec![(Self::ROOT, 0_usize)];
        while let Some((id, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                return Err(format!("a node at depth {depth}"));
            }
            if !seen.insert(id) {
                return Err("a node is in two places".to_owned());
            }
            let item = self.items.get(&id).ok_or("a folder lists a missing node")?;
            if item.title.chars().count() > MAX_TITLE_CHARS {
                return Err("a title is too long".to_owned());
            }
            if let Kind::Folder(children) = &item.kind {
                for child in children {
                    let kid = self
                        .items
                        .get(child)
                        .ok_or("a folder lists a missing node")?;
                    if kid.parent != Some(id) {
                        return Err(
                            "a node names another parent than the one that lists it".to_owned()
                        );
                    }
                    stack.push((*child, depth + 1));
                }
            }
        }
        if seen.len() != self.items.len() {
            return Err("a node is not under the root".to_owned());
        }
        Ok(())
    }
}

/// How many nodes `nodes` hold, and how many levels deep they go (a link at the top is level 1).
fn measure(nodes: &[Node]) -> (usize, usize) {
    let (mut count, mut levels) = (0_usize, 0_usize);
    let mut stack: Vec<(&[Node], usize)> = vec![(nodes, 1)];
    while let Some((list, level)) = stack.pop() {
        for node in list {
            count += 1;
            levels = levels.max(level);
            if let Node::Folder { children, .. } = node {
                stack.push((children, level + 1));
            }
        }
    }
    (count, levels)
}

// ---- the document -----------------------------------------------------------------------------

/// A row as it is written: a flat list, parents before children, each folder's children in order.
#[derive(Serialize)]
struct RowOut<'a> {
    id: BookmarkId,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<BookmarkId>,
    title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<&'a str>,
}

struct RowsOut<'a>(&'a BookmarkTree);

impl Serialize for RowsOut<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let tree = self.0;
        let mut seq = serializer.serialize_seq(Some(tree.items.len()))?;
        // The root, then the rest in tree order.
        let order = std::iter::once(BookmarkTree::ROOT).chain(tree.preorder());
        for id in order {
            let Some(item) = tree.items.get(&id) else {
                continue;
            };
            seq.serialize_element(&RowOut {
                id,
                parent: item.parent,
                title: &item.title,
                url: match &item.kind {
                    Kind::Link(url) => Some(url.as_str()),
                    Kind::Folder(_) => None,
                },
            })?;
        }
        seq.end()
    }
}

impl Serialize for BookmarkTree {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut doc = serializer.serialize_struct("BookmarkTree", 3)?;
        doc.serialize_field("version", &VERSION)?;
        doc.serialize_field("next", &self.next)?;
        doc.serialize_field("nodes", &RowsOut(self))?;
        doc.end()
    }
}

#[derive(Deserialize)]
struct DocIn {
    version: u32,
    next: u64,
    nodes: Vec<RowIn>,
}

#[derive(Deserialize)]
struct RowIn {
    id: BookmarkId,
    #[serde(default)]
    parent: Option<BookmarkId>,
    title: String,
    #[serde(default)]
    url: Option<SiteUrl>,
}

impl<'de> Deserialize<'de> for BookmarkTree {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let doc = DocIn::deserialize(deserializer)?;
        BookmarkTree::from_rows(doc).map_err(D::Error::custom)
    }
}

impl BookmarkTree {
    fn from_rows(doc: DocIn) -> Result<BookmarkTree, String> {
        if doc.version != VERSION {
            return Err(format!("document version {}", doc.version));
        }
        if doc.nodes.len() > MAX_NODES {
            return Err(format!("{} nodes", doc.nodes.len()));
        }
        let mut tree = BookmarkTree {
            next: doc.next,
            items: BTreeMap::new(),
        };
        for row in doc.nodes {
            if row.id.0 == 0 || row.id.0 >= doc.next {
                return Err("an id is not below the counter".to_owned());
            }
            if tree.items.contains_key(&row.id) {
                return Err("an id is used twice".to_owned());
            }
            if row.title.chars().count() > MAX_TITLE_CHARS {
                return Err("a title is too long".to_owned());
            }
            let kind = match row.url {
                // The address as a bookmark keeps it: a web page, without credentials.
                Some(url) => match bookmark_url(&url) {
                    Ok(clean) if clean == url => Kind::Link(url),
                    _ => {
                        return Err(
                            "a link is not a web page kept as bookmarks keep them".to_owned()
                        );
                    }
                },
                None => Kind::Folder(Vec::new()),
            };
            match row.parent {
                None => {
                    // Only the root has no parent, and it comes first.
                    if row.id != Self::ROOT
                        || !tree.items.is_empty()
                        || !matches!(kind, Kind::Folder(_))
                    {
                        return Err("the first row is not the root".to_owned());
                    }
                }
                Some(parent) => {
                    // A parent comes before its children, so no row can be its own ancestor.
                    match tree.items.get(&parent).map(|i| &i.kind) {
                        Some(Kind::Folder(_)) => {}
                        _ => return Err("a node's parent is not a folder before it".to_owned()),
                    }
                    if tree.depth(parent).is_none_or(|d| d + 1 > MAX_DEPTH) {
                        return Err("nodes nest too deep".to_owned());
                    }
                    if let Some(Item {
                        kind: Kind::Folder(children),
                        ..
                    }) = tree.items.get_mut(&parent)
                    {
                        children.push(row.id);
                    }
                }
            }
            tree.items.insert(
                row.id,
                Item {
                    parent: row.parent,
                    title: row.title,
                    kind,
                },
            );
        }
        // The two folders every tree has are what they are called, whatever the document said.
        for (id, name) in [(Self::ROOT, "Bookmarks"), (Self::BAR, "Bar")] {
            if let Some(item) = tree.items.get_mut(&id) {
                item.title = name.to_owned();
            }
        }
        tree.validate()?;
        Ok(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bookmarks::{MAX_DEPTH, MAX_NODES, MAX_TITLE_CHARS, MAX_URL_BYTES};

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    const ROOT: BookmarkId = BookmarkTree::ROOT;
    const BAR: BookmarkId = BookmarkTree::BAR;

    fn link(t: &mut BookmarkTree, parent: BookmarkId, title: &str, page: &str) -> BookmarkId {
        t.add(parent, title, &url(page)).unwrap().id
    }

    fn folder(t: &mut BookmarkTree, parent: BookmarkId, title: &str) -> BookmarkId {
        t.new_folder(parent, title).unwrap()
    }

    #[test]
    fn a_new_tree_has_the_root_and_the_bar() {
        let t = BookmarkTree::new();
        assert!(t.is_empty());
        assert_eq!(t.len(), 2);
        assert_eq!(t.get(ROOT).map(|i| i.title.as_str()), Some("Bookmarks"));
        assert_eq!(t.get(BAR).map(|i| i.title.as_str()), Some("Bar"));
        assert_eq!(t.get(BAR).and_then(|i| i.parent), Some(ROOT));
        assert_eq!(t.children(ROOT), [BAR]);
        assert_eq!(t.depth(ROOT), Some(0));
        assert_eq!(t.depth(BAR), Some(1));
    }

    #[test]
    fn move_into_own_descendant_refused() {
        let mut t = BookmarkTree::new();
        let a = folder(&mut t, ROOT, "A");
        let b = folder(&mut t, a, "B");
        let c = folder(&mut t, b, "C");
        let before = t.clone();
        // Into itself, into a child, into a grandchild: a folder would be cut off from the root.
        for into in [a, b, c] {
            assert_eq!(
                t.move_to(a, into, None),
                Err(BookmarkError::IntoItself),
                "into {into:?}"
            );
        }
        assert_eq!(t, before, "a refused move changes nothing");
        // A sibling is fine, and so is the root.
        let d = folder(&mut t, ROOT, "D");
        assert_eq!(t.move_to(a, d, None), Ok(()));
        assert_eq!(t.get(a).and_then(|i| i.parent), Some(d));
        assert_eq!(t.depth(c), Some(4));
        assert_eq!(t.move_to(a, ROOT, Some(0)), Ok(()));
        assert_eq!(t.children(ROOT).first(), Some(&a));
    }

    #[test]
    fn moves_keep_the_tree_inside_its_depth_limit() {
        let mut t = BookmarkTree::new();
        // A chain down to the deepest folder allowed.
        let mut deepest = ROOT;
        for n in 1..MAX_DEPTH {
            deepest = folder(&mut t, deepest, &format!("level {n}"));
        }
        assert_eq!(t.depth(deepest), Some(MAX_DEPTH - 1));
        // One more folder fits (depth 32), a second does not.
        let last = folder(&mut t, deepest, "last");
        assert_eq!(t.depth(last), Some(MAX_DEPTH));
        assert_eq!(
            t.new_folder(last, "too deep"),
            Err(BookmarkError::TooDeep),
            "a folder past the limit"
        );
        assert_eq!(
            t.add(last, "too deep", &url("https://a.example/")),
            Err(BookmarkError::TooDeep)
        );
        // A folder with children does not fit under it either: its deepest node would.
        let loose = folder(&mut t, ROOT, "loose");
        folder(&mut t, loose, "inner");
        assert_eq!(t.move_to(loose, deepest, None), Err(BookmarkError::TooDeep));
        assert_eq!(t.get(loose).and_then(|i| i.parent), Some(ROOT));
    }

    #[test]
    fn duplicate_add_returns_existing() {
        let mut t = BookmarkTree::new();
        let first = t.add(ROOT, "A", &url("https://a.example/x")).unwrap();
        assert!(first.created);
        let len = t.len();
        // The same address in the same folder, even with another title: the same bookmark.
        let again = t
            .add(ROOT, "Another title", &url("https://a.example/x"))
            .unwrap();
        assert_eq!((again.id, again.created), (first.id, false));
        assert_eq!(t.len(), len);
        assert_eq!(t.get(first.id).map(|i| i.title.as_str()), Some("A"));
        // Another folder may hold it too.
        let other = t.add(BAR, "A", &url("https://a.example/x")).unwrap();
        assert!(other.created);
        assert_ne!(other.id, first.id);
        // Credentials are not part of what is kept, so they do not make a new page.
        let creds = t.add(ROOT, "A", &url("https://u:p@a.example/x")).unwrap();
        assert_eq!((creds.id, creds.created), (first.id, false));
    }

    #[test]
    fn only_web_pages_can_be_bookmarked() {
        let mut t = BookmarkTree::new();
        for bad in [
            "about:blank",
            "file:///etc/passwd",
            "emblem://history",
            "emblem://bookmarks",
        ] {
            assert_eq!(
                t.add(ROOT, "x", &url(bad)),
                Err(BookmarkError::BadUrl),
                "{bad}"
            );
        }
        // A longer address than a row may hold.
        let long = format!("https://a.example/{}", "p".repeat(MAX_URL_BYTES));
        assert_eq!(t.add(ROOT, "x", &url(&long)), Err(BookmarkError::BadUrl));
        let fits = format!("https://a.example/{}", "p".repeat(MAX_URL_BYTES - 30));
        assert!(t.add(ROOT, "x", &url(&fits)).is_ok());
        assert!(t.add(ROOT, "x", &url("http://plain.example/")).is_ok());
        // The password does not reach the disk.
        let id = link(&mut t, ROOT, "x", "https://user:secret@c.example/");
        let kept = t.get(id).unwrap();
        assert!(matches!(&kept.kind, Kind::Link(u) if u.as_str() == "https://c.example/"));
    }

    #[test]
    fn titles_are_clean_and_cut() {
        let mut t = BookmarkTree::new();
        let id = link(&mut t, ROOT, &"t".repeat(5_000), "https://a.example/");
        assert_eq!(t.get(id).unwrap().title.chars().count(), MAX_TITLE_CHARS);
        // Cut on a character, not a byte.
        let wide = link(&mut t, ROOT, &"\u{00e9}".repeat(400), "https://b.example/");
        assert_eq!(t.get(wide).unwrap().title.chars().count(), MAX_TITLE_CHARS);
        // Control characters and runs of blanks become one space; the ends are trimmed.
        let messy = link(&mut t, ROOT, "  a\n\tb\u{0}c   d  ", "https://c.example/");
        assert_eq!(t.get(messy).unwrap().title, "a b c d");
        // A link with no title is called by its address.
        let bare = link(&mut t, ROOT, "   ", "https://d.example/x");
        assert_eq!(t.get(bare).unwrap().title, "https://d.example/x");
        // A folder needs a name.
        assert_eq!(t.new_folder(ROOT, "  \n"), Err(BookmarkError::BadTitle));
        assert_eq!(t.rename(id, "  "), Ok(()));
        assert_eq!(t.get(id).unwrap().title, "https://a.example/");
        let f = folder(&mut t, ROOT, "F");
        assert_eq!(t.rename(f, ""), Err(BookmarkError::BadTitle));
        assert_eq!(t.rename(f, "Reading"), Ok(()));
        assert_eq!(t.get(f).unwrap().title, "Reading");
    }

    #[test]
    fn the_root_and_the_bar_cannot_be_changed() {
        let mut t = BookmarkTree::new();
        let f = folder(&mut t, ROOT, "F");
        for fixed in [ROOT, BAR] {
            assert_eq!(t.rename(fixed, "x"), Err(BookmarkError::Protected));
            assert_eq!(t.remove(fixed), Err(BookmarkError::Protected));
            assert_eq!(t.move_to(fixed, f, None), Err(BookmarkError::Protected));
        }
        assert_eq!(t.len(), 3);
    }

    #[test]
    fn unknown_and_misplaced_ids_are_refused() {
        let mut t = BookmarkTree::new();
        let page = link(&mut t, ROOT, "A", "https://a.example/");
        let ghost = BookmarkId(999);
        assert_eq!(t.rename(ghost, "x"), Err(BookmarkError::NotFound));
        assert_eq!(t.remove(ghost), Err(BookmarkError::NotFound));
        assert_eq!(t.move_to(ghost, ROOT, None), Err(BookmarkError::NotFound));
        assert_eq!(t.move_to(page, ghost, None), Err(BookmarkError::NotFound));
        assert_eq!(
            t.add(ghost, "x", &url("https://b.example/")),
            Err(BookmarkError::NotFound)
        );
        // A link holds nothing.
        assert_eq!(t.move_to(page, page, None), Err(BookmarkError::NotAFolder));
        assert_eq!(t.new_folder(page, "x"), Err(BookmarkError::NotAFolder));
        assert_eq!(
            t.add(page, "x", &url("https://b.example/")),
            Err(BookmarkError::NotAFolder)
        );
    }

    #[test]
    fn remove_takes_a_folder_with_what_is_in_it_and_ids_are_never_reused() {
        let mut t = BookmarkTree::new();
        let f = folder(&mut t, ROOT, "F");
        let inner = folder(&mut t, f, "G");
        let a = link(&mut t, f, "A", "https://a.example/");
        let b = link(&mut t, inner, "B", "https://b.example/");
        let keep = link(&mut t, ROOT, "K", "https://k.example/");
        assert_eq!(t.remove(f), Ok(4));
        for gone in [f, inner, a, b] {
            assert!(t.get(gone).is_none());
        }
        assert!(t.get(keep).is_some());
        assert_eq!(t.len(), 3);
        let fresh = link(&mut t, ROOT, "N", "https://n.example/");
        assert!(fresh > b, "{fresh:?} must not reuse an id");
        assert!(t.validate().is_ok());
    }

    #[test]
    fn move_puts_a_node_where_asked() {
        let mut t = BookmarkTree::new();
        let a = link(&mut t, ROOT, "A", "https://a.example/");
        let b = link(&mut t, ROOT, "B", "https://b.example/");
        let c = link(&mut t, ROOT, "C", "https://c.example/");
        assert_eq!(t.children(ROOT), [BAR, a, b, c]);
        // The place counts what is left once the node is out.
        assert_eq!(t.move_to(c, ROOT, Some(1)), Ok(()));
        assert_eq!(t.children(ROOT), [BAR, c, a, b]);
        assert_eq!(t.move_to(c, ROOT, Some(99)), Ok(()));
        assert_eq!(t.children(ROOT), [BAR, a, b, c]);
        assert_eq!(t.move_to(a, BAR, None), Ok(()));
        assert_eq!(t.children(BAR), [a]);
        assert_eq!(t.children(ROOT), [BAR, b, c]);
    }

    #[test]
    fn the_tree_holds_at_most_twenty_thousand_nodes() {
        let mut t = BookmarkTree::new();
        // Folders of about a hundred, so the check for a duplicate stays cheap.
        let (mut current, mut first) = (BAR, None);
        let mut n = 0_usize;
        while t.len() < MAX_NODES {
            if n.is_multiple_of(100) {
                current = t.new_folder(ROOT, &format!("folder {n}")).unwrap();
            } else {
                let page = url(&format!("https://a.example/{n}"));
                t.add(current, "x", &page).unwrap();
                first.get_or_insert((current, page));
            }
            n += 1;
        }
        assert_eq!(t.len(), MAX_NODES);
        assert_eq!(
            t.add(BAR, "x", &url("https://a.example/one-more")),
            Err(BookmarkError::Full)
        );
        assert_eq!(t.new_folder(ROOT, "one more"), Err(BookmarkError::Full));
        // A duplicate is not a new node, so it is still answered.
        let (folder, page) = first.unwrap();
        assert!(!t.add(folder, "x", &page).unwrap().created);
        assert!(t.validate().is_ok());
    }

    #[test]
    fn find_matches_titles_and_addresses_without_regard_to_case() {
        let mut t = BookmarkTree::new();
        let rust = link(
            &mut t,
            ROOT,
            "The Rust Book",
            "https://doc.rust-lang.org/book/",
        );
        let news = link(
            &mut t,
            BAR,
            "Daily news",
            "https://news.example/rust-weekly",
        );
        let other = link(&mut t, ROOT, "Cooking", "https://cook.example/");
        let reading = folder(&mut t, ROOT, "Rust reading");
        // Tree order: the Bar and what is in it come first.
        assert_eq!(t.find("RUST"), [news, rust, reading]);
        // Every word has to match, in the title or the address.
        assert_eq!(t.find("rust book"), [rust]);
        assert_eq!(t.find("weekly news"), [news]);
        assert_eq!(t.find("cook.example"), [other]);
        assert_eq!(t.find("zzz"), Vec::<BookmarkId>::new());
        // Nothing typed finds everything but the root, in tree order.
        assert_eq!(t.find("  "), [BAR, news, rust, other, reading]);
        // The Bar's title is "Bar": a search for it finds the folder.
        assert_eq!(t.find("bar"), [BAR]);
    }

    #[test]
    fn nodes_and_folders_walk_the_tree_in_order() {
        let mut t = BookmarkTree::new();
        let f = folder(&mut t, ROOT, "F");
        link(&mut t, f, "In F", "https://f.example/");
        link(&mut t, BAR, "On the bar", "https://bar.example/");
        link(&mut t, ROOT, "Top", "https://top.example/");
        let kinds: Vec<(String, bool)> = t
            .nodes(ROOT)
            .unwrap()
            .iter()
            .map(|n| match n {
                Node::Folder { title, .. } => (title.clone(), true),
                Node::Link { title, .. } => (title.clone(), false),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                ("Bar".to_owned(), true),
                ("F".to_owned(), true),
                ("Top".to_owned(), false)
            ]
        );
        assert!(t.nodes(BookmarkId(77)).is_none());
        let folders: Vec<(BookmarkId, usize, &str)> = t.folders();
        assert_eq!(
            folders,
            [(ROOT, 0, "Bookmarks"), (BAR, 1, "Bar"), (f, 1, "F")]
        );
        assert_eq!(t.links().count(), 3);
    }

    #[test]
    fn add_nodes_grafts_a_forest_and_skips_what_is_already_there() {
        let mut t = BookmarkTree::new();
        let here = link(&mut t, ROOT, "A", "https://a.example/");
        let forest = vec![
            Node::Link {
                title: "A again".to_owned(),
                url: url("https://a.example/"),
            },
            Node::Folder {
                title: "F".to_owned(),
                children: vec![
                    Node::Link {
                        title: "B".to_owned(),
                        url: url("https://b.example/"),
                    },
                    Node::Link {
                        title: "B twice".to_owned(),
                        url: url("https://b.example/"),
                    },
                ],
            },
            Node::Link {
                title: "no".to_owned(),
                url: url("file:///etc/passwd"),
            },
        ];
        let grafted = t.add_nodes(ROOT, &forest).unwrap();
        // The copy of A, the second B and the file link are skipped; the folder and B are new.
        assert_eq!((grafted.added, grafted.skipped), (2, 3));
        assert_eq!(t.len(), 2 + 1 + 2);
        assert_eq!(t.get(here).map(|i| i.title.as_str()), Some("A"));
        assert!(t.validate().is_ok());
        // Too many for what is left, or too deep: nothing is added.
        let before = t.clone();
        let mut nested = Node::Link {
            title: "x".to_owned(),
            url: url("https://x.example/"),
        };
        for _ in 0..MAX_DEPTH {
            nested = Node::Folder {
                title: "n".to_owned(),
                children: vec![nested],
            };
        }
        assert_eq!(t.add_nodes(ROOT, &[nested]), Err(BookmarkError::TooDeep));
        let many: Vec<Node> = (0..MAX_NODES)
            .map(|n| Node::Link {
                title: "x".to_owned(),
                url: url(&format!("https://many.example/{n}")),
            })
            .collect();
        assert_eq!(t.add_nodes(ROOT, &many), Err(BookmarkError::Full));
        assert_eq!(t, before);
    }

    #[test]
    fn the_document_round_trips_with_its_ids_and_counter() {
        let mut t = BookmarkTree::new();
        let f = folder(&mut t, ROOT, "F \u{201c}quoted\u{201d} \"x\"");
        let a = link(&mut t, f, "A", "https://a.example/?q=1&r=2#frag");
        let gone = link(&mut t, BAR, "Gone", "https://gone.example/");
        t.remove(gone).unwrap();
        let json = serde_json::to_vec(&t).unwrap();
        let back: BookmarkTree = serde_json::from_slice(&json).unwrap();
        assert_eq!(back, t);
        assert_eq!(back.get(a).map(|i| i.title.as_str()), Some("A"));
        // The counter was kept: the id of the removed bookmark is not handed out again.
        let mut back = back;
        let fresh = link(&mut back, ROOT, "N", "https://n.example/");
        assert!(fresh > gone);
        // A tree through `from_json` is the same read.
        assert_eq!(BookmarkTree::from_json(&json).unwrap(), t);
    }

    fn doc(nodes: &str, next: u64) -> Vec<u8> {
        format!(r#"{{"version":1,"next":{next},"nodes":[{nodes}]}}"#).into_bytes()
    }

    const ROOT_ROW: &str = r#"{"id":1,"title":"Bookmarks"}"#;
    const BAR_ROW: &str = r#"{"id":2,"parent":1,"title":"Bar"}"#;

    #[test]
    fn a_document_that_breaks_the_rules_is_unreadable() {
        let good = doc(&format!("{ROOT_ROW},{BAR_ROW}"), 3);
        assert!(BookmarkTree::from_json(&good).is_ok());
        let long_title = "t".repeat(MAX_TITLE_CHARS + 1);
        let long_row =
            format!(r#"{{"id":3,"parent":1,"title":"{long_title}","url":"https://a.example/"}}"#);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("not json", b"{ nope".to_vec()),
            (
                "a newer version",
                br#"{"version":2,"next":3,"nodes":[]}"#.to_vec(),
            ),
            ("no root", doc(BAR_ROW, 3)),
            ("no bar", doc(ROOT_ROW, 3)),
            (
                "the bar is a link",
                doc(
                    &format!(
                        r#"{ROOT_ROW},{{"id":2,"parent":1,"title":"Bar","url":"https://a.example/"}}"#
                    ),
                    3,
                ),
            ),
            (
                "a repeated id",
                doc(
                    &format!(r#"{ROOT_ROW},{BAR_ROW},{{"id":2,"parent":1,"title":"x"}}"#),
                    9,
                ),
            ),
            (
                "a parent that comes later (a cycle in the making)",
                doc(
                    &format!(
                        r#"{ROOT_ROW},{BAR_ROW},{{"id":3,"parent":4,"title":"x"}},{{"id":4,"parent":3,"title":"y"}}"#
                    ),
                    9,
                ),
            ),
            (
                "a link as a parent",
                doc(
                    &format!(
                        r#"{ROOT_ROW},{BAR_ROW},{{"id":3,"parent":1,"title":"a","url":"https://a.example/"}},{{"id":4,"parent":3,"title":"y"}}"#
                    ),
                    9,
                ),
            ),
            (
                "a counter behind an id",
                doc(
                    &format!(r#"{ROOT_ROW},{BAR_ROW},{{"id":9,"parent":1,"title":"x"}}"#),
                    5,
                ),
            ),
            (
                "a javascript link",
                doc(
                    &format!(
                        r#"{ROOT_ROW},{BAR_ROW},{{"id":3,"parent":1,"title":"x","url":"javascript:alert(1)"}}"#
                    ),
                    9,
                ),
            ),
            (
                "a file link",
                doc(
                    &format!(
                        r#"{ROOT_ROW},{BAR_ROW},{{"id":3,"parent":1,"title":"x","url":"file:///etc/passwd"}}"#
                    ),
                    9,
                ),
            ),
            (
                "a title over the limit",
                doc(&format!("{ROOT_ROW},{BAR_ROW},{long_row}"), 9),
            ),
        ];
        for (what, bytes) in cases {
            assert!(BookmarkTree::from_json(&bytes).is_err(), "{what}");
        }
        // Past the node cap, and past the depth limit.
        let mut rows = vec![ROOT_ROW.to_owned(), BAR_ROW.to_owned()];
        for n in 3..=(MAX_NODES + 1) {
            rows.push(format!(r#"{{"id":{n},"parent":1,"title":"x"}}"#));
        }
        assert!(BookmarkTree::from_json(&doc(&rows.join(","), 30_000)).is_err());
        let mut rows = vec![ROOT_ROW.to_owned(), BAR_ROW.to_owned()];
        for n in 3..=(MAX_DEPTH + 3) {
            rows.push(format!(r#"{{"id":{n},"parent":{},"title":"x"}}"#, n - 1));
        }
        assert!(BookmarkTree::from_json(&doc(&rows.join(","), 100)).is_err());
    }

    #[test]
    fn the_encoded_size_is_counted_without_building_the_text() {
        let mut t = BookmarkTree::new();
        link(&mut t, ROOT, "A \"quoted\" title", "https://a.example/x");
        let bytes = serde_json::to_vec(&t).unwrap();
        assert_eq!(t.encoded_len(), bytes.len());
        assert!(t.encoded_len() < crate::bookmarks::MAX_DOC_BYTES);
    }

    #[test]
    fn every_operation_leaves_a_tree_that_passes_its_own_check() {
        // A scripted mix of what the commands do, checked after each step.
        let mut t = BookmarkTree::new();
        let mut folders = vec![ROOT, BAR];
        let mut nodes: Vec<BookmarkId> = Vec::new();
        for step in 0..300_u64 {
            let pick = |v: &Vec<BookmarkId>, k: u64| {
                v.get(usize::try_from(k).unwrap() % v.len().max(1)).copied()
            };
            match step % 5 {
                0 => {
                    if let Some(p) = pick(&folders, step * 7 + 1)
                        && let Ok(id) = t.new_folder(p, &format!("f{step}"))
                    {
                        folders.push(id);
                        nodes.push(id);
                    }
                }
                1 | 2 => {
                    if let Some(p) = pick(&folders, step * 3 + 2)
                        && let Ok(a) =
                            t.add(p, "t", &url(&format!("https://h{}.example/", step % 40)))
                    {
                        nodes.push(a.id);
                    }
                }
                3 => {
                    if let (Some(n), Some(p)) =
                        (pick(&nodes, step * 5), pick(&folders, step * 11 + 3))
                    {
                        let _ = t.move_to(n, p, Some(usize::try_from(step % 4).unwrap()));
                    }
                }
                _ => {
                    if let Some(n) = pick(&nodes, step * 13 + 4)
                        && t.remove(n).is_ok()
                    {
                        nodes.retain(|x| t.get(*x).is_some());
                        folders.retain(|x| t.get(*x).is_some());
                    }
                }
            }
            assert_eq!(t.validate(), Ok(()), "step {step}");
        }
        let json = serde_json::to_vec(&t).unwrap();
        assert_eq!(BookmarkTree::from_json(&json).unwrap(), t);
    }
}
