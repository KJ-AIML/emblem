//! Links other apps hand to Emblem: the part of being a web browser that the system asks of it.
//!
//! macOS offers an app as the default web browser only when its `Info.plist` says it opens `http`
//! and `https` (`CFBundleURLTypes`) and HTML documents (`CFBundleDocumentTypes`, as an alternate
//! handler: opening an `.html` file with Emblem is the person's choice, never Emblem's claim). When
//! such a link or file is opened, AppKit calls `application:openURLs:`, which GPUI turns into
//! `Application::on_open_urls`; the callback has no app context, so it only pushes the text into a
//! channel and `consume` (a task on the main thread) does the work.
//!
//! What opens, and nothing else (`openable`): a page at `http` or `https`, and a local HTML file
//! (`file:///...html`, `.htm`, `.xhtml`, `.xht`; no other host than this machine). A link from
//! another app is outside input: `javascript:`, `data:`, `about:`, Emblem's own `emblem://` pages, a
//! file that is not HTML and a file on another host are dropped (logged, never opened), and one
//! request opens at most `MAX_PER_REQUEST` links, so an app that asks for a thousand cannot bury the
//! window. Each link goes through the same command a click on the sidebar's `+` runs (`tab.new` from
//! the window), so the engine's rules apply to it as to a typed address, and the window comes to the
//! front.

use emblem_primitives::SiteUrl;
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{App, AsyncApp, Entity};
use serde_json::json;

use crate::app::{Browser, with_browser};
use crate::platform::sys::trampoline;

/// The most links one request from another app may open.
pub const MAX_PER_REQUEST: usize = 10;

/// The file extensions a local file may have to be opened (lower case, without the dot).
const HTML_EXTENSIONS: [&str; 4] = ["html", "htm", "xhtml", "xht"];

/// The links in `urls` that Emblem opens, in order, at most `MAX_PER_REQUEST`.
pub fn openable(urls: &[String]) -> Vec<String> {
    urls.iter()
        .filter_map(|text| openable_one(text))
        .take(MAX_PER_REQUEST)
        .collect()
}

/// `text` as the address to open, or `None` when Emblem does not open it.
fn openable_one(text: &str) -> Option<String> {
    #[cfg(windows)]
    let candidate = windows_path_to_file_url(text);
    #[cfg(windows)]
    let raw = candidate.as_deref().unwrap_or(text);
    #[cfg(not(windows))]
    let raw = text;
    let url = SiteUrl::parse(raw).ok()?;
    match url.scheme() {
        "http" | "https" => Some(url.as_str().to_owned()),
        "file" if on_this_machine(url.host_str()) && is_html_file(url.as_str()) => {
            Some(url.as_str().to_owned())
        }
        _ => None,
    }
}

/// Converts a local absolute Windows drive path (`C:\dir\page.html`, `D:/dir/page.htm`, or
/// `\\?\C:\dir\page.html`) into a `file:///C:/...` URL so Windows Explorer "Open with" and default
/// browser shell launches pass through the same `file:` and HTML-extension checks as macOS.
/// Refuses UNC shares (`\\server\share\...`), drive-relative paths (`C:page.html`), and control
/// characters.
#[cfg(windows)]
fn windows_path_to_file_url(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let stripped = trimmed.strip_prefix(r"\\?\").unwrap_or(trimmed);
    let bytes = stripped.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
    {
        return None;
    }
    if stripped.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let drive = char::from(bytes[0]).to_ascii_uppercase();
    let rest = stripped.get(3..)?;
    if rest.is_empty() {
        return None;
    }
    let mut encoded = String::with_capacity(rest.len().saturating_add(16));
    encoded.push_str("file:///");
    encoded.push(drive);
    encoded.push_str(":/");
    for ch in rest.chars() {
        if ch == '\\' {
            encoded.push('/');
        } else if matches!(
            ch,
            '%' | ' ' | '#' | '?' | '[' | ']' | '<' | '>' | '"' | '^' | '`' | '{' | '}' | '|'
        ) {
            let mut buf = [0_u8; 4];
            for b in ch.encode_utf8(&mut buf).as_bytes() {
                encoded.push('%');
                let hi = (b >> 4) & 0x0f;
                let lo = b & 0x0f;
                encoded.push(hex_upper(hi));
                encoded.push(hex_upper(lo));
            }
        } else {
            encoded.push(ch);
        }
    }
    Some(encoded)
}

#[cfg(windows)]
fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'A' + (nibble - 10)),
        _ => '0',
    }
}

/// `file:///x` (no host) and `file://localhost/x` are on this machine; any other host is a share.
fn on_this_machine(host: Option<&str>) -> bool {
    host.is_none_or(|h| h.is_empty() || h.eq_ignore_ascii_case("localhost"))
}

/// Does the path of the `file:` URL `url` end in an HTML extension (the query and the fragment are
/// not part of the path)?
fn is_html_file(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    path.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.ends_with('/') && HTML_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    })
}

/// Filters `urls` through `openable`, logs dropped entries, and opens each accepted URL via
/// `tab.new`. Returns `true` if at least one tab was opened.
fn open_batch(urls: &[String], browser: &Entity<Browser>, cx: &mut App) -> bool {
    let wanted = openable(urls);
    if wanted.len() < urls.len() {
        crate::wiring::log(&format!(
            "links: {} of {} not opened (not a web page or an HTML file here, or too many)",
            urls.len() - wanted.len(),
            urls.len()
        ));
    }
    if wanted.is_empty() {
        return false;
    }
    for url in wanted {
        with_browser(browser, cx, |b, cx| {
            b.ui("tab.new", json!({ "url": url }), cx);
        });
    }
    true
}

/// Opens command-line URLs passed at cold launch on Windows synchronously during `start` (before
/// `ui::window::open`) so WebView2 controller creation and navigation start immediately instead of
/// waiting for the first async executor tick (Issue #53).
#[cfg(windows)]
pub fn open_initial(urls: &[String], browser: &Entity<Browser>, cx: &mut App) {
    let _opened = open_batch(urls, browser, cx);
}

/// Opens, as the requests arrive on `links`, what `openable` lets through: one new tab each, then
/// the window to the front. Runs for the life of the app (the browser is held weakly).
pub fn consume(mut links: UnboundedReceiver<Vec<String>>, browser: &Entity<Browser>, cx: &mut App) {
    let browser = browser.downgrade();
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(urls) = links.next().await {
            let Some(browser) = browser.upgrade() else {
                break;
            };
            cx.update(|cx| {
                trampoline::guard(|| {
                    if open_batch(&urls, &browser, cx) {
                        crate::menu::bring_to_front(cx);
                    }
                });
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(urls: &[&str]) -> Vec<String> {
        openable(&urls.iter().map(|u| (*u).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn web_pages_open_and_keep_their_address() {
        assert_eq!(
            all(&[
                "https://example.com/a?b=1#c",
                "http://127.0.0.1:8080/",
                "HTTPS://Example.com/"
            ]),
            [
                "https://example.com/a?b=1#c",
                "http://127.0.0.1:8080/",
                "https://example.com/"
            ]
        );
    }

    #[test]
    fn local_html_files_open_and_nothing_else_of_the_disk() {
        assert_eq!(
            all(&[
                "file:///Users/jo/page.html",
                "file:///Users/jo/a%20b.HTM?x=1#y",
                "file://localhost/tmp/x.xhtml",
                "file:///tmp/x.xht",
            ])
            .len(),
            4
        );
        for refused in [
            "file:///etc/passwd",
            "file:///Users/jo/notes.txt",
            "file:///Users/jo/.html",
            "file:///Users/jo/dir/",
            "file:///Users/jo/page.html.exe",
            "file://server/share/page.html",
            "file://192.168.1.5/page.html",
        ] {
            assert!(all(&[refused]).is_empty(), "{refused}");
        }
    }

    #[test]
    fn what_is_not_a_web_page_is_never_opened() {
        for refused in [
            "javascript:alert(1)",
            "data:text/html,<b>x</b>",
            "about:blank",
            "emblem://settings",
            "emblem://passwords",
            "ftp://example.com/",
            "mailto:a@b.test",
            "x-man-page://ls",
            "not a url",
            "",
            "   ",
        ] {
            assert!(all(&[refused]).is_empty(), "{refused:?}");
        }
    }

    #[test]
    fn one_bad_link_does_not_stop_the_good_ones_and_the_count_is_capped() {
        assert_eq!(
            all(&[
                "javascript:x",
                "https://a.test/",
                "emblem://history",
                "https://b.test/"
            ]),
            ["https://a.test/", "https://b.test/"]
        );
        let many: Vec<String> = (0..50).map(|i| format!("https://h{i}.test/")).collect();
        let opened = openable(&many);
        assert_eq!(opened.len(), MAX_PER_REQUEST);
        assert_eq!(opened[0], "https://h0.test/", "the first ones, in order");
    }

    #[test]
    #[cfg(windows)]
    fn windows_local_html_paths_convert_and_unsafe_paths_are_refused() {
        assert_eq!(
            all(&[
                r"C:\Users\me\my page.html",
                r"d:\docs\index.HTM",
                r"\\?\C:\dir\x#1.xhtml",
                "E:/web/doc.xht",
            ]),
            [
                "file:///C:/Users/me/my%20page.html",
                "file:///D:/docs/index.HTM",
                "file:///C:/dir/x%231.xhtml",
                "file:///E:/web/doc.xht",
            ]
        );
        for refused in [
            r"C:\Windows\win.ini",
            r"C:\Users\me\notes.txt",
            r"C:\Users\me\page.html.exe",
            r"C:\Users\me\.html",
            r"C:relative.html",
            r"\\server\share\page.html",
            r"\\?\UNC\server\share\page.html",
            "page.html",
            "YES",
        ] {
            assert!(all(&[refused]).is_empty(), "{refused:?}");
        }
    }
}
