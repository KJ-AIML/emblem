//! The Netscape bookmark file: the HTML that Chrome, Firefox and Safari write and read
//! (`<!DOCTYPE NETSCAPE-Bookmark-file-1>`, nested `<DL>` lists, `<H3>` for a folder, `<A HREF>`
//! for a link).
//!
//! Both directions are pure text, and neither recurses: a file that nests ten thousand lists deep
//! costs a counter, not a stack.
//!
//! **Import** (`import`, `import_report`) reads what a file says, not what it could do. It is a
//! small tolerant scanner, not an HTML engine:
//! - only `<H3>` titles, `<A>` links and the `<DL>` that follow a folder are read; everything else
//!   (scripts, styles, descriptions, images, comments, unknown tags) is skipped, and a `<script>`
//!   or `<style>` element's text is dropped, never made part of a title;
//! - titles are text: entities are decoded (`&amp;`, `&#39;`, `&#x27;`, ...), the result is cleaned
//!   and cut like any title (`clean_title`), and nothing in a title is ever read as markup again;
//! - a link is kept only if its address is a web page (`bookmark_url`: `http` and `https`, up to
//!   2,048 bytes); `javascript:` bookmarklets, `data:`, `file:` and the rest are counted as
//!   skipped;
//! - bounds: a file of more than `MAX_INPUT_BYTES` is `TooLarge`; more than `MAX_NODES` nodes is
//!   `TooManyNodes`; folders nested deeper than `MAX_IMPORT_DEPTH` (two less than the tree's limit,
//!   so what is read always fits under the folder it is put in) are `TooDeep`;
//! - cost: one pass. A tag that never ends is the end of the file, so no input makes the scanner
//!   look at the same text twice.
//!
//! **Export** (`export`) writes the root's children as the file's top level, the Bar marked as the
//! bookmarks toolbar folder (`PERSONAL_TOOLBAR_FOLDER`), and escapes `&`, `<`, `>`, `"` and `'` in
//! every title and address. A file Emblem writes is read back by `import` as the same folders and
//! links.

use emblem_primitives::SiteUrl;

use super::{
    BookmarkTree, MAX_DEPTH, MAX_DOC_BYTES, MAX_NODES, Node, bookmark_url, clean_title, tree::Kind,
};

/// The most an import file may be (bytes): a document's size.
pub const MAX_INPUT_BYTES: usize = MAX_DOC_BYTES;

/// The deepest folders an import reads. The command puts what it reads in a folder of its own, one
/// level down, and the tree's limit counts the root: two levels are kept for them.
pub const MAX_IMPORT_DEPTH: usize = MAX_DEPTH - 2;

/// The most open lists at once: the base, the file's own list, and a folder each.
const MAX_FRAMES: usize = MAX_IMPORT_DEPTH + 2;

/// The most of a title that is kept while it is read (bytes): far more than 300 characters, so a
/// title that begins with a lot of blanks is still read, and a title of a megabyte costs 16 KiB.
const MAX_CAPTURE_BYTES: usize = 16 * 1024;

/// Why a file is not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    #[error("the file is bigger than 4 MiB")]
    TooLarge,
    #[error("the file nests folders more than 30 deep")]
    TooDeep,
    #[error("the file has more than 20,000 bookmarks and folders")]
    TooManyNodes,
}

/// What `import_report` read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    /// The file's top level, in order.
    pub nodes: Vec<Node>,
    /// Links left out because their address is not a web page (or is too long).
    pub skipped: usize,
}

/// Reads a bookmarks file (see the module docs).
pub fn import(html: &str) -> Result<Vec<Node>, ImportError> {
    import_report(html).map(|r| r.nodes)
}

/// `import`, and how many links it left out.
pub fn import_report(html: &str) -> Result<Imported, ImportError> {
    if html.len() > MAX_INPUT_BYTES {
        return Err(ImportError::TooLarge);
    }
    let mut parser = Parser::default();
    parser.stack.push(Frame {
        title: None,
        children: Vec::new(),
    });
    parser.run(html)?;
    parser.finish()
}

/// One open list. A folder's has its title; the file's own list and any other has none, and what
/// is in it goes to the list around it.
struct Frame {
    title: Option<String>,
    children: Vec<Node>,
}

enum Capture {
    /// The text of an `<H3>`.
    Folder(String),
    /// The text of an `<A>` and its `href`.
    Link(Option<String>, String),
}

#[derive(Default)]
struct Parser {
    stack: Vec<Frame>,
    /// A folder's title that waits for its `<DL>`.
    pending: Option<String>,
    capture: Option<Capture>,
    nodes: usize,
    skipped: usize,
}

impl Parser {
    fn count(&mut self) -> Result<(), ImportError> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(ImportError::TooManyNodes);
        }
        Ok(())
    }

    fn top(&mut self) -> Option<&mut Vec<Node>> {
        self.stack.last_mut().map(|f| &mut f.children)
    }

    fn run(&mut self, html: &str) -> Result<(), ImportError> {
        let mut rest = html;
        loop {
            let Some(lt) = rest.find('<') else {
                self.text(rest);
                return Ok(());
            };
            self.text(rest.get(..lt).unwrap_or(""));
            let tag = rest.get(lt..).unwrap_or("");
            let step = match scan(tag) {
                Scan::Skip(len) => len,
                Scan::Literal => {
                    self.text("<");
                    1
                }
                // A tag that never ends is the end of what can be read.
                Scan::Unterminated => return Ok(()),
                Scan::Tag {
                    name,
                    end,
                    attrs,
                    len,
                } => {
                    let Some(len) = self.tag(tag, name, end, attrs, len)? else {
                        return Ok(());
                    };
                    len
                }
            };
            rest = rest.get(lt + step..).unwrap_or("");
        }
    }

    /// One tag. `tag` is the text from its `<`; the answer is how many bytes of it to skip, or
    /// `None` when nothing more can be read (a script that never ends).
    fn tag(
        &mut self,
        tag: &str,
        name: &str,
        end: bool,
        attrs: &str,
        len: usize,
    ) -> Result<Option<usize>, ImportError> {
        let is = |n: &str| name.eq_ignore_ascii_case(n);
        if !end && (is("script") || is("style")) {
            // Its text is not a title and not for us: on to its end tag.
            let closing = format!("</{}", name.to_ascii_lowercase());
            let after = tag.get(len..).unwrap_or("");
            let Some(at) = find_ci(after, &closing) else {
                return Ok(None);
            };
            let tail = after.get(at..).unwrap_or("");
            return Ok(tail.find('>').map(|gt| len + at + gt + 1));
        }
        match (end, name) {
            (false, _) if is("a") => {
                self.end_capture()?;
                self.flush_pending()?;
                self.capture = Some(Capture::Link(attr_value(attrs, "href"), String::new()));
            }
            (false, _) if is("h3") => {
                self.end_capture()?;
                self.flush_pending()?;
                self.capture = Some(Capture::Folder(String::new()));
            }
            (false, _) if is("dl") => {
                self.end_capture()?;
                if self.stack.len() >= MAX_FRAMES {
                    return Err(ImportError::TooDeep);
                }
                let title = self.pending.take();
                if title.is_some() {
                    self.count()?;
                }
                self.stack.push(Frame {
                    title,
                    children: Vec::new(),
                });
            }
            (false, _) if is("dt") || is("dd") => self.end_capture()?,
            (true, _) if is("a") => {
                if matches!(self.capture, Some(Capture::Link(..))) {
                    self.end_capture()?;
                }
            }
            (true, _) if is("h3") => {
                if matches!(self.capture, Some(Capture::Folder(_))) {
                    self.end_capture()?;
                }
            }
            (true, _) if is("dl") => {
                self.end_capture()?;
                self.flush_pending()?;
                self.close_list();
            }
            _ => {}
        }
        Ok(Some(len))
    }

    /// Text between tags: part of a title while one is being read.
    fn text(&mut self, raw: &str) {
        let into = match &mut self.capture {
            Some(Capture::Folder(text) | Capture::Link(_, text)) => text,
            None => return,
        };
        if into.len() >= MAX_CAPTURE_BYTES {
            return;
        }
        // At most what is still wanted, on a character boundary.
        let mut take = raw.len().min(MAX_CAPTURE_BYTES);
        while !raw.is_char_boundary(take) {
            take -= 1;
        }
        decode_into(raw.get(..take).unwrap_or(""), into);
    }

    /// The title being read is over: a folder waits for its list, a link goes in the list.
    fn end_capture(&mut self) -> Result<(), ImportError> {
        match self.capture.take() {
            None => {}
            Some(Capture::Folder(text)) => self.pending = Some(clean_title(&text)),
            Some(Capture::Link(href, text)) => {
                let url = href.as_deref().and_then(link_url);
                match url {
                    Some(url) => {
                        self.count()?;
                        let title = clean_title(&text);
                        let title = if title.is_empty() {
                            url.as_str().to_owned()
                        } else {
                            title
                        };
                        if let Some(children) = self.top() {
                            children.push(Node::Link { title, url });
                        }
                    }
                    None => self.skipped += 1,
                }
            }
        }
        Ok(())
    }

    /// A folder that was named and got no list is an empty folder.
    fn flush_pending(&mut self) -> Result<(), ImportError> {
        if let Some(title) = self.pending.take() {
            self.count()?;
            if let Some(children) = self.top() {
                children.push(Node::Folder {
                    title,
                    children: Vec::new(),
                });
            }
        }
        Ok(())
    }

    /// `</DL>`: the list ends and goes into the one around it (never the base).
    fn close_list(&mut self) {
        if self.stack.len() <= 1 {
            return;
        }
        let Some(done) = self.stack.pop() else {
            return;
        };
        if let Some(parent) = self.top() {
            match done.title {
                Some(title) => parent.push(Node::Folder {
                    title,
                    children: done.children,
                }),
                None => parent.extend(done.children),
            }
        }
    }

    fn finish(mut self) -> Result<Imported, ImportError> {
        self.end_capture()?;
        self.flush_pending()?;
        while self.stack.len() > 1 {
            self.close_list();
        }
        let nodes = self.stack.pop().map(|f| f.children).unwrap_or_default();
        Ok(Imported {
            nodes,
            skipped: self.skipped,
        })
    }
}

/// What starts at a `<`.
enum Scan<'a> {
    /// A comment or a declaration: skip this many bytes.
    Skip(usize),
    /// A `<` that starts no tag: text.
    Literal,
    /// A tag with no end: the rest of the file.
    Unterminated,
    Tag {
        name: &'a str,
        end: bool,
        /// Between the name and the `>`.
        attrs: &'a str,
        /// Bytes of the whole tag, `<` and `>` included.
        len: usize,
    },
}

fn scan(tag: &str) -> Scan<'_> {
    let bytes = tag.as_bytes();
    match bytes.get(1) {
        Some(b'!') => {
            if tag.starts_with("<!--") {
                match tag.get(4..).and_then(|t| t.find("-->")) {
                    Some(at) => Scan::Skip(4 + at + 3),
                    None => Scan::Unterminated,
                }
            } else {
                match tag.find('>') {
                    Some(at) => Scan::Skip(at + 1),
                    None => Scan::Unterminated,
                }
            }
        }
        Some(b'/') if bytes.get(2).is_some_and(u8::is_ascii_alphabetic) => {
            let name_end = 2 + run(tag.get(2..).unwrap_or(""));
            match tag.find('>') {
                Some(gt) => Scan::Tag {
                    name: tag.get(2..name_end).unwrap_or(""),
                    end: true,
                    attrs: "",
                    len: gt + 1,
                },
                None => Scan::Unterminated,
            }
        }
        Some(b) if b.is_ascii_alphabetic() => {
            let name_end = 1 + run(tag.get(1..).unwrap_or(""));
            // The first `>` that is not inside quotes.
            let mut quote: Option<u8> = None;
            for (i, byte) in bytes.iter().enumerate().skip(name_end) {
                match (quote, *byte) {
                    (Some(q), b) if b == q => quote = None,
                    (Some(_), _) => {}
                    (None, b'"' | b'\'') => quote = Some(*byte),
                    (None, b'>') => {
                        return Scan::Tag {
                            name: tag.get(1..name_end).unwrap_or(""),
                            end: false,
                            attrs: tag.get(name_end..i).unwrap_or(""),
                            len: i + 1,
                        };
                    }
                    (None, _) => {}
                }
            }
            Scan::Unterminated
        }
        _ => Scan::Literal,
    }
}

/// How many bytes at the start of `s` are ASCII letters and digits.
fn run(s: &str) -> usize {
    s.bytes().take_while(u8::is_ascii_alphanumeric).count()
}

/// Where `needle` (lower case ASCII) is in `hay`, ignoring the case of `hay`.
fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    hay.as_bytes()
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

/// The value of the attribute `name` of a tag (the text between its name and its `>`), entities
/// decoded; `None` when it has none.
fn attr_value(attrs: &str, name: &str) -> Option<String> {
    let b = attrs.as_bytes();
    let mut i = 0;
    loop {
        while b
            .get(i)
            .is_some_and(|c| c.is_ascii_whitespace() || *c == b'/')
        {
            i += 1;
        }
        b.get(i)?;
        let start = i;
        while b
            .get(i)
            .is_some_and(|c| !c.is_ascii_whitespace() && !matches!(c, b'=' | b'/' | b'>'))
        {
            i += 1;
        }
        let attr = attrs.get(start..i)?;
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let mut value = None;
        if b.get(i) == Some(&b'=') {
            i += 1;
            while b.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            match b.get(i) {
                Some(q @ (b'"' | b'\'')) => {
                    i += 1;
                    let from = i;
                    while b.get(i).is_some_and(|c| c != q) {
                        i += 1;
                    }
                    value = attrs.get(from..i);
                    i += 1;
                }
                Some(_) => {
                    let from = i;
                    while b.get(i).is_some_and(|c| !c.is_ascii_whitespace()) {
                        i += 1;
                    }
                    value = attrs.get(from..i);
                }
                None => {}
            }
        }
        if attr.eq_ignore_ascii_case(name) {
            return value.map(|v| {
                let mut out = String::new();
                decode_into(v, &mut out);
                out
            });
        }
        if i == start {
            // No progress (cannot happen: a byte is a name, a blank or a delimiter): never loop.
            i += 1;
        }
    }
}

/// Appends `raw` to `out` with its character references read: the named ones HTML files use
/// (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&nbsp;`) and numbers (`&#39;`, `&#x27;`). One that
/// is unknown, or a number that is not a character, stays as it was written.
fn decode_into(raw: &str, out: &mut String) {
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp).unwrap_or(""));
        let after = rest.get(amp + 1..).unwrap_or("");
        let decoded = after
            .find(';')
            .filter(|semi| *semi <= 10)
            .and_then(|semi| entity(after.get(..semi)?).map(|c| (c, semi + 1)));
        match decoded {
            Some((c, used)) => {
                out.push(c);
                rest = after.get(used..).unwrap_or("");
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse::<u32>().ok()?,
            };
            char::from_u32(code)
        }
    }
}

/// The address of a link, if it is one a bookmark can be.
fn link_url(href: &str) -> Option<SiteUrl> {
    let url = SiteUrl::parse(href.trim()).ok()?;
    bookmark_url(&url).ok()
}

// ---- export -----------------------------------------------------------------------------------

/// The text that `tree` is as a bookmarks file (see the module docs).
pub fn export(tree: &BookmarkTree) -> String {
    let mut out = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
         <!-- This is an automatically generated file.\n     \
         It will be read and overwritten.\n     \
         DO NOT EDIT! -->\n\
         <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
         <TITLE>Bookmarks</TITLE>\n\
         <H1>Bookmarks</H1>\n\
         <DL><p>\n",
    );
    // The folders being written: what is left of each one's children.
    let mut stack: Vec<std::slice::Iter<'_, emblem_primitives::BookmarkId>> =
        vec![tree.children(BookmarkTree::ROOT).iter()];
    loop {
        let level = stack.len();
        let Some(top) = stack.last_mut() else {
            break;
        };
        let Some(id) = top.next() else {
            stack.pop();
            indent(&mut out, level - 1);
            out.push_str("</DL><p>\n");
            continue;
        };
        let Some(item) = tree.get(*id) else {
            continue;
        };
        indent(&mut out, level);
        match &item.kind {
            Kind::Link(url) => {
                out.push_str("<DT><A HREF=\"");
                escape_into(url.as_str(), &mut out);
                out.push_str("\">");
                escape_into(&item.title, &mut out);
                out.push_str("</A>\n");
            }
            Kind::Folder(children) => {
                out.push_str("<DT><H3");
                if *id == BookmarkTree::BAR {
                    out.push_str(" PERSONAL_TOOLBAR_FOLDER=\"true\"");
                }
                out.push('>');
                escape_into(&item.title, &mut out);
                out.push_str("</H3>\n");
                indent(&mut out, level);
                out.push_str("<DL><p>\n");
                stack.push(children.iter());
            }
        }
    }
    out
}

fn indent(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push_str("    ");
    }
}

/// `s` with `&`, `<`, `>`, `"` and `'` as character references.
fn escape_into(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bookmarks::{BookmarkId, BookmarkTree, MAX_DEPTH, MAX_NODES, MAX_TITLE_CHARS, Node};
    use emblem_primitives::SiteUrl;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    const ROOT: BookmarkId = BookmarkTree::ROOT;
    const BAR: BookmarkId = BookmarkTree::BAR;

    fn link_node(title: &str, page: &str) -> Node {
        Node::Link {
            title: title.to_owned(),
            url: url(page),
        }
    }

    /// A tree with a little of everything: nesting, the Bar, titles and addresses that need
    /// escaping, a folder with nothing in it, and non-ASCII text.
    fn busy_tree() -> BookmarkTree {
        let mut t = BookmarkTree::new();
        t.add(BAR, "On the bar", &url("https://bar.example/"))
            .unwrap();
        let reading = t.new_folder(ROOT, "Reading & \"writing\" <fast>").unwrap();
        t.add(
            reading,
            "Tom's <b>guide</b> & more",
            &url("https://a.example/it's?x=1&y=2#frag"),
        )
        .unwrap();
        let deep = t.new_folder(reading, "Deeper").unwrap();
        t.add(
            deep,
            "caf\u{00e9} \u{1f980}",
            &url("https://caf\u{00e9}.example/"),
        )
        .unwrap();
        t.new_folder(ROOT, "Empty").unwrap();
        t.add(ROOT, "Top", &url("http://top.example/")).unwrap();
        t
    }

    #[test]
    fn netscape_round_trip() {
        let tree = busy_tree();
        let html = export(&tree);
        assert!(
            html.starts_with("<!DOCTYPE NETSCAPE-Bookmark-file-1>"),
            "{html}"
        );
        let imported = import(&html).unwrap();
        // What comes back is what the root held: the Bar as a folder like any other.
        assert_eq!(Some(imported.clone()), tree.nodes(ROOT));
        // An empty tree is a valid file with nothing in it.
        assert_eq!(import(&export(&BookmarkTree::new())).unwrap().len(), 1);
    }

    #[test]
    fn export_escapes_what_could_be_markup() {
        let html = export(&busy_tree());
        for raw in ["<b>", "</b>", "<fast>", "\"writing\"", "Tom's", "it's"] {
            assert!(!html.contains(raw), "{raw} must not appear raw:\n{html}");
        }
        for escaped in [
            "Reading &amp; &quot;writing&quot; &lt;fast&gt;",
            "Tom&#39;s &lt;b&gt;guide&lt;/b&gt; &amp; more",
            "https://a.example/it&#39;s?x=1&amp;y=2#frag",
        ] {
            assert!(html.contains(escaped), "{escaped} missing:\n{html}");
        }
    }

    #[test]
    fn netscape_import_escapes_script() {
        // A title that is text with markup in it (entity-encoded in the file): it stays text,
        // and the export writes it back encoded.
        let encoded = r#"<DL><p><DT><A HREF="https://a.example/">&lt;script&gt;alert(1)&lt;/script&gt;</A></DL>"#;
        let nodes = import(encoded).unwrap();
        assert_eq!(
            nodes,
            [link_node("<script>alert(1)</script>", "https://a.example/")]
        );
        let mut tree = BookmarkTree::new();
        tree.add_nodes(ROOT, &nodes).unwrap();
        let html = export(&tree);
        assert!(!html.contains("<script"), "{html}");
        assert!(
            html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
            "{html}"
        );

        // A real script element in the file is not a title and runs nothing: its text is dropped.
        let raw = r#"<DL><p><DT><A HREF="https://b.example/">Hi<script>alert(2)</script> there</A>
            <DT><A HREF="https://c.example/"><img src=x onerror=alert(3)>Pic</A></DL>"#;
        let nodes = import(raw).unwrap();
        assert_eq!(
            nodes,
            [
                link_node("Hi there", "https://b.example/"),
                link_node("Pic", "https://c.example/")
            ]
        );
        // A script in a folder name, an attribute value that closes the tag early, and a title
        // that opens a tag and never closes it.
        let tricky = r#"<DL><p><DT><H3><script>x()</script>Folder</H3><DL><p>
            <DT><A ADD_DATE="a>b" HREF="https://d.example/">Quoted &gt; angle</A>
            <DT><A HREF="https://e.example/">Open <b</A></DL></DL>"#;
        let nodes = import(tricky).unwrap();
        let mut tree = BookmarkTree::new();
        tree.add_nodes(ROOT, &nodes).unwrap();
        let html = export(&tree);
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("x()"), "{html}");
        assert!(html.contains("https://d.example/"), "{html}");
        assert!(html.contains("Quoted &gt; angle"), "{html}");
        // Whatever the file said, every title the tree holds is plain text that the UI draws as
        // text and the export encodes.
        for (_, title, _) in tree.links() {
            assert!(!title.contains("<script"), "{title}");
        }
    }

    #[test]
    fn import_drops_javascript_links() {
        let html = r#"<DL><p>
            <DT><A HREF="javascript:alert(1)">Bookmarklet</A>
            <DT><A HREF="JaVaScRiPt:alert(2)">Another</A>
            <DT><A HREF="data:text/html,<b>x</b>">Data</A>
            <DT><A HREF="file:///etc/passwd">File</A>
            <DT><A HREF="about:blank">About</A>
            <DT><A HREF="emblem://history">Internal</A>
            <DT><A HREF="ftp://files.example/">Ftp</A>
            <DT><A>No address</A>
            <DT><A HREF="">Empty</A>
            <DT><A HREF="https://ok.example/">Fine</A>
            <DT><A HREF="http://also.example/">Also fine</A>
            </DL>"#;
        let report = import_report(html).unwrap();
        assert_eq!(
            report.nodes,
            [
                link_node("Fine", "https://ok.example/"),
                link_node("Also fine", "http://also.example/")
            ]
        );
        assert_eq!(report.skipped, 9);
        assert_eq!(import(html).unwrap(), report.nodes);
        // A link kept in a folder with bad ones around it.
        let nested = r#"<DL><DT><H3>F</H3><DL>
            <DT><A HREF="javascript:void(0)">no</A><DT><A HREF="https://in.example/">in</A></DL></DL>"#;
        assert_eq!(
            import(nested).unwrap(),
            [Node::Folder {
                title: "F".to_owned(),
                children: vec![link_node("in", "https://in.example/")]
            }]
        );
    }

    #[test]
    fn addresses_are_read_as_attributes_are() {
        let html = r#"<DL><p>
            <DT><A ADD_DATE="1" HREF='https://single.example/a?b=1&amp;c=2' ICON="x">Single quotes</A>
            <DT><a href=https://bare.example/path>Unquoted</a>
            <DT><A
               HREF = "https://spaced.example/" >Spaced</A>
            <DT><A DATA-HREF="https://no.example/" HREF="https://yes.example/">Which</A>
            <DT><A HREF="  https://trim.example/  ">Trim</A>
            </DL>"#;
        let urls: Vec<String> = import(html)
            .unwrap()
            .iter()
            .map(|n| match n {
                Node::Link { url, .. } => url.as_str().to_owned(),
                Node::Folder { .. } => String::new(),
            })
            .collect();
        assert_eq!(
            urls,
            [
                "https://single.example/a?b=1&c=2",
                "https://bare.example/path",
                "https://spaced.example/",
                "https://yes.example/",
                "https://trim.example/"
            ]
        );
    }

    #[test]
    fn entities_are_decoded_in_titles() {
        let html = r#"<DL><DT><A HREF="https://a.example/">&amp; &lt;&gt; &quot;&#39;&apos; &#x41;&#66; &nbsp;x &bogus; &#xD800; &#99999999;</A></DL>"#;
        let nodes = import(html).unwrap();
        let Some(Node::Link { title, .. }) = nodes.first() else {
            panic!("a link was expected: {nodes:?}");
        };
        // Known entities are read; an unknown one, a surrogate and a number out of range stay as
        // written. A non-breaking space is a space.
        assert_eq!(title, "& <> \"'' AB x &bogus; &#xD800; &#99999999;");
    }

    #[test]
    fn a_hostile_file_cannot_overflow_the_stack_or_the_title() {
        // Folders opened a hundred thousand deep: refused, not a crash.
        let deep = "<DL><DT><H3>f</H3>".repeat(100_000);
        assert_eq!(import(&deep), Err(ImportError::TooDeep));
        // The same with lists that name no folder.
        let anonymous = "<DL>".repeat(100_000);
        assert_eq!(import(&anonymous), Err(ImportError::TooDeep));
        // A legal file nests as far as the tree does (the folder it lands in counts too).
        let nested = |folders: usize| {
            format!(
                "<DL>{}{}{}",
                "<DT><H3>f</H3><DL>".repeat(folders),
                r#"<DT><A HREF="https://leaf.example/">leaf</A>"#,
                "</DL>".repeat(folders + 1)
            )
        };
        let nodes = import(&nested(MAX_DEPTH - 2)).unwrap();
        let mut tree = BookmarkTree::new();
        let target = tree.new_folder(ROOT, "Imported").unwrap();
        assert!(tree.add_nodes(target, &nodes).is_ok());
        assert_eq!(import(&nested(MAX_DEPTH - 1)), Err(ImportError::TooDeep));

        // A title of a megabyte is cut to the title limit.
        let huge = format!(
            r#"<DL><DT><A HREF="https://a.example/">{}</A></DL>"#,
            "T".repeat(1_000_000)
        );
        let nodes = import(&huge).unwrap();
        let Some(Node::Link { title, .. }) = nodes.first() else {
            panic!("a link was expected");
        };
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS);
        // So is a folder name, and an address over the limit drops its link.
        let long_url = format!(
            r#"<DL><DT><H3>{}</H3><DL></DL><DT><A HREF="https://a.example/{}">x</A></DL>"#,
            "F".repeat(5_000),
            "p".repeat(5_000)
        );
        let nodes = import(&long_url).unwrap();
        assert_eq!(nodes.len(), 1);
        assert!(
            matches!(&nodes[0], Node::Folder { title, .. } if title.chars().count() == MAX_TITLE_CHARS)
        );

        // Broken markup: tags that never close, stray angle brackets, a comment that never ends.
        for broken in [
            "<A HREF=\"https://a.example/",
            "<<<<<<<<",
            "<!-- never ends <A HREF=\"https://a.example/\">x</A>",
            "<DL><DT><A HREF=\"https://a.example/\">no end",
            "</DL></DL></DL></A></H3>",
            "<script>never closed",
            "<",
            "",
        ] {
            assert!(import(broken).is_ok(), "{broken}");
        }
        // An unmatched quote is scanned once, not once per tag.
        let quotes = "<A HREF=\"".repeat(50_000);
        assert!(import(&quotes).is_ok());
    }

    #[test]
    fn an_import_over_the_node_cap_is_refused() {
        let link = |n: usize| format!(r#"<DT><A HREF="https://a.example/{n}">x</A>"#);
        let at_cap: String = (0..MAX_NODES).map(link).collect();
        assert_eq!(
            import(&format!("<DL>{at_cap}</DL>")).unwrap().len(),
            MAX_NODES
        );
        let over: String = (0..=MAX_NODES).map(link).collect();
        assert_eq!(
            import(&format!("<DL>{over}</DL>")),
            Err(ImportError::TooManyNodes)
        );
        // Folders count too.
        let folders = "<DT><H3>f</H3><DL></DL>".repeat(MAX_NODES + 1);
        assert_eq!(
            import(&format!("<DL>{folders}</DL>")),
            Err(ImportError::TooManyNodes)
        );
        // And a file bigger than a document may be is not read at all.
        let big = " ".repeat(crate::bookmarks::MAX_DOC_BYTES + 1);
        assert_eq!(import(&big), Err(ImportError::TooLarge));
    }

    #[test]
    fn a_real_browsers_export_is_read() {
        let chrome = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<!-- This is an automatically generated file.
     It will be read and overwritten.
     DO NOT EDIT! -->
<META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">
<TITLE>Bookmarks</TITLE>
<H1>Bookmarks</H1>
<DL><p>
    <DT><H3 ADD_DATE="1" LAST_MODIFIED="2" PERSONAL_TOOLBAR_FOLDER="true">Bookmarks bar</H3>
    <DL><p>
        <DT><A HREF="https://www.rust-lang.org/" ADD_DATE="3" ICON="data:image/png;base64,AAAA">Rust</A>
        <DD>A description that is not a title
    </DL><p>
    <DT><H3 ADD_DATE="4">Other</H3>
    <DL><p>
        <DT><A HREF="https://example.com/">Example</A>
    </DL><p>
</DL><p>"#;
        let nodes = import(chrome).unwrap();
        assert_eq!(
            nodes,
            [
                Node::Folder {
                    title: "Bookmarks bar".to_owned(),
                    children: vec![link_node("Rust", "https://www.rust-lang.org/")]
                },
                Node::Folder {
                    title: "Other".to_owned(),
                    children: vec![link_node("Example", "https://example.com/")]
                },
            ]
        );
    }
}
