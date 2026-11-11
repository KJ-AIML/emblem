//! The page's HTML as a tree, in an arena.
//!
//! `html5ever` (the HTML5 parser of Servo) builds the tree through `Sink`, which keeps only what
//! reading mode looks at and bounds what the page can make of it:
//! - **attributes** are kept only where reading mode reads them: a per-tag allowlist with a cap on
//!   each value (`attr_cap`: `class`, `id`, `style` 256 characters, `src` 2,048 on an `img`, `alt`
//!   and a `meta`'s `content` 512, ...), and at most `MAX_ATTR_BYTES` of them in all (counted in
//!   `Dom::attr_bytes`; past it elements get none). `html5ever` re-creates an unclosed formatting
//!   element, attributes and all, for every block after it, so a page's size does not bound what
//!   the sink is asked to keep: the allowlist and the budget do. Every other attribute (event
//!   handlers, `href`, `srcset`, `data-*`) is gone when the element is made, so nothing downstream
//!   can pass one on, and a namespaced one (`xlink:role`) is not the HTML attribute of that name;
//! - **depth.** A node whose parent is `MAX_DEPTH` deep is not linked into the tree, and once
//!   `MAX_REFUSED` of them were refused the parse stops after the chunk it is in (the parser's own
//!   stack of open elements, and the checks it makes against it, grow with the nesting: a page
//!   nested 100,000 deep would take minutes);
//! - **size.** The parse stops once there are `MAX_NODES` nodes.
//!
//! The input is fed in chunks of `CHUNK_BYTES`, which is what lets the parse stop early: for the node
//! caps above, and for the caller's time (`Budget`, asked before every chunk but the first). Nothing
//! is recursive: the arena holds indices, so a deep tree has no deep drop and no deep walk.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{Attribute, LocalName, Namespace, ParseOpts, QualName, parse_document};

use super::{Budget, MAX_ATTR_BYTES, MAX_DEPTH, MAX_NODES};

/// The parse is fed this many bytes at a time (cut at a character boundary).
const CHUNK_BYTES: usize = 4 * 1024;

/// What a kept attribute costs beyond its value, in `Dom::attr_bytes`: its slot (`Attr` and the
/// `String`'s header), so even a value-less `hidden` is counted.
const ATTR_OVERHEAD: usize = 32;

/// How many nodes may be refused for being too deep before the parse stops.
const MAX_REFUSED: usize = 256;

/// No parent.
pub(super) const NONE: usize = usize::MAX;

/// The root node (the document).
pub(super) const ROOT: usize = 0;

/// The attributes reading mode looks at; every other one is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Attr {
    Id,
    Class,
    Rel,
    Name,
    Property,
    Content,
    Src,
    DataSrc,
    Alt,
    Hidden,
    Style,
    AriaHidden,
    ItemProp,
    Role,
}

/// The most characters of the value of `attr` that an element named `tag` keeps; `None` when it
/// keeps none (reading mode does not read it there). A `hidden` is kept for its presence only.
fn attr_cap(tag: &str, attr: Attr) -> Option<usize> {
    Some(match (attr, tag) {
        (Attr::Id | Attr::Class | Attr::Style, _) => 256,
        (Attr::Hidden, _) => 0,
        (Attr::AriaHidden, _) => 8,
        (Attr::Role, _) => 64,
        (Attr::ItemProp, _) => 32,
        (Attr::Rel, "a") => 64,
        (Attr::Src | Attr::DataSrc, "img") => 2_048,
        (Attr::Alt, "img") => 512,
        (Attr::Name | Attr::Property, "meta") => 64,
        (Attr::Content, "meta") => 512,
        _ => return None,
    })
}

impl Attr {
    fn named(name: &str) -> Option<Attr> {
        Some(match name {
            "id" => Attr::Id,
            "class" => Attr::Class,
            "rel" => Attr::Rel,
            "name" => Attr::Name,
            "property" => Attr::Property,
            "content" => Attr::Content,
            "src" => Attr::Src,
            "data-src" => Attr::DataSrc,
            "alt" => Attr::Alt,
            "hidden" => Attr::Hidden,
            "style" => Attr::Style,
            "aria-hidden" => Attr::AriaHidden,
            "itemprop" => Attr::ItemProp,
            "role" => Attr::Role,
            _ => return None,
        })
    }
}

/// An element: its name (lower case, as the parser makes it) and the attributes that are kept.
#[derive(Debug)]
pub(super) struct Element {
    /// The local name, an atom (`p`, `div`, ...).
    pub name: LocalName,
    /// In the HTML namespace (not SVG or MathML, whose `title` and `a` are not HTML's).
    pub html: bool,
    pub attrs: Vec<(Attr, String)>,
    /// The `template`'s contents (a node nothing links to), made with the element.
    contents: usize,
}

impl Element {
    /// The local name as text.
    pub fn tag(&self) -> &str {
        &self.name
    }

    /// The value of `attr`, if the element has it.
    pub fn attr(&self, attr: Attr) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(a, _)| *a == attr)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug)]
pub(super) enum Kind {
    Document,
    Element(Element),
    Text(String),
    /// A comment, a processing instruction: made, never linked.
    Skip,
}

#[derive(Debug)]
pub(super) struct Node {
    pub kind: Kind,
    pub parent: usize,
    pub children: Vec<usize>,
    depth: usize,
}

/// The parsed page.
#[derive(Debug)]
pub(super) struct Dom {
    pub nodes: Vec<Node>,
    /// The parse was cut short: `MAX_NODES` reached, or the page nests deeper than `MAX_DEPTH` for
    /// `MAX_REFUSED` nodes.
    pub cut: bool,
    /// How many nodes were not linked for being deeper than `MAX_DEPTH`.
    refused: usize,
    /// The attribute text kept so far, in bytes (values and `ATTR_OVERHEAD` for each): at most
    /// `MAX_ATTR_BYTES` (plus the last one counted). Conservative: what `keep_attrs` counted for
    /// `add_attrs_if_missing` stays counted when the element already had that attribute and the
    /// value is dropped, so it can be more than the elements hold, never less.
    attr_bytes: usize,
}

impl Default for Dom {
    fn default() -> Dom {
        Dom {
            nodes: vec![Node {
                kind: Kind::Document,
                parent: NONE,
                children: Vec::new(),
                depth: 0,
            }],
            cut: false,
            refused: 0,
            attr_bytes: 0,
        }
    }
}

impl Dom {
    /// The attribute text the elements hold, in bytes, as counted (`MAX_ATTR_BYTES` at most).
    #[cfg(test)]
    pub fn attr_bytes(&self) -> usize {
        self.attr_bytes
    }

    /// The attributes of an element named `tag` that are kept, from the `attrs` the parser made it
    /// with: the ones `attr_cap` allows, no namespaced one, each value cut, and none at all once
    /// `MAX_ATTR_BYTES` are kept. What is kept is counted.
    fn keep_attrs(&mut self, tag: &str, attrs: &[Attribute]) -> Vec<(Attr, String)> {
        let mut kept = Vec::new();
        for a in attrs {
            if self.attr_bytes >= MAX_ATTR_BYTES {
                break;
            }
            // Only an attribute with no namespace: `xlink:role` is not `role`.
            if !a.name.ns.is_empty() {
                continue;
            }
            let Some(attr) = Attr::named(&a.name.local) else {
                continue;
            };
            let Some(cap) = attr_cap(tag, attr) else {
                continue;
            };
            let value: String = a.value.chars().take(cap).collect();
            self.attr_bytes += value.len() + ATTR_OVERHEAD;
            kept.push((attr, value));
        }
        kept
    }

    /// A node was refused for being too deep.
    fn refuse(&mut self) {
        self.refused += 1;
        if self.refused >= MAX_REFUSED {
            self.cut = true;
        }
    }

    pub fn get(&self, id: usize) -> Option<&Node> {
        self.nodes.get(id)
    }

    /// The element `id` is, if it is one.
    pub fn element(&self, id: usize) -> Option<&Element> {
        match &self.get(id)?.kind {
            Kind::Element(e) => Some(e),
            _ => None,
        }
    }

    /// The parent of `id`, if it has one.
    pub fn parent(&self, id: usize) -> Option<usize> {
        self.get(id).map(|n| n.parent).filter(|p| *p != NONE)
    }

    fn make(&mut self, kind: Kind) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node {
            kind,
            parent: NONE,
            children: Vec::new(),
            depth: 0,
        });
        if self.nodes.len() >= MAX_NODES {
            self.cut = true;
        }
        id
    }

    fn depth_of(&self, id: usize) -> usize {
        self.get(id).map_or(MAX_DEPTH, |n| n.depth)
    }

    /// Links `child` as the last child of `parent`, unless `parent` is already as deep as the
    /// parse nests.
    fn link(&mut self, parent: usize, child: usize) {
        let depth = self.depth_of(parent);
        if depth >= MAX_DEPTH || parent == child {
            self.refuse();
            if let Some(n) = self.nodes.get_mut(child) {
                // Whatever is made under it is not linked either.
                n.depth = MAX_DEPTH;
            }
            return;
        }
        if let Some(n) = self.nodes.get_mut(child) {
            n.parent = parent;
            n.depth = depth + 1;
        }
        if let Some(p) = self.nodes.get_mut(parent) {
            p.children.push(child);
        }
    }

    /// Takes `id` out of its parent's children.
    fn unlink(&mut self, id: usize) {
        let parent = self.get(id).map_or(NONE, |n| n.parent);
        if let Some(p) = self.nodes.get_mut(parent)
            && let Some(at) = p.children.iter().rposition(|c| *c == id)
        {
            p.children.remove(at);
        }
        if let Some(n) = self.nodes.get_mut(id) {
            n.parent = NONE;
        }
    }

    fn is_text(&self, id: usize) -> bool {
        matches!(self.get(id).map(|n| &n.kind), Some(Kind::Text(_)))
    }

    /// Appends `text` to the last child of `parent` when that is text, else as a new text node.
    fn append_text(&mut self, parent: usize, text: &str) {
        let last = self
            .get(parent)
            .and_then(|p| p.children.last().copied())
            .filter(|c| self.is_text(*c));
        if let Some(last) = last {
            if let Some(Node {
                kind: Kind::Text(t),
                ..
            }) = self.nodes.get_mut(last)
            {
                t.push_str(text);
            }
            return;
        }
        if self.depth_of(parent) >= MAX_DEPTH {
            self.refuse();
            return;
        }
        let id = self.make(Kind::Text(text.to_owned()));
        self.link(parent, id);
    }

    /// Inserts the text `text` just before `sibling` (merging with a text node there).
    fn insert_text_before(&mut self, sibling: usize, text: &str) {
        let parent = self.get(sibling).map_or(NONE, |n| n.parent);
        let Some(at) = self
            .get(parent)
            .and_then(|p| p.children.iter().rposition(|c| *c == sibling))
        else {
            return;
        };
        let before = at.checked_sub(1).and_then(|i| {
            self.get(parent)
                .and_then(|p| p.children.get(i).copied())
                .filter(|c| self.is_text(*c))
        });
        if let Some(prev) = before {
            if let Some(Node {
                kind: Kind::Text(t),
                ..
            }) = self.nodes.get_mut(prev)
            {
                t.push_str(text);
            }
            return;
        }
        if self.depth_of(parent) >= MAX_DEPTH {
            self.refuse();
            return;
        }
        let id = self.make(Kind::Text(text.to_owned()));
        let depth = self.depth_of(parent) + 1;
        if let Some(n) = self.nodes.get_mut(id) {
            n.parent = parent;
            n.depth = depth;
        }
        if let Some(p) = self.nodes.get_mut(parent) {
            p.children.insert(at, id);
        }
    }

    /// Inserts `child` (a node with no parent, or one taken out of its own) just before `sibling`.
    fn insert_before(&mut self, sibling: usize, child: usize) {
        self.unlink(child);
        let parent = self.get(sibling).map_or(NONE, |n| n.parent);
        let depth = self.depth_of(parent);
        if depth >= MAX_DEPTH || parent == NONE {
            if parent != NONE {
                self.refuse();
            }
            return;
        }
        let at = self
            .get(parent)
            .and_then(|p| p.children.iter().rposition(|c| *c == sibling));
        if let Some(n) = self.nodes.get_mut(child) {
            n.parent = parent;
            n.depth = depth + 1;
        }
        if let Some(p) = self.nodes.get_mut(parent) {
            match at {
                Some(at) => p.children.insert(at, child),
                None => p.children.push(child),
            }
        }
    }
}

/// An element's name for the tree builder: the atoms are cheap to copy.
#[derive(Debug)]
pub(super) struct Name {
    ns: Namespace,
    local: LocalName,
}

impl ElemName for Name {
    fn ns(&self) -> &Namespace {
        &self.ns
    }

    fn local_name(&self) -> &LocalName {
        &self.local
    }
}

/// The `TreeSink`: the arena behind a `RefCell`, shared with `parse` so the tree outlives the
/// parser (which can be dropped half way).
struct Sink(Rc<RefCell<Dom>>);

const XHTML: &str = "http://www.w3.org/1999/xhtml";

impl TreeSink for Sink {
    type Handle = usize;
    type Output = ();
    type ElemName<'a> = Name;

    fn finish(self) {}

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> usize {
        ROOT
    }

    /// Fidelity limit (Task 12, kept): every element that is not HTML answers the empty namespace,
    /// not SVG's or MathML's, so the parser's integration points (`foreignObject`, `annotation-xml`,
    /// `mi`) are not seen and such content parses unlike in a browser. Reading mode keeps HTML
    /// only, and every text is escaped when written (`render`), so it costs fidelity, not safety.
    fn elem_name<'a>(&'a self, target: &'a usize) -> Name {
        let dom = self.0.borrow();
        match dom.element(*target) {
            Some(e) => Name {
                ns: Namespace::from(if e.html { XHTML } else { "" }),
                local: e.name.clone(),
            },
            None => Name {
                ns: Namespace::from(""),
                local: LocalName::from(""),
            },
        }
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> usize {
        let mut dom = self.0.borrow_mut();
        let contents = if flags.template {
            dom.make(Kind::Document)
        } else {
            NONE
        };
        let attrs = dom.keep_attrs(&name.local, &attrs);
        dom.make(Kind::Element(Element {
            html: &*name.ns == XHTML,
            name: name.local,
            attrs,
            contents,
        }))
    }

    fn create_comment(&self, _text: StrTendril) -> usize {
        self.0.borrow_mut().make(Kind::Skip)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> usize {
        self.0.borrow_mut().make(Kind::Skip)
    }

    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        let mut dom = self.0.borrow_mut();
        match child {
            NodeOrText::AppendText(text) => dom.append_text(*parent, &text),
            NodeOrText::AppendNode(node) => {
                if !matches!(dom.get(node).map(|n| &n.kind), Some(Kind::Skip)) {
                    dom.link(*parent, node);
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &usize,
        prev_element: &usize,
        child: NodeOrText<usize>,
    ) {
        let has_parent = self.0.borrow().parent(*element).is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public: StrTendril,
        _system: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &usize) -> usize {
        let dom = self.0.borrow();
        dom.element(*target).map_or(ROOT, |e| e.contents)
    }

    fn same_node(&self, x: &usize, y: &usize) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &usize, new_node: NodeOrText<usize>) {
        let mut dom = self.0.borrow_mut();
        match new_node {
            NodeOrText::AppendText(text) => dom.insert_text_before(*sibling, &text),
            NodeOrText::AppendNode(node) => {
                if !matches!(dom.get(node).map(|n| &n.kind), Some(Kind::Skip)) {
                    dom.insert_before(*sibling, node);
                }
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &usize, attrs: Vec<Attribute>) {
        let mut dom = self.0.borrow_mut();
        let Some(tag) = dom.element(*target).map(|e| e.name.clone()) else {
            return;
        };
        let kept = dom.keep_attrs(&tag, &attrs);
        if let Some(Node {
            kind: Kind::Element(e),
            ..
        }) = dom.nodes.get_mut(*target)
        {
            for (attr, value) in kept {
                if e.attr(attr).is_none() {
                    e.attrs.push((attr, value));
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &usize) {
        self.0.borrow_mut().unlink(*target);
    }

    fn reparent_children(&self, node: &usize, new_parent: &usize) {
        let mut dom = self.0.borrow_mut();
        let moved = dom
            .nodes
            .get_mut(*node)
            .map(|n| std::mem::take(&mut n.children))
            .unwrap_or_default();
        let depth = dom.depth_of(*new_parent);
        if depth >= MAX_DEPTH {
            dom.refuse();
            return;
        }
        for child in &moved {
            if let Some(c) = dom.nodes.get_mut(*child) {
                c.parent = *new_parent;
                c.depth = depth + 1;
            }
        }
        if let Some(p) = dom.nodes.get_mut(*new_parent) {
            p.children.extend(moved);
        }
    }
}

/// The index of the end of the chunk that starts `text`: at most `CHUNK_BYTES` on, at a character
/// boundary.
fn chunk_end(text: &str) -> usize {
    let mut end = text.len().min(CHUNK_BYTES);
    while !text.is_char_boundary(end) {
        end += 1;
    }
    end
}

/// Parses `html`. The tree is whatever was read before the parse was cut (`Dom::cut`): by its own
/// caps, or because `budget` is spent. The budget is asked before every chunk but the first, so the
/// first chunk is always read, whatever the time.
pub(super) fn parse(html: &str, budget: &dyn Budget) -> Dom {
    let shared = Rc::new(RefCell::new(Dom::default()));
    let mut parser = parse_document(Sink(Rc::clone(&shared)), ParseOpts::default());
    let mut rest = html;
    let mut first = true;
    while !rest.is_empty() {
        if !first && budget.spent() {
            shared.borrow_mut().cut = true;
            break;
        }
        first = false;
        let end = chunk_end(rest);
        let (chunk, tail) = (
            rest.get(..end).unwrap_or(rest),
            rest.get(end..).unwrap_or(""),
        );
        parser.process(StrTendril::from_slice(chunk));
        rest = tail;
        if shared.borrow().cut {
            break;
        }
    }
    if rest.is_empty() && !shared.borrow().cut {
        parser.finish();
    } else {
        // Dropped, not finished: what is left of a page this deep, this big or this slow is not
        // read.
        drop(parser);
    }
    std::mem::take(&mut *shared.borrow_mut())
}

#[cfg(test)]
mod tests {
    use super::super::Unlimited;
    use super::super::testing::After;
    use super::*;

    /// `parse` with no time limit: the caps are what these tests are about.
    fn parse(html: &str) -> Dom {
        super::parse(html, &Unlimited)
    }

    fn element<'a>(dom: &'a Dom, tag: &str) -> &'a Element {
        dom.nodes
            .iter()
            .find_map(|n| match &n.kind {
                Kind::Element(e) if e.tag() == tag => Some(e),
                _ => None,
            })
            .unwrap()
    }

    fn names(e: &Element) -> Vec<Attr> {
        e.attrs.iter().map(|(a, _)| *a).collect()
    }

    fn tags_of(dom: &Dom, id: usize) -> Vec<String> {
        dom.get(id)
            .map(|n| {
                n.children
                    .iter()
                    .filter_map(|c| dom.element(*c).map(|e| e.tag().to_owned()))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_page_is_a_tree_the_html5_way() {
        // Missing html, head, body and a closing p: the parser supplies them.
        let dom = parse("<title>t</title><p>one<p>two");
        assert_eq!(tags_of(&dom, ROOT), ["html"]);
        let html = dom.get(ROOT).unwrap().children[0];
        assert_eq!(tags_of(&dom, html), ["head", "body"]);
        let body = dom.get(html).unwrap().children[1];
        assert_eq!(tags_of(&dom, body), ["p", "p"]);
        assert!(!dom.cut);
    }

    #[test]
    fn only_the_attributes_reading_mode_reads_are_kept() {
        let dom = parse(
            "<div id=a class='b c' onclick='x()' href=/h data-x=1 srcset='s 2x' title=t></div>",
        );
        let div = dom
            .nodes
            .iter()
            .find_map(|n| match &n.kind {
                Kind::Element(e) if e.tag() == "div" => Some(e),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            div.attrs,
            [(Attr::Id, "a".to_owned()), (Attr::Class, "b c".to_owned())]
        );
    }

    #[test]
    fn an_attribute_value_is_cut_to_its_tags_cap() {
        let big = "x".repeat(10_000);
        let dom = parse(&format!(
            "<p class=\"{big}\" id=\"{big}\" style=\"{big}\" role=\"{big}\" itemprop=\"{big}\" aria-hidden=\"{big}\">\
             <img src=\"{big}\" data-src=\"{big}\" alt=\"{big}\" id=\"{big}\">\
             <meta name=\"{big}\" property=\"{big}\" content=\"{big}\"><a rel=\"{big}\">"
        ));
        let len = |e: &Element, a| e.attr(a).map(|v| v.chars().count());
        let p = element(&dom, "p");
        assert_eq!(
            [
                Attr::Class,
                Attr::Id,
                Attr::Style,
                Attr::Role,
                Attr::ItemProp,
                Attr::AriaHidden
            ]
            .map(|a| len(p, a)),
            [Some(256), Some(256), Some(256), Some(64), Some(32), Some(8)]
        );
        let img = element(&dom, "img");
        assert_eq!(
            [Attr::Src, Attr::DataSrc, Attr::Alt, Attr::Id].map(|a| len(img, a)),
            [Some(2_048), Some(2_048), Some(512), Some(256)]
        );
        let meta = element(&dom, "meta");
        assert_eq!(
            [Attr::Name, Attr::Property, Attr::Content].map(|a| len(meta, a)),
            [Some(64), Some(64), Some(512)]
        );
        assert_eq!(len(element(&dom, "a"), Attr::Rel), Some(64));
    }

    #[test]
    fn an_attribute_is_kept_only_on_the_tags_that_need_it() {
        // `src`, `alt`, `content`, `name`, `property`, `rel` and `data-src` are read on an `img`, a
        // `meta` or an `a` and nowhere else; the rest of this list is read on any element.
        let dom = parse(
            "<div src=a alt=b content=c name=d property=e rel=f data-src=g type=h \
             id=i class=j style=k role=l itemprop=m aria-hidden=true hidden>",
        );
        assert_eq!(
            names(element(&dom, "div")),
            [
                Attr::Id,
                Attr::Class,
                Attr::Style,
                Attr::Role,
                Attr::ItemProp,
                Attr::AriaHidden,
                Attr::Hidden
            ]
        );
        let dom = parse("<img src=a alt=b content=c name=d rel=e>");
        assert_eq!(names(element(&dom, "img")), [Attr::Src, Attr::Alt]);
        let dom = parse("<meta name=a property=b content=c src=d alt=e>");
        assert_eq!(
            names(element(&dom, "meta")),
            [Attr::Name, Attr::Property, Attr::Content]
        );
        let dom = parse("<a rel=author src=x name=y>");
        assert_eq!(names(element(&dom, "a")), [Attr::Rel]);
        // A `hidden` is kept for being there.
        let dom = parse("<p hidden=\"a very long value that is not kept\">");
        assert_eq!(element(&dom, "p").attr(Attr::Hidden), Some(""));
    }

    #[test]
    fn a_namespaced_attribute_is_not_the_html_one_of_that_name() {
        // `xlink:role` is in the XLink namespace; the `role` that hides landmarks is HTML's.
        let dom = parse("<svg><a xlink:role=\"navigation\" role=\"img\"></a></svg>");
        let a = element(&dom, "a");
        assert_eq!(a.attr(Attr::Role), Some("img"));
        assert_eq!(a.attrs.len(), 1);
    }

    /// The reviewer's repro: an unclosed `<b>` with fifteen 2,048-character attributes, then the same
    /// block over and over. `html5ever` makes the `b` again inside every block, with its attributes,
    /// and used to have them copied for each: about 30 KB a block.
    fn recon_shape(blocks: usize) -> String {
        let big = "x".repeat(2_048);
        let attrs = format!(
            "id=\"{big}\" class=\"{big}\" rel=\"{big}\" name=\"{big}\" property=\"{big}\" \
             content=\"{big}\" src=\"{big}\" data-src=\"{big}\" alt=\"{big}\" style=\"{big}\" \
             role=\"{big}\" type=\"{big}\" itemprop=\"{big}\" aria-hidden=\"{big}\" hidden=\"{big}\""
        );
        let mut page = format!("<html><body><article><p><b {attrs}>x</p>");
        page.push_str(&"<p>x</p>".repeat(blocks));
        page
    }

    /// What the elements of `dom` hold, counted from the elements themselves.
    fn held(dom: &Dom) -> usize {
        dom.nodes
            .iter()
            .filter_map(|n| match &n.kind {
                Kind::Element(e) => Some(e),
                _ => None,
            })
            .flat_map(|e| e.attrs.iter())
            .map(|(_, v)| v.len() + ATTR_OVERHEAD)
            .sum()
    }

    #[test]
    fn attribute_text_is_bounded_by_the_allowlist_and_then_by_the_budget() {
        // 40,000 blocks used to hold 1.27 GB. Each `b` now keeps about 0.9 KB (the allowlist), and
        // the budget stops the keeping at `MAX_ATTR_BYTES`: the count is what is tested, not the
        // process's memory.
        let dom = parse(&recon_shape(40_000));
        let counted = dom.attr_bytes();
        assert!(counted <= MAX_ATTR_BYTES + 1_024, "{counted}");
        assert!(
            counted >= MAX_ATTR_BYTES,
            "the budget was reached, so the test is a real one: {counted}"
        );
        // What was counted is what the elements hold.
        assert_eq!(held(&dom), counted);
        // The first `b` has its (cut) attributes; the elements made after the budget ran out have none.
        let b = element(&dom, "b");
        assert_eq!(b.attr(Attr::Id).map(str::len), Some(256));
        let bare = dom
            .nodes
            .iter()
            .rev()
            .find_map(|n| match &n.kind {
                Kind::Element(e) if e.tag() == "b" => Some(e),
                _ => None,
            })
            .unwrap();
        assert!(bare.attrs.is_empty());
        // And a smaller page of the same shape is kept whole, under the budget.
        let small = parse(&recon_shape(100));
        assert!(small.attr_bytes() < MAX_ATTR_BYTES);
        assert_eq!(held(&small), small.attr_bytes());
        assert!(element(&small, "b").attr(Attr::Id).is_some());
    }

    #[test]
    fn a_spent_budget_stops_the_parse_after_its_first_chunk() {
        let page = "<p>x</p>".repeat(100_000);
        // Not spent for two questions: three chunks are read (the first is read without asking).
        let dom = super::parse(&page, &After::new(2));
        assert!(dom.cut);
        let per_chunk = 2 * CHUNK_BYTES / "<p>x</p>".len();
        assert!(
            dom.nodes.len() > 2 * per_chunk && dom.nodes.len() <= 4 * per_chunk,
            "{} nodes, {per_chunk} a chunk",
            dom.nodes.len()
        );
        // Spent from the start: the first chunk is still read.
        let dom = super::parse(&page, &After::new(0));
        assert!(dom.cut);
        assert!(dom.nodes.len() > per_chunk / 2 && dom.nodes.len() <= 2 * per_chunk);
        // A page that is one chunk is never asked about, and is whole.
        let small = super::parse("<p>one chunk</p>", &After::new(0));
        assert!(!small.cut);
    }

    #[test]
    fn comments_and_doctype_are_not_in_the_tree() {
        let dom = parse("<!doctype html><!-- c --><p>a<!-- d -->b</p>");
        assert!(
            dom.nodes
                .iter()
                .all(|n| !matches!(n.kind, Kind::Skip) || n.parent == NONE)
        );
        let texts: Vec<&str> = dom
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                Kind::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        // The two halves of the text around the comment are one text node.
        assert_eq!(texts, ["ab"]);
    }

    #[test]
    fn nesting_past_the_cap_is_cut_and_stops_the_parse() {
        let deep = "<div>".repeat(100_000);
        let dom = parse(&deep);
        assert!(dom.cut);
        // At most the cap's worth of nodes are linked, however deep the page goes.
        let linked = dom.nodes.iter().filter(|n| n.parent != NONE).count();
        assert!(linked <= MAX_DEPTH + 8, "{linked}");
        // And the parse stopped soon after: not 100,000 nodes made, but about a chunk's worth.
        assert!(dom.nodes.len() < 10_000, "{}", dom.nodes.len());
    }

    #[test]
    fn a_page_of_a_million_elements_is_cut_at_the_node_cap() {
        let flat = "<p>x</p>".repeat(250_000);
        let dom = parse(&flat);
        assert!(dom.cut);
        assert!(dom.nodes.len() < MAX_NODES + 2_000, "{}", dom.nodes.len());
    }

    #[test]
    fn a_chunk_boundary_never_splits_a_character() {
        // A multi-byte character sits across every chunk boundary.
        let text = "é".repeat(CHUNK_BYTES);
        let dom = parse(&format!("<p>{text}</p>"));
        let got: String = dom
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                Kind::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(got, text);
    }

    #[test]
    fn a_template_has_contents_that_are_not_in_the_page() {
        let dom = parse("<template><p>inside</p></template><p>outside</p>");
        let texts: Vec<&str> = dom
            .nodes
            .iter()
            .filter(|n| n.parent != NONE)
            .filter_map(|n| match &n.kind {
                Kind::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"outside"));
    }
}
