//! `render`: an article as the HTML of a reader page, from one fixed template.
//!
//! The article is data (`extract`), and the page is built the one way: every piece of text goes
//! through `escape` (`& < > " '` become entities), whatever it is written into, and nothing the page
//! sent is markup. A block is one of a few tags; an image is `<img src alt>` and only if its
//! address is `http` or `https` (checked here again: an `Article` is public data); there is no
//! link, no `style`, `class` or `id` of the page's, no script. The head carries a
//! `Content-Security-Policy` that allows nothing but `http(s)` images and the template's own
//! style, and a no-referrer policy so an image's server is not told which article it is in.

use super::{Article, Block, MAX_RENDERED_BYTES, ReaderTheme};

/// The reader page's security policy: no script, no frame, no connection, no font; images over
/// `http` and `https`, and the template's own style.
pub const CSP: &str = "default-src 'none'; img-src http: https:; style-src 'unsafe-inline'";

/// The longest title and byline written, in characters.
const HEAD_CHARS: usize = 500;

const LIGHT: &str = ":root{--bg:#fbfaf7;--fg:#1d1d1f;--dim:#6b6b70;--rule:#d9d6cf;--code:#efece5}";
const DARK: &str = ":root{--bg:#1c1c1e;--fg:#e6e6e8;--dim:#98989d;--rule:#3a3a3c;--code:#2a2a2d}";

/// The rules every theme shares.
const BASE_CSS: &str = "\
html{background:var(--bg)}\
body{margin:0;color:var(--fg);font:18px/1.65 \"New York\",Georgia,\"Times New Roman\",serif;-webkit-text-size-adjust:100%}\
main{max-width:42rem;margin:0 auto;padding:3rem 1.25rem 5rem}\
h1{font:700 2rem/1.2 -apple-system,system-ui,sans-serif;margin:0 0 .5rem}\
h2,h3,h4,h5,h6{font:650 1.35rem/1.3 -apple-system,system-ui,sans-serif;margin:2.2rem 0 .6rem}\
h3{font-size:1.15rem}h4,h5,h6{font-size:1rem}\
.byline{color:var(--dim);font:.9rem/1.4 -apple-system,system-ui,sans-serif;margin:0 0 2rem}\
p{margin:0 0 1.1rem;white-space:pre-line}\
blockquote{margin:1.4rem 0;padding:0 0 0 1rem;border-left:3px solid var(--rule);color:var(--dim);white-space:pre-line}\
ul,ol{margin:0 0 1.1rem;padding-left:1.5rem}li{margin:.25rem 0;white-space:pre-line}\
pre{background:var(--code);padding:.8rem 1rem;overflow:auto;font:.85rem/1.5 ui-monospace,Menlo,monospace;border-radius:6px}\
img{max-width:100%;height:auto;display:block;margin:1.4rem auto;border-radius:4px}";

/// `text` with `& < > " '` written as entities: the one way any text goes into the page.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    escape_into(&mut out, text);
    out
}

fn escape_into(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

/// The style element's content for `theme`.
fn css(theme: ReaderTheme) -> String {
    let colours = match theme {
        ReaderTheme::Auto => format!(
            "{LIGHT}:root{{color-scheme:light dark}}@media (prefers-color-scheme: dark){{{DARK}}}"
        ),
        ReaderTheme::Light => format!("{LIGHT}:root{{color-scheme:light}}"),
        ReaderTheme::Dark => format!("{DARK}:root{{color-scheme:dark}}"),
    };
    format!("{colours}{BASE_CSS}")
}

/// What follows the blocks.
const TAIL: &str = "</article>\n</main>\n</body>\n</html>\n";

/// The text of a block's tag, with its content escaped; `None` for a block that is not written
/// (an image whose address is not `http(s)`).
fn block_html(block: &Block) -> Option<String> {
    let mut out = String::new();
    match block {
        Block::Heading { level, text } => {
            let n = (*level).clamp(2, 6);
            out.push_str(&format!("<h{n}>"));
            escape_into(&mut out, text);
            out.push_str(&format!("</h{n}>"));
        }
        Block::Paragraph(text) => {
            out.push_str("<p>");
            escape_into(&mut out, text);
            out.push_str("</p>");
        }
        Block::Quote(text) => {
            out.push_str("<blockquote>");
            escape_into(&mut out, text);
            out.push_str("</blockquote>");
        }
        Block::Preformatted(text) => {
            out.push_str("<pre>");
            escape_into(&mut out, text);
            out.push_str("</pre>");
        }
        Block::Image { src, alt } => {
            if !matches!(src.scheme(), "http" | "https") {
                return None;
            }
            out.push_str("<img src=\"");
            escape_into(&mut out, src.as_str());
            out.push_str("\" alt=\"");
            escape_into(&mut out, alt);
            out.push_str("\">");
        }
        // Items are grouped into lists by `render`.
        Block::ListItem { text, .. } => {
            out.push_str("<li>");
            escape_into(&mut out, text);
            out.push_str("</li>");
        }
    }
    Some(out)
}

/// `text` cut to `max` characters.
fn short(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// The reader page for `article`, at most `MAX_RENDERED_BYTES`: blocks that would not fit are left
/// out (the page always ends with its closing tags).
pub fn render(article: &Article, theme: ReaderTheme) -> String {
    let title = escape(&short(&article.title, HEAD_CHARS));
    let mut out = String::new();
    out.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str(&format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\">\n"
    ));
    out.push_str("<meta name=\"referrer\" content=\"no-referrer\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    out.push_str(&format!("<title>{title}</title>\n"));
    out.push_str(&format!("<style>{}</style>\n", css(theme)));
    out.push_str("</head>\n<body>\n<main>\n<article>\n<header>\n");
    out.push_str(&format!("<h1>{title}</h1>\n"));
    if let Some(byline) = article.byline.as_deref().filter(|b| !b.trim().is_empty()) {
        out.push_str(&format!(
            "<p class=\"byline\">{}</p>\n",
            escape(&short(byline, HEAD_CHARS))
        ));
    }
    out.push_str("</header>\n");

    // The list the previous block opened, if one is open: `Some(ordered)`.
    let mut list: Option<bool> = None;
    for block in &article.blocks {
        let Some(html) = block_html(block) else {
            continue;
        };
        let wants = match block {
            Block::ListItem { ordered, .. } => Some(*ordered),
            _ => None,
        };
        // What closing the open list and opening the next one adds to this block.
        let close = list
            .filter(|_| list != wants)
            .map_or("", |o| if o { "</ol>" } else { "</ul>" });
        let open = wants
            .filter(|_| list != wants)
            .map_or("", |o| if o { "<ol>" } else { "<ul>" });
        // Room for this block, the lists' tags and, whatever follows, the closing tags.
        let needed = out.len() + close.len() + open.len() + html.len() + "</ol>".len() + TAIL.len();
        if needed > MAX_RENDERED_BYTES {
            break;
        }
        out.push_str(close);
        out.push_str(open);
        out.push_str(&html);
        list = wants;
    }
    if let Some(ordered) = list {
        out.push_str(if ordered { "</ol>" } else { "</ul>" });
    }
    out.push('\n');
    out.push_str(TAIL);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_writes_the_five_characters_as_entities() {
        assert_eq!(
            escape("a & b < c > d \" e ' f"),
            "a &amp; b &lt; c &gt; d &quot; e &#39; f"
        );
        // Escaping is not idempotent on purpose: text that already looks escaped is text.
        assert_eq!(escape("&amp;"), "&amp;amp;");
        assert_eq!(escape("plain text é 日本"), "plain text é 日本");
        assert_eq!(escape(""), "");
    }

    #[test]
    fn the_security_policy_is_the_one_the_design_names() {
        assert_eq!(
            CSP,
            "default-src 'none'; img-src http: https:; style-src 'unsafe-inline'"
        );
    }

    #[test]
    fn the_style_is_the_themes_and_nothing_else() {
        let auto = css(ReaderTheme::Auto);
        assert!(auto.contains("@media (prefers-color-scheme: dark)"));
        assert!(auto.contains("--bg:#fbfaf7") && auto.contains("--bg:#1c1c1e"));
        assert!(!css(ReaderTheme::Light).contains("prefers-color-scheme"));
        assert!(css(ReaderTheme::Dark).contains("--bg:#1c1c1e"));
        // Nothing in it can load anything: no `url(`, no `@import`.
        for theme in [ReaderTheme::Auto, ReaderTheme::Light, ReaderTheme::Dark] {
            let css = css(theme);
            assert!(!css.contains("url(") && !css.contains("@import"));
        }
    }
}
