//! `extract`: the article of a page, by "most prose, fewest links" (inv #13).
//!
//! 1. **Flatten.** One walk of the tree (`flatten`) turns the page into a list of leaves in
//!    reading order: runs of text as the paragraph, heading, quote, list item or preformatted text
//!    they are in, images, and the byline. Whitespace is collapsed, a `<br>` is a line break and
//!    two are a paragraph break. What is not read at all is skipped with its whole subtree:
//!    `script`, `style`, `nav`, `aside`, `footer`, `form`, `noscript`, `iframe`, `svg`, the hidden
//!    (`hidden`, `aria-hidden`, `display:none`, `visibility:hidden`), the landmarks that are not
//!    content (`role=navigation`, `complementary`, `banner`, `contentinfo`), and, on the first
//!    pass, elements whose `class` or `id` says comments, sidebar, share, related and the like.
//! 2. **Score** (`choose`). Each leaf that is prose (a paragraph of at least `MIN_PARAGRAPH_CHARS`
//!    characters that is at most half link) gives its non-link characters to the `article`,
//!    `main`, `section`, `div`, `td` or `body` around it: all of them to the nearest, half to the
//!    next, a third, a quarter. The container with the most wins: a page's navigation and sidebar
//!    are links and short items, so what wins is where the paragraphs are.
//! 3. **Assemble** (`assemble`). The winner's leaves, minus what is mostly link, are the blocks,
//!    cut at the caps. The title is the winner's own `h1` (or the `article`'s around it), else the
//!    social title, else `<title>`, else the site's name. The byline is the `author` meta, a
//!    `rel=author` link or a `.byline` element.
//! 4. **Is it an article?** At least `ARTICLE_MIN_CHARS` characters in at least
//!    `ARTICLE_MIN_PARAGRAPHS` paragraphs, else `None`. If the first pass finds none, the page is
//!    read again without the class and id filter, so a site that calls its content `comment-body`
//!    is not given up on.
//!
//! Every walk uses its own stack. The page is data: nothing but text and `http(s)` image
//! addresses leaves this module.

use emblem_primitives::SiteUrl;

use super::dom::{Attr, Dom, Element, Kind, NONE, ROOT, parse};
use super::{
    ARTICLE_MIN_CHARS, ARTICLE_MIN_PARAGRAPHS, Article, Block, MAX_BLOCK_CHARS, MAX_BLOCKS,
    MAX_HTML_CHARS, MAX_IMAGES, MAX_TEXT_CHARS,
};

/// A paragraph needs this many characters to score or to count as one of an article's paragraphs.
const MIN_PARAGRAPH_CHARS: usize = 25;

/// A leaf that is more than this share link (in percent) is navigation, not prose.
const MAX_LINK_PERCENT: usize = 50;

/// The weights, in twelfths, of the containers around a paragraph: nearest first.
const WEIGHTS: [usize; 4] = [12, 6, 4, 3];

/// The flatten stops past this many characters of leaves (memory stays bounded; the page is
/// already capped at `MAX_HTML_CHARS`).
const MAX_FLAT_CHARS: usize = 2 * MAX_HTML_CHARS;

/// The longest title, byline and alt text kept, in characters.
const SHORT_CHARS: usize = 300;

/// What `class` and `id` say about an element that is not content (first pass only).
const UNLIKELY: &[&str] = &[
    "comment",
    "sidebar",
    "side-bar",
    "widget",
    "advert",
    "sponsor",
    "promo",
    "cookie",
    "newsletter",
    "subscribe",
    "related",
    "recommend",
    "share",
    "social",
    "popup",
    "modal",
    "breadcrumb",
    "pagination",
    "masthead",
    "menu",
    "toolbar",
    "skip-link",
    "footer",
    "disqus",
    "outbrain",
    "taboola",
];

/// The elements that are never article text, with all they contain.
const STRIPPED: &[&str] = &[
    "script",
    "style",
    "nav",
    "aside",
    "footer",
    "form",
    "noscript",
    "iframe",
    "svg",
    "math",
    "template",
    "head",
    "title",
    "meta",
    "link",
    "base",
    "button",
    "select",
    "textarea",
    "input",
    "figcaption",
    "canvas",
    "object",
    "embed",
    "audio",
    "video",
    "dialog",
    "menu",
    "datalist",
    "map",
    "area",
    "param",
    "source",
    "track",
    "optgroup",
    "option",
    "frame",
    "frameset",
];

/// The landmarks (`role`) that are page furniture.
const FURNITURE_ROLES: &[&str] = &[
    "navigation",
    "complementary",
    "banner",
    "contentinfo",
    "search",
    "dialog",
    "alertdialog",
    "menu",
    "menubar",
    "toolbar",
];

/// The elements that start and end a block of text; any other element is inline.
const BLOCKS: &[&str] = &[
    "html",
    "body",
    "p",
    "div",
    "section",
    "article",
    "main",
    "header",
    "figure",
    "address",
    "details",
    "summary",
    "center",
    "fieldset",
    "caption",
    "dl",
    "dt",
    "dd",
    "ul",
    "ol",
    "li",
    "blockquote",
    "pre",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "td",
    "th",
    "hr",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "picture",
];

/// The elements that may hold an article: a paragraph scores for the ones around it.
const CANDIDATES: &[&str] = &["article", "main", "section", "div", "td", "body"];

/// What a run of text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Paragraph,
    Heading(u8),
    Quote,
    Item(bool),
    Pre,
    /// The byline, from a `rel=author` link (`true`) or a `.byline` element (`false`).
    Byline(bool),
}

#[derive(Debug, Clone)]
enum Leaf {
    Text {
        role: Role,
        text: String,
        chars: usize,
        /// Of `chars`, how many are in links.
        links: usize,
        /// The element the text is in, for the scoring and for what contains it.
        owner: usize,
    },
    Image {
        src: SiteUrl,
        alt: String,
        owner: usize,
    },
}

impl Leaf {
    fn owner(&self) -> usize {
        match self {
            Leaf::Text { owner, .. } | Leaf::Image { owner, .. } => *owner,
        }
    }
}

/// The page, flattened.
struct Flat {
    leaves: Vec<Leaf>,
    /// For each node: the number it was entered as, and the number the walk had reached when it
    /// left it. A node holds the leaves whose owner's number is in `[enter, leave)`.
    enter: Vec<usize>,
    leave: Vec<usize>,
}

impl Flat {
    /// Does node `outer` hold node `inner` (or is it it)?
    fn holds(&self, outer: usize, inner: usize) -> bool {
        let (Some(&o), Some(&l), Some(&i)) = (
            self.enter.get(outer),
            self.leave.get(outer),
            self.enter.get(inner),
        ) else {
            return false;
        };
        o != NONE && i != NONE && o <= i && i < l
    }
}

/// The text being collected, and how it is going to be cut.
#[derive(Debug, Clone, Copy)]
struct Ctx {
    role: Role,
    in_link: bool,
    /// Whitespace is kept (inside `pre`).
    pre: bool,
}

/// One element being walked: its next child, and the context to go back to when it ends.
struct Frame {
    node: usize,
    next: usize,
    outer: Ctx,
    /// Ending the element ends the text in it too (a block, an image, a byline).
    block: bool,
}

struct Walker<'a> {
    dom: &'a Dom,
    base: &'a SiteUrl,
    strict: bool,
    out: Flat,
    run: String,
    run_links: usize,
    run_owner: usize,
    chars: usize,
    counter: usize,
}

/// The text in `s` with each run of white space as one blank and the ends trimmed. A `\n` (which
/// only a `<br>` makes: the walk turns the page's own line ends into blanks) is kept, with the
/// blanks around it gone and at most two in a row.
fn tidy(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blank = false;
    for c in s.chars() {
        if c == '\n' {
            while out.ends_with(' ') {
                out.pop();
            }
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            blank = false;
        } else if c.is_whitespace() {
            blank = true;
        } else {
            if blank && !out.is_empty() && !out.ends_with('\n') {
                out.push(' ');
            }
            blank = false;
            out.push(c);
        }
    }
    out.trim_end_matches('\n').to_owned()
}

/// `s` cut to `max` characters, with an ellipsis where it was cut.
fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

/// Does `tag` start a block?
fn is_block(tag: &str) -> bool {
    BLOCKS.contains(&tag)
}

/// Is the element hidden from a person looking at the page?
fn hidden(e: &Element) -> bool {
    if e.attr(Attr::Hidden).is_some() || e.attr(Attr::AriaHidden) == Some("true") {
        return true;
    }
    if e.attr(Attr::Type)
        .is_some_and(|t| t.eq_ignore_ascii_case("hidden"))
    {
        return true;
    }
    e.attr(Attr::Style).is_some_and(|style| {
        let style: String = style
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        style.contains("display:none") || style.contains("visibility:hidden")
    })
}

/// Does the element's `class` or `id` say it is not content?
fn unlikely(e: &Element) -> bool {
    if matches!(e.tag(), "article" | "main" | "body" | "html") {
        return false;
    }
    let mut text = String::new();
    for attr in [Attr::Class, Attr::Id] {
        if let Some(v) = e.attr(attr) {
            text.extend(v.chars().flat_map(char::to_lowercase));
            text.push(' ');
        }
    }
    UNLIKELY.iter().any(|word| text.contains(word))
}

/// Is the element's text the byline? `Some(true)` for a `rel=author` (or `itemprop=author`) link,
/// `Some(false)` for a `.byline`.
fn byline(e: &Element) -> Option<bool> {
    let rel = e.attr(Attr::Rel).is_some_and(|r| {
        r.split_whitespace()
            .any(|w| w.eq_ignore_ascii_case("author"))
    }) || e
        .attr(Attr::ItemProp)
        .is_some_and(|p| p.eq_ignore_ascii_case("author"));
    if rel {
        return Some(true);
    }
    let class = e.attr(Attr::Class).unwrap_or_default().to_lowercase();
    let id = e.attr(Attr::Id).unwrap_or_default().to_lowercase();
    (class.contains("byline") || id.contains("byline")).then_some(false)
}

impl<'a> Walker<'a> {
    fn new(dom: &'a Dom, base: &'a SiteUrl, strict: bool) -> Walker<'a> {
        let n = dom.nodes.len();
        Walker {
            dom,
            base,
            strict,
            out: Flat {
                leaves: Vec::new(),
                enter: vec![NONE; n],
                leave: vec![NONE; n],
            },
            run: String::new(),
            run_links: 0,
            run_owner: ROOT,
            chars: 0,
            counter: 0,
        }
    }

    /// Adds `text` (a text node of the page) to the run being collected: every kind of white
    /// space is a blank (the page's line ends are no line breaks), except in `pre`.
    fn push_text(&mut self, text: &str, ctx: Ctx, owner: usize) {
        if self.run.is_empty() {
            self.run_owner = owner;
        }
        let before = self.run.chars().count();
        if ctx.pre {
            self.run.push_str(&text.replace("\r\n", "\n"));
        } else {
            self.run.extend(
                text.chars()
                    .map(|c| if c.is_whitespace() { ' ' } else { c }),
            );
        }
        if ctx.in_link {
            self.run_links += self.run.chars().count().saturating_sub(before);
        }
    }

    /// A `<br>`: a line break in the run.
    fn push_break(&mut self, owner: usize) {
        if self.run.is_empty() {
            self.run_owner = owner;
        }
        self.run.push('\n');
    }

    /// Ends the run: its text becomes leaves (more than one when a blank line splits it).
    fn flush(&mut self, role: Role) {
        let run = std::mem::take(&mut self.run);
        let links = std::mem::take(&mut self.run_links);
        if run.trim().is_empty() {
            return;
        }
        let owner = self.run_owner;
        if role == Role::Pre {
            let text = run.trim_matches('\n').trim_end().to_owned();
            self.leaf(role, text, links, owner);
            return;
        }
        let text = tidy(&run);
        let total = text.chars().count().max(1);
        for piece in text.split("\n\n") {
            let piece = piece.trim_matches('\n').trim();
            if piece.is_empty() {
                continue;
            }
            let len = piece.chars().count();
            // The links of a run that a blank line cut: shared out by length.
            let share = links.min(total) * len / total;
            self.leaf(role, piece.to_owned(), share, owner);
        }
    }

    fn leaf(&mut self, role: Role, text: String, links: usize, owner: usize) {
        let chars = text.chars().count();
        self.chars += chars;
        self.out.leaves.push(Leaf::Text {
            role,
            text,
            chars,
            links,
            owner,
        });
    }

    fn image(&mut self, e: &Element, owner: usize) {
        let src = [e.attr(Attr::Src), e.attr(Attr::DataSrc)]
            .into_iter()
            .flatten()
            .find_map(|raw| web_address(self.base, raw));
        let Some(src) = src else {
            return;
        };
        let alt = cut(&tidy(e.attr(Attr::Alt).unwrap_or_default()), SHORT_CHARS);
        self.out.leaves.push(Leaf::Image { src, alt, owner });
    }

    /// Walks the page.
    fn run(mut self) -> Flat {
        let mut ctx = Ctx {
            role: Role::Paragraph,
            in_link: false,
            pre: false,
        };
        let mut stack = vec![Frame {
            node: ROOT,
            next: 0,
            outer: ctx,
            block: true,
        }];
        if let Some(e) = self.out.enter.get_mut(ROOT) {
            *e = 0;
        }
        while let Some(frame) = stack.last_mut() {
            if self.chars > MAX_FLAT_CHARS {
                break;
            }
            let node = frame.node;
            let child = self
                .dom
                .get(node)
                .and_then(|n| n.children.get(frame.next).copied());
            let Some(child) = child else {
                // The element ends.
                let Some(done) = stack.pop() else { break };
                if done.block {
                    self.flush(ctx.role);
                }
                ctx = done.outer;
                self.counter += 1;
                if let Some(l) = self.out.leave.get_mut(done.node) {
                    *l = self.counter;
                }
                continue;
            };
            frame.next += 1;
            let Some(node_ref) = self.dom.get(child) else {
                continue;
            };
            match &node_ref.kind {
                Kind::Text(text) => self.push_text(text, ctx, node),
                Kind::Element(el) => {
                    if let Some(frame) = self.enter(child, el, &mut ctx) {
                        stack.push(frame);
                    }
                }
                Kind::Document | Kind::Skip => {}
            }
        }
        // Whatever the walk was in the middle of when it stopped.
        self.flush(ctx.role);
        let mut flat = self.out;
        // A node the walk never finished (it stopped early) holds what came after it.
        let reached = self.counter + 1;
        for (l, e) in flat.leave.iter_mut().zip(flat.enter.iter()) {
            if *l == NONE && *e != NONE {
                *l = reached;
            }
        }
        flat
    }

    /// Enters the element `id`: `Some` frame when its children are to be walked.
    fn enter(&mut self, id: usize, el: &Element, ctx: &mut Ctx) -> Option<Frame> {
        let tag = el.tag();
        if !el.html || STRIPPED.contains(&tag) || hidden(el) {
            return None;
        }
        if el
            .attr(Attr::Role)
            .is_some_and(|r| FURNITURE_ROLES.iter().any(|f| r.eq_ignore_ascii_case(f)))
        {
            return None;
        }
        if self.strict && unlikely(el) {
            return None;
        }
        self.counter += 1;
        if let Some(e) = self.out.enter.get_mut(id) {
            *e = self.counter;
        }
        let outer = *ctx;
        match tag {
            "br" => {
                self.push_break(id);
                self.leave_now(id);
                return None;
            }
            "img" => {
                self.flush(ctx.role);
                self.image(el, id);
                self.leave_now(id);
                return None;
            }
            _ => {}
        }
        let mut block = is_block(tag);
        if let Some(rel) = byline(el) {
            self.flush(ctx.role);
            ctx.role = Role::Byline(rel);
            block = true;
        } else if block {
            self.flush(ctx.role);
            match tag {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let level = tag.as_bytes().get(1).map_or(2, |d| d.saturating_sub(b'0'));
                    ctx.role = Role::Heading(level);
                }
                "blockquote" => ctx.role = Role::Quote,
                "li" => {
                    let ordered = self
                        .dom
                        .parent(id)
                        .and_then(|p| self.dom.element(p))
                        .is_some_and(|p| p.tag() == "ol");
                    ctx.role = Role::Item(ordered);
                }
                "pre" => {
                    ctx.role = Role::Pre;
                    ctx.pre = true;
                }
                // A paragraph or a division inside a heading is not part of it.
                _ => {
                    if matches!(ctx.role, Role::Heading(_)) {
                        ctx.role = Role::Paragraph;
                    }
                }
            }
        }
        if tag == "a" {
            ctx.in_link = true;
        }
        Some(Frame {
            node: id,
            next: 0,
            outer,
            block,
        })
    }

    /// An element with nothing to walk is over as soon as it is entered.
    fn leave_now(&mut self, id: usize) {
        self.counter += 1;
        if let Some(l) = self.out.leave.get_mut(id) {
            *l = self.counter;
        }
    }
}

/// `raw` read against `base`, if it is an `http` or `https` address (no longer than a URL may
/// reasonably be).
fn web_address(base: &SiteUrl, raw: &str) -> Option<SiteUrl> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 2_048 {
        return None;
    }
    base.join(raw)
        .filter(|u| matches!(u.scheme(), "http" | "https"))
}

/// Is `tag` a container a paragraph scores for?
fn is_candidate(tag: &str) -> bool {
    CANDIDATES.contains(&tag)
}

/// The container with the most prose around it, if there is any.
fn choose(dom: &Dom, flat: &Flat) -> Option<usize> {
    let mut scores = vec![0_usize; dom.nodes.len()];
    for leaf in &flat.leaves {
        let Leaf::Text {
            role,
            chars,
            links,
            owner,
            ..
        } = leaf
        else {
            continue;
        };
        let prose = matches!(
            role,
            Role::Paragraph | Role::Quote | Role::Item(_) | Role::Pre
        );
        if !prose || *chars < MIN_PARAGRAPH_CHARS || links * 100 > chars * MAX_LINK_PERCENT {
            continue;
        }
        let gain = chars.saturating_sub(*links);
        let mut weights = WEIGHTS.iter();
        let mut at = Some(*owner);
        while let Some(id) = at {
            if dom.element(id).is_some_and(|e| is_candidate(e.tag())) {
                let Some(w) = weights.next() else { break };
                if let Some(s) = scores.get_mut(id) {
                    *s += gain * w;
                }
            }
            at = dom.parent(id);
        }
    }
    // The most prose; of two the same, the later (deeper) one.
    scores
        .iter()
        .enumerate()
        .filter(|(_, s)| **s > 0)
        .max_by_key(|(id, s)| (**s, *id))
        .map(|(id, _)| id)
}

/// The nearest `article` or `main` around `node` (or `node` itself), else `node`.
fn frame_of(dom: &Dom, node: usize) -> usize {
    let mut at = Some(node);
    while let Some(id) = at {
        if dom
            .element(id)
            .is_some_and(|e| matches!(e.tag(), "article" | "main"))
        {
            return id;
        }
        at = dom.parent(id);
    }
    node
}

/// The text of all the text nodes in `id`'s subtree (for `<title>`).
fn text_of(dom: &Dom, id: usize) -> String {
    let mut out = String::new();
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        let Some(node) = dom.get(n) else { continue };
        match &node.kind {
            Kind::Text(t) => out.push_str(t),
            _ => stack.extend(node.children.iter().rev().copied()),
        }
        if out.len() > 4 * SHORT_CHARS {
            break;
        }
    }
    out
}

/// What the page's `<head>` says: the first `<title>`, and the `meta`s.
#[derive(Debug, Default)]
struct Head {
    title: Option<String>,
    social_title: Option<String>,
    author: Option<String>,
}

fn head_of(dom: &Dom) -> Head {
    let mut head = Head::default();
    for (id, node) in dom.nodes.iter().enumerate() {
        if node.parent == NONE {
            continue;
        }
        let Kind::Element(e) = &node.kind else {
            continue;
        };
        if !e.html {
            continue;
        }
        let short = |s: &str| {
            let s = cut(&tidy(s), SHORT_CHARS);
            (!s.is_empty()).then_some(s)
        };
        match e.tag() {
            "title" if head.title.is_none() => head.title = short(&text_of(dom, id)),
            "meta" => {
                let content = e.attr(Attr::Content).unwrap_or_default();
                let name = e.attr(Attr::Name).unwrap_or_default().to_ascii_lowercase();
                let property = e
                    .attr(Attr::Property)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if property == "og:title" && head.social_title.is_none() {
                    head.social_title = short(content);
                }
                if name == "author" && head.author.is_none() {
                    head.author = short(content);
                }
            }
            _ => {}
        }
    }
    head
}

/// The article inside `winner`, from the flattened page; `None` if it is too small to be one.
fn assemble(dom: &Dom, flat: &Flat, winner: usize, base: &SiteUrl) -> Option<Article> {
    let scope = frame_of(dom, winner);
    let head = head_of(dom);
    // The title: the first `h1` in the winner (or the `article` around it).
    let mut title_at: Option<usize> = None;
    for (at, leaf) in flat.leaves.iter().enumerate() {
        if let Leaf::Text {
            role: Role::Heading(1),
            owner,
            links,
            chars,
            ..
        } = leaf
            && flat.holds(scope, *owner)
            && links * 100 <= chars * MAX_LINK_PERCENT
        {
            title_at = Some(at);
            break;
        }
    }
    let title = title_at
        .and_then(|at| match flat.leaves.get(at) {
            Some(Leaf::Text { text, .. }) => Some(cut(&tidy(text), SHORT_CHARS)),
            _ => None,
        })
        .or(head.social_title)
        .or(head.title)
        .or_else(|| base.host_str().map(str::to_owned))
        .unwrap_or_default();

    let mut rel_author = None;
    let mut class_author = None;
    let mut blocks: Vec<Block> = Vec::new();
    let mut text_chars = 0_usize;
    let mut images = 0_usize;
    for (at, leaf) in flat.leaves.iter().enumerate() {
        if !flat.holds(scope, leaf.owner()) {
            continue;
        }
        match leaf {
            Leaf::Text {
                role: Role::Byline(rel),
                text,
                ..
            } => {
                let slot = if *rel {
                    &mut rel_author
                } else {
                    &mut class_author
                };
                if slot.is_none() {
                    *slot = Some(cut(text, SHORT_CHARS));
                }
            }
            // Only what the winner holds is the article; the scope's other leaves gave the title
            // and the byline.
            _ if !flat.holds(winner, leaf.owner()) => {}
            Leaf::Text {
                role,
                text,
                chars,
                links,
                ..
            } => {
                if Some(at) == title_at
                    || blocks.len() >= MAX_BLOCKS
                    || text_chars >= MAX_TEXT_CHARS
                {
                    continue;
                }
                if links * 100 > chars * MAX_LINK_PERCENT && !matches!(role, Role::Pre) {
                    continue;
                }
                let room = MAX_TEXT_CHARS - text_chars;
                let text = cut(text, MAX_BLOCK_CHARS.min(room));
                text_chars += text.chars().count();
                let block = match role {
                    Role::Paragraph => Block::Paragraph(text),
                    Role::Heading(level) => Block::Heading {
                        level: (*level).clamp(1, 6),
                        text,
                    },
                    Role::Quote => Block::Quote(text),
                    Role::Item(ordered) => Block::ListItem {
                        ordered: *ordered,
                        text,
                    },
                    Role::Pre => Block::Preformatted(text),
                    Role::Byline(_) => continue,
                };
                blocks.push(block);
            }
            Leaf::Image { src, alt, .. } => {
                if images < MAX_IMAGES && blocks.len() < MAX_BLOCKS {
                    images += 1;
                    blocks.push(Block::Image {
                        src: src.clone(),
                        alt: alt.clone(),
                    });
                }
            }
        }
    }

    let paragraphs: Vec<usize> = blocks
        .iter()
        .filter_map(|b| match b {
            Block::Paragraph(t) => Some(t.chars().count()),
            _ => None,
        })
        .filter(|n| *n >= MIN_PARAGRAPH_CHARS)
        .collect();
    if paragraphs.len() < ARTICLE_MIN_PARAGRAPHS
        || paragraphs.iter().sum::<usize>() < ARTICLE_MIN_CHARS
    {
        return None;
    }
    Some(Article {
        title,
        byline: head.author.or(rel_author).or(class_author),
        blocks,
    })
}

/// The article of one reading of the page (`strict`: with the class and id filter).
fn read(dom: &Dom, base: &SiteUrl, strict: bool) -> Option<Article> {
    let flat = Walker::new(dom, base, strict).run();
    let winner = choose(dom, &flat)?;
    assemble(dom, &flat, winner, base)
}

/// Is `html` longer than `MAX_HTML_CHARS`? (A string of that many bytes cannot be.)
fn too_long(html: &str) -> bool {
    html.len() > MAX_HTML_CHARS && html.chars().count() > MAX_HTML_CHARS
}

/// The article of the page `html` (at `base`, which its relative addresses are read against), or
/// `None` when it has none (see the module docs).
pub fn extract(html: &str, base: &SiteUrl) -> Option<Article> {
    if too_long(html) || html.trim().is_empty() {
        return None;
    }
    let dom = parse(html);
    read(&dom, base, true).or_else(|| read(&dom, base, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> SiteUrl {
        SiteUrl::parse("https://a.example/dir/page").unwrap()
    }

    #[test]
    fn tidy_collapses_white_space_and_keeps_the_line_breaks_a_br_made() {
        assert_eq!(tidy("  a \t b   c  "), "a b c");
        assert_eq!(tidy("\u{a0}a\u{a0}\u{a0}b"), "a b");
        // A break takes the blanks around it with it, a third is one too many, the ends go.
        assert_eq!(tidy("a \n b"), "a\nb");
        assert_eq!(tidy("a\n\n\n\nb"), "a\n\nb");
        assert_eq!(tidy("\n\n a \n"), "a");
        assert_eq!(tidy(" \t "), "");
    }

    #[test]
    fn cut_marks_where_it_cut() {
        assert_eq!(cut("abc", 3), "abc");
        assert_eq!(cut("abcd", 3), "ab\u{2026}");
        assert_eq!(cut("日本語の文章", 4), "日本語\u{2026}");
        assert_eq!(cut("abc", 0), "\u{2026}");
    }

    #[test]
    fn web_addresses_are_http_or_https_against_the_page() {
        let b = base();
        let got = |raw: &str| web_address(&b, raw).map(|u| u.as_str().to_owned());
        assert_eq!(got("x.png").as_deref(), Some("https://a.example/dir/x.png"));
        assert_eq!(got("/x.png").as_deref(), Some("https://a.example/x.png"));
        assert_eq!(
            got("//c.example/x.png").as_deref(),
            Some("https://c.example/x.png")
        );
        assert_eq!(
            got(" http://c.example/x ").as_deref(),
            Some("http://c.example/x")
        );
        for refused in [
            "",
            "   ",
            "javascript:alert(1)",
            "data:image/png;base64,AAAA",
            "ftp://c.example/x.png",
            "file:///etc/passwd",
            "about:blank",
            "emblem://settings",
            "blob:https://a.example/uuid",
        ] {
            assert_eq!(got(refused), None, "{refused}");
        }
        assert_eq!(got(&format!("/{}", "a".repeat(3_000))), None);
    }

    #[test]
    fn a_class_or_id_that_says_it_is_furniture_is_unlikely_content() {
        let dom = parse(
            "<div class=\"Site-Sidebar\"></div><div id=comments></div><div class=story></div>\
             <article class=comment-thread></article><body class=\"has-sidebar\">",
        );
        let unlikely_tags: Vec<&str> = dom
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                Kind::Element(e) if unlikely(e) => Some(e.tag()),
                _ => None,
            })
            .collect();
        // Two divs; the article and the body are never ruled out by their words.
        assert_eq!(unlikely_tags, ["div", "div"]);
    }

    #[test]
    fn hidden_elements_are_found_however_they_say_so() {
        let dom = parse(
            "<p hidden>a</p><p aria-hidden=true>b</p><p style=\"color:red; DISPLAY : none\">c</p>\
             <p style='visibility:hidden'>d</p><p aria-hidden=false>e</p><p style=\"display:block\">f</p>",
        );
        let hidden_count = dom
            .nodes
            .iter()
            .filter(|n| matches!(&n.kind, Kind::Element(e) if e.tag() == "p" && hidden(e)))
            .count();
        assert_eq!(hidden_count, 4);
    }

    #[test]
    fn a_link_heavy_container_does_not_win_over_the_one_with_the_prose() {
        let prose =
            "<p>This paragraph is plain prose of a decent length, with no link in it at all.</p>";
        let links = "<p><a href=/x>This paragraph is nothing but a long link text of decent length.</a></p>";
        let page = format!(
            "<body><div id=menu-ish>{}</div><div id=story>{}</div></body>",
            links.repeat(6),
            prose.repeat(3)
        );
        let article = extract(&page, &base()).unwrap();
        assert_eq!(article.blocks.len(), 3);
    }

    #[test]
    fn heading_levels_are_the_pages_and_a_paragraph_inside_one_is_not_part_of_it() {
        let para = "A paragraph of enough characters to be counted as prose by the extractor.";
        let page = format!(
            "<body><article><h3>Third<p>{para}</p><p>{para}</p><p>{para}</p></h3></article></body>"
        );
        let article = extract(&page, &base()).unwrap();
        assert_eq!(
            article.blocks.first(),
            Some(&Block::Heading {
                level: 3,
                text: "Third".to_owned()
            })
        );
        assert_eq!(article.blocks.len(), 4);
    }

    #[test]
    fn line_breaks_stay_in_a_paragraph_and_two_make_a_new_one() {
        let page = "<body><article><p>First line of the verse is here<br>second line of it is here,<br>and a third line, long enough.</p>\
            <p>Another paragraph that is long enough to count as one, and then some more.</p><p>And a third paragraph of the same length at least, give or take a word.</p></article></body>";
        let article = extract(page, &base()).unwrap();
        assert_eq!(
            article.blocks.first(),
            Some(&Block::Paragraph(
                "First line of the verse is here\nsecond line of it is here,\nand a third line, long enough."
                    .to_owned()
            ))
        );
    }

    #[test]
    fn an_ordered_list_item_says_so() {
        let para = "A paragraph of enough characters to be counted as prose by the extractor.";
        let page = format!(
            "<body><article><p>{para}</p><p>{para}</p><p>{para}</p><ol><li>one</li><li>two</li></ol><ul><li>three</li></ul></article></body>"
        );
        let article = extract(&page, &base()).unwrap();
        let items: Vec<(bool, &str)> = article
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::ListItem { ordered, text } => Some((*ordered, text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(items, [(true, "one"), (true, "two"), (false, "three")]);
    }

    #[test]
    fn the_image_count_is_capped() {
        let para = "A paragraph of enough characters to be counted as prose by the extractor.";
        let imgs: String = (0..MAX_IMAGES + 10)
            .map(|n| format!("<img src=\"/i{n}.png\" alt=\"i\">"))
            .collect();
        let page = format!(
            "<body><article><p>{para}</p><p>{para}</p><p>{para}</p>{imgs}</article></body>"
        );
        let article = extract(&page, &base()).unwrap();
        let count = article
            .blocks
            .iter()
            .filter(|b| matches!(b, Block::Image { .. }))
            .count();
        assert_eq!(count, MAX_IMAGES);
    }
}
