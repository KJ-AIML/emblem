//! `interpret`: what the person typed in the address field, as "go to this URL" or "search".
//!
//! The rules, in order, on the text with its blanks trimmed:
//! 1. Nothing left: `Empty`.
//! 2. It starts with Emblem's own scheme (`emblem:`, any case): it is one of Emblem's pages
//!    (`emblem://history`, as `SiteUrl::parse` knows them) or `UnknownPage`, never a search, so
//!    a mistyped page name is not sent to a search engine. `UnknownPage` carries the name that
//!    was typed for the person to be told (`emblem://nonsense` is `nonsense`; `emblem://` alone,
//!    or a name with nothing readable in it, is an empty name): only ASCII letters, digits, `-`,
//!    `_` and `.` are kept, in lower case, and at most `MAX_PAGE_NAME_CHARS` of them, `…` after a
//!    cut. Blanks after a known page (`emblem://history?q=a b`) are escaped by the URL parser.
//! 3. It starts with another scheme (`word:`) that is not a `host:port`: it is a URL or a search.
//!    It is a URL only when `SiteUrl::parse` takes it, so `javascript:`, `data:`, `mailto:` and
//!    `ftp:` text is searched for, never opened. Blanks are allowed inside only for `http`,
//!    `https` and `file`, where the URL parser escapes them (a path with a space); `about:` text
//!    with a blank is a search.
//! 4. Otherwise it looks like a host when it has no blanks, no `@` before the first `/`, `?` or
//!    `#`, and one of these holds: the host is an IP literal (`192.168.1.1`, `[::1]`); it is
//!    `localhost` or a name under a special-use or private-network suffix (`.localhost`,
//!    `.local`, `.test`, `.internal`, `.lan`, `.home.arpa`, and `home.arpa` itself); it has a
//!    port; or it has two labels or more and its suffix is in the public suffix list (the `psl`
//!    crate, compiled in; `rust.rs` yes, `a.b` and `index.html` no). Then it is a URL, with
//!    `https://` put in front; with `http://` for IP literals, local names and ports, because a
//!    development server rarely has a certificate (`:443` is `https`).
//! 5. Anything else is a search.
//!
//! The search URL comes from `SearchEngine::query_url`. A typed name is never sent anywhere by
//! this module: it only builds a `SiteUrl`.

use emblem_blueprint::SearchEngine;
use emblem_primitives::SiteUrl;

/// What to do with what was typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    /// Open this URL (credentials in it, if typed, are kept for the navigation).
    Go(SiteUrl),
    /// Search for `query` (the trimmed text); `url` is the engine's results page.
    Search { query: String, url: SiteUrl },
    /// `emblem:` text that is none of Emblem's pages (rule 2 of the module docs): nothing is
    /// opened or sent anywhere. `name` is what was typed after `emblem://`, made safe to show
    /// (empty for `emblem://` alone).
    UnknownPage { name: String },
    /// Nothing typed.
    Empty,
}

/// The longest page name an `UnknownPage` carries, in characters (before the `…` of a cut).
pub const MAX_PAGE_NAME_CHARS: usize = 32;

/// Emblem's own scheme, as typed text starts with it (`emblem:`).
const OWN_SCHEME: &str = "emblem";

/// Reads `input` as the rules in the module docs say, searching with `engine`.
pub fn interpret(input: &str, engine: SearchEngine) -> Intent {
    let text = input.trim();
    if text.is_empty() {
        return Intent::Empty;
    }
    if is_own_scheme(text) {
        return match SiteUrl::parse(text) {
            Ok(url) if url.is_internal() => Intent::Go(url),
            _ => Intent::UnknownPage {
                name: page_name(text),
            },
        };
    }
    match as_url(text) {
        Some(url) => Intent::Go(url),
        None => search(text, engine),
    }
}

/// Does `text` (trimmed) start with `emblem:`, in any case, other than as the host `emblem` with
/// a port (`emblem:8080`, rule 4)?
fn is_own_scheme(text: &str) -> bool {
    scheme_len(text).is_some_and(|len| {
        text.get(..len)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case(OWN_SCHEME))
            && text.get(len + 1..).is_some_and(|rest| !port_follows(rest))
    })
}

/// The page name in `emblem:` text that is no page (rule 2): what follows the scheme and its
/// slashes, up to a path, query, fragment, port or blank, after any `user@`; only the characters a page
/// name can have, in lower case, cut at `MAX_PAGE_NAME_CHARS` with `…`.
fn page_name(text: &str) -> String {
    let after = text.get(OWN_SCHEME.len() + 1..).unwrap_or("");
    let after = after.trim_start_matches(['/', '\\']);
    let authority = after
        .split(|c: char| matches!(c, '/' | '\\' | '?' | '#') || c.is_whitespace())
        .next()
        .unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    let mut kept = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .map(|c| c.to_ascii_lowercase());
    let mut name: String = kept.by_ref().take(MAX_PAGE_NAME_CHARS).collect();
    if kept.next().is_some() {
        name.push('\u{2026}');
    }
    name
}

fn search(text: &str, engine: SearchEngine) -> Intent {
    match SiteUrl::parse(&engine.query_url(text)) {
        Ok(url) => Intent::Search {
            query: text.to_owned(),
            url,
        },
        // Every engine's `query_url` is an `https` URL, so this is not reachable (a test runs
        // each engine). If it ever happened, doing nothing is safer than guessing a page.
        Err(_) => Intent::Empty,
    }
}

/// `text` (trimmed, not empty) as a page, if rules 3 and 4 of the module docs make it one.
fn as_url(text: &str) -> Option<SiteUrl> {
    match scheme_len(text) {
        Some(len) if !port_follows(text.get(len + 1..)?) => explicit_url(text),
        _ => typed_host(text),
    }
}

/// The length of a leading `scheme` (`[A-Za-z][A-Za-z0-9+.-]*`) that a `:` follows.
fn scheme_len(text: &str) -> Option<usize> {
    let end = text.find(':')?;
    let scheme = text.get(..end)?;
    let mut bytes = scheme.bytes();
    let first_ok = bytes.next().is_some_and(|b| b.is_ascii_alphabetic());
    let rest_ok = bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'));
    (first_ok && rest_ok).then_some(end)
}

/// Is `after_colon` a port (`3000`, `3000/path`, `3000?q`) rather than the rest of a URL? It is
/// when digits come first and then end the text or a path, query or fragment starts.
fn port_follows(after_colon: &str) -> bool {
    let digits = after_colon.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0
        && after_colon
            .get(digits..)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
}

/// A URL typed with its scheme: the URL parser decides, and the scheme must be on the allow
/// list (`SiteUrl::parse` checks). Blanks are kept for the schemes whose paths can hold them.
fn explicit_url(text: &str) -> Option<SiteUrl> {
    let url = SiteUrl::parse(text).ok()?;
    let has_blank = text.chars().any(char::is_whitespace);
    let escapes_blanks = ["http:", "https:", "file:"]
        .iter()
        .any(|scheme| url.as_str().starts_with(scheme));
    if has_blank && !escapes_blanks {
        return None;
    }
    Some(url)
}

/// Text typed without a scheme, read as a host (rule 4 of the module docs).
fn typed_host(text: &str) -> Option<SiteUrl> {
    if text.chars().any(char::is_whitespace) {
        return None;
    }
    let authority = text.split(['/', '?', '#', '\\']).next().unwrap_or(text);
    if authority.contains('@') {
        return None;
    }
    let (host, port) = split_port(authority)?;
    // A percent escape in a host is decoded by the URL parser (`ex%61mple.com`); a typed name
    // has no reason to carry one.
    if host.is_empty() || host.contains('%') {
        return None;
    }
    // The URL parser checks the rest and punycodes the host (`bücher.de`).
    let https = SiteUrl::parse(&format!("https://{text}")).ok()?;
    let normal = https.host_str()?;
    let plain_http = if host.starts_with('[') || is_ipv4(host) {
        true
    } else {
        // `1.2` would become 1.0.0.2 in the URL parser; only a dotted quad is an address here.
        if ends_in_number(host) || !is_dns_name(normal) {
            return None;
        }
        if is_local_name(normal) || port.is_some() {
            true
        } else if has_known_suffix(normal) {
            false
        } else {
            return None;
        }
    };
    if plain_http && port != Some("443") {
        SiteUrl::parse(&format!("http://{text}")).ok()
    } else {
        Some(https)
    }
}

/// Splits `host[:port]`, where an IPv6 literal keeps its brackets. `None` for a port that is not
/// digits, a stray colon or an unclosed bracket.
fn split_port(authority: &str) -> Option<(&str, Option<&str>)> {
    if authority.starts_with('[') {
        let close = authority.find(']')?;
        let host = authority.get(..=close)?;
        return match authority.get(close + 1..)? {
            "" => Some((host, None)),
            rest => Some((
                host,
                Some(rest.strip_prefix(':').filter(|p| all_digits(p))?),
            )),
        };
    }
    match authority.rsplit_once(':') {
        None => Some((authority, None)),
        Some((host, port)) if all_digits(port) && !host.contains(':') => Some((host, Some(port))),
        Some(_) => None,
    }
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Four decimal numbers from 0 to 255, no leading zeros (the URL parser reads those as octal).
fn is_ipv4(host: &str) -> bool {
    let mut parts = 0;
    for part in host.split('.') {
        parts += 1;
        let plain = all_digits(part) && part.len() <= 3 && (part == "0" || !part.starts_with('0'));
        if !plain || part.parse::<u8>().is_err() {
            return false;
        }
    }
    parts == 4
}

/// The last label is all digits (`3.14`, `12`, `1.2.3`): the URL standard calls that an
/// address, and it is not one we accept.
fn ends_in_number(host: &str) -> bool {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    all_digits(trimmed.rsplit('.').next().unwrap_or(trimmed))
}

/// Letters, digits, `-` and `_` in labels of 1 to 63 bytes that do not start or end with `-`,
/// with at most one dot at the end. `host` is the normalised one: ASCII, punycode for IDNs.
fn is_dns_name(host: &str) -> bool {
    let name = host.strip_suffix('.').unwrap_or(host);
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// Names that are never on the public internet: `localhost` and what sits under the special-use
/// and private-network suffixes (RFC 6761 `.test` and `.localhost`, RFC 6762 `.local`, RFC 8375
/// `.home.arpa`, and the `.internal` and `.lan` that clouds and home routers use). None is in the
/// public suffix list, so without this a typed `router.lan` would be a search.
fn is_local_name(host: &str) -> bool {
    const SUFFIXES: [&str; 6] = [
        ".localhost",
        ".local",
        ".test",
        ".internal",
        ".lan",
        ".home.arpa",
    ];
    let name = host.strip_suffix('.').unwrap_or(host);
    name == "localhost"
        || name == "home.arpa"
        || SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

/// Two labels or more, and the last ones are in the public suffix list (ICANN or private).
fn has_known_suffix(host: &str) -> bool {
    let name = host.strip_suffix('.').unwrap_or(host);
    name.contains('.') && psl::suffix(name.as_bytes()).is_some_and(|suffix| suffix.is_known())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DDG: SearchEngine = SearchEngine::DuckDuckGo;

    enum Want {
        Go(&'static str),
        Search,
        Empty,
    }
    use Want::*;

    /// Task 17: the Public Suffix List is compiled in (through `psl`) and is MPL-2.0, so the
    /// notices name it and carry the licence's full text; and the notices carry the licence texts
    /// the crates ship (generated by `scripts/notices.sh`).
    #[test]
    fn the_notices_carry_the_public_suffix_list_and_the_licence_texts() {
        const NOTICES: &str = include_str!("../../../../THIRD_PARTY_NOTICES.md");
        const LOCK: &str = include_str!("../../../../Cargo.lock");
        // A `## ` section of the notices, up to the next one.
        let section = |title: &str| -> &str {
            let Some(at) = NOTICES.find(&format!("\n## {title}\n")) else {
                return "";
            };
            let body = &NOTICES[at + title.len() + 4..];
            body.find("\n## ").map_or(body, |end| &body[..end])
        };
        // The Public Suffix List notice names the copy compiled in: the `psl` crate at the version
        // in Cargo.lock, its `data/rules.txt` (Task 17a fix round 1, m-4).
        let psl = section("Public Suffix List");
        assert!(!psl.is_empty(), "no Public Suffix List notice");
        let version = LOCK
            .split("[[package]]")
            .find(|p| p.contains("\nname = \"psl\"\n"))
            .and_then(|p| p.split("version = \"").nth(1))
            .and_then(|v| v.split('"').next())
            .unwrap_or("no psl in Cargo.lock");
        assert!(psl.contains(&format!("`psl` {version}")), "{psl}");
        assert!(psl.contains("data/rules.txt") && psl.contains("https://publicsuffix.org/"));
        assert!(psl.contains("\"Standard licence texts\""));
        // The section it points to holds the MPL-2.0 text itself, and the Apache-2.0 one (m-5): a
        // generated copy elsewhere in the file does not count.
        let standard = section("Standard licence texts");
        let mpl = standard
            .split("\n### ")
            .find(|s| s.starts_with("Mozilla Public License 2.0\n"))
            .unwrap_or("");
        for line in [
            "Mozilla Public License Version 2.0",
            "1. Definitions",
            "Exhibit A - Source Code Form License Notice",
        ] {
            assert!(
                mpl.contains(line),
                "the hand-kept MPL-2.0 text lacks {line:?}"
            );
        }
        let apache = standard
            .split("\n### ")
            .find(|s| s.starts_with("Apache License 2.0\n"))
            .unwrap_or("");
        assert!(apache.contains("TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION"));
        assert!(NOTICES.contains("<!-- BEGIN GENERATED: licence texts -->"));
        assert!(
            NOTICES.contains("Used by: psl 2."),
            "the psl crate's own licence file"
        );
    }

    #[test]
    fn interpret_edge_table() {
        let table: &[(&str, Want)] = &[
            ("localhost:3000", Go("http://localhost:3000/")),
            ("192.168.1.1", Go("http://192.168.1.1/")),
            ("foo.local", Go("http://foo.local/")),
            ("foo.test", Go("http://foo.test/")),
            ("app.localhost", Go("http://app.localhost/")),
            ("router.lan", Go("http://router.lan/")),
            ("nas.home.arpa", Go("http://nas.home.arpa/")),
            ("svc.internal", Go("http://svc.internal/")),
            ("what is rust?", Search),
            ("rust.rs", Go("https://rust.rs/")),
            ("a.b", Search),
            (
                "http://user:pass@host.com",
                Go("http://user:pass@host.com/"),
            ),
            ("bücher.de", Go("https://xn--bcher-kva.de/")),
            ("?", Search),
            ("  ", Empty),
            ("file:///tmp/x.html", Go("file:///tmp/x.html")),
            ("javascript:alert(1)", Search),
        ];
        for (input, want) in table {
            let got = interpret(input, DDG);
            match (want, &got) {
                (Go(url), Intent::Go(u)) => assert_eq!(u.as_str(), *url, "{input:?}"),
                (Search, Intent::Search { query, url }) => {
                    assert_eq!(query, input.trim(), "{input:?}");
                    assert_eq!(url.as_str(), DDG.query_url(input.trim()), "{input:?}");
                }
                (Empty, Intent::Empty) => {}
                _ => panic!("{input:?}: wanted another intent, got {got:?}"),
            }
        }
    }

    #[test]
    fn typed_credentials_are_kept_for_navigation_and_hidden_for_display() {
        let Intent::Go(u) = interpret("http://user:pass@host.com", DDG) else {
            panic!("not a Go");
        };
        assert_eq!(u.as_str(), "http://user:pass@host.com/");
        assert_eq!(u.display_without_credentials(), "http://host.com/");
        assert!(!u.display_without_credentials().contains("user:pass"));
        assert!(!format!("{u:?}").contains("pass"));
    }

    fn go(input: &str) -> String {
        match interpret(input, DDG) {
            Intent::Go(u) => u.as_str().to_owned(),
            other => format!("not a Go: {other:?}"),
        }
    }

    fn is_search(input: &str) -> bool {
        matches!(interpret(input, DDG), Intent::Search { .. })
    }

    #[test]
    fn trims_and_ignores_case_in_the_host() {
        assert_eq!(go("  rust.rs \n"), "https://rust.rs/");
        assert_eq!(go("RUST.RS/Learn"), "https://rust.rs/Learn");
        assert_eq!(go("HTTPS://Example.COM/A"), "https://example.com/A");
    }

    #[test]
    fn paths_queries_and_fragments_follow_the_host() {
        assert_eq!(go("rust.rs/learn"), "https://rust.rs/learn");
        assert_eq!(go("rust.rs?q=1"), "https://rust.rs/?q=1");
        assert_eq!(go("rust.rs#top"), "https://rust.rs/#top");
        assert_eq!(
            go("localhost:3000/a/b?c=d"),
            "http://localhost:3000/a/b?c=d"
        );
        assert_eq!(
            go("https://rust-lang.org/learn?x=1#y"),
            "https://rust-lang.org/learn?x=1#y"
        );
    }

    #[test]
    fn local_names_ip_literals_and_ports_use_http() {
        assert_eq!(go("localhost"), "http://localhost/");
        assert_eq!(go("app.localhost"), "http://app.localhost/");
        assert_eq!(go("127.0.0.1:8080"), "http://127.0.0.1:8080/");
        assert_eq!(go("[::1]"), "http://[::1]/");
        assert_eq!(go("[::1]:8080/x"), "http://[::1]:8080/x");
        assert_eq!(go("printer.local:631"), "http://printer.local:631/");
        // A port on a public name: a development or admin port, so http.
        assert_eq!(go("example.com:8080"), "http://example.com:8080/");
        assert_eq!(go("myserver:3000"), "http://myserver:3000/");
        // 443 is https, whatever the name.
        assert_eq!(go("example.com:443"), "https://example.com/");
        assert_eq!(go("localhost:443"), "https://localhost/");
    }

    #[test]
    fn special_use_dev_names_are_http_hosts() {
        // RFC 6761 / 6762 / 8375 and the common private-network names: never on the public
        // suffix list, always somebody's own machine, so a typed one is a page, not a search.
        for name in [
            "foo.test",
            "app.localhost",
            "router.lan",
            "nas.home.arpa",
            "svc.internal",
            "a.b.test",
            "ip-10-0-0-1.ec2.internal",
            "FOO.TEST",
        ] {
            let lower = name.to_ascii_lowercase();
            assert_eq!(go(name), format!("http://{lower}/"), "{name}");
            assert_eq!(
                go(&format!("{name}/x?y=1#z")),
                format!("http://{lower}/x?y=1#z")
            );
            assert_eq!(go(&format!("{name}:8080")), format!("http://{lower}:8080/"));
            // 443 is https, as for any name.
            assert_eq!(go(&format!("{name}:443")), format!("https://{lower}/"));
        }
        // The zone itself, and a trailing dot.
        assert_eq!(go("home.arpa"), "http://home.arpa/");
        assert_eq!(go("foo.test."), "http://foo.test./");
        // A scheme the person typed is kept.
        assert_eq!(go("https://foo.test"), "https://foo.test/");
        // Only the whole last label counts, and one label alone is a word.
        for text in [
            "test",
            "lan",
            "internal",
            "arpa",
            "localhost.com.x",
            "foo.testing",
            "foo.lan.x",
            "foo.internals",
            "bad..test",
            "-a.test",
            "a b.test",
            "me@foo.test",
        ] {
            assert!(is_search(text), "{text}");
        }
        // `.arpa` itself is a real top-level domain: only `home.arpa` is the home-network zone.
        assert_eq!(go("foo.arpa"), "https://foo.arpa/");
        assert_eq!(go("mytest.com"), "https://mytest.com/");
        assert_eq!(go("latest.test.com"), "https://latest.test.com/");
        assert_eq!(go("web.lan.example.com"), "https://web.lan.example.com/");
        assert_eq!(
            go("my.home.arpa.example.org"),
            "https://my.home.arpa.example.org/"
        );
    }

    #[test]
    fn a_public_suffix_makes_a_host() {
        assert_eq!(go("example.com"), "https://example.com/");
        assert_eq!(go("www.example.co.uk"), "https://www.example.co.uk/");
        // Private suffixes count: people type these as they are.
        assert_eq!(go("github.io"), "https://github.io/");
        assert_eq!(go("my.vercel.app"), "https://my.vercel.app/");
        // An internationalised name is punycoded for the suffix check and for the URL.
        assert_eq!(go("münchen.de"), "https://xn--mnchen-3ya.de/");
        // Not a suffix: a file name, a version number, a made-up word.
        for text in ["index.html", "notes.txt", "a.b", "foo.bar.baz", "v1.2.x"] {
            assert!(is_search(text), "{text}");
        }
        // One label is a word, even when it is a suffix.
        for text in ["com", "rust", "hello", "notlocalhost"] {
            assert!(is_search(text), "{text}");
        }
    }

    #[test]
    fn numbers_that_are_not_ip_addresses_are_searches() {
        for text in [
            "3.14",
            "1.2.3",
            "12:30",
            "1.2.3.4.5",
            "256.1.1.1",
            "192.168.01.1",
            "10",
        ] {
            assert!(is_search(text), "{text}");
        }
        assert_eq!(go("10.0.0.1"), "http://10.0.0.1/");
        assert_eq!(go("0.0.0.0"), "http://0.0.0.0/");
    }

    #[test]
    fn broken_hosts_are_searches() {
        for text in [
            "foo..com",
            ".com",
            "-.com",
            "exa mple.com",
            "example.com:",
            "example.com:abc",
            "[::1",
            "[nope]",
            "::1",
            "example.com:99999",
            "ex%61mple.com",
            "a*b.com",
        ] {
            assert!(is_search(text), "{text}");
        }
    }

    #[test]
    fn text_with_blanks_is_a_search() {
        for text in [
            "what is rust?",
            "rust.rs is nice",
            "rust.rs/a b",
            "localhost:3000 now",
            "a b",
        ] {
            assert!(is_search(text), "{text}");
        }
    }

    #[test]
    fn a_typed_email_address_is_a_search_not_a_login() {
        for text in [
            "me@example.com",
            "mailto:me@example.com",
            "user:pw@example.com",
        ] {
            assert!(is_search(text), "{text}");
        }
    }

    #[test]
    fn schemes_off_the_allow_list_are_searches() {
        for text in [
            "javascript:alert(1)",
            "JAVASCRIPT:alert(1)",
            "  javascript:alert(1)",
            "data:text/html,<b>hi</b>",
            "ftp://example.com/",
            "blob:https://example.com/x",
            "view-source:https://example.com/",
            "ws://example.com/",
            "mailto:me@example.com",
            "std::fs",
            "note: buy milk",
        ] {
            assert!(is_search(text), "{text}");
        }
    }

    #[test]
    fn schemes_on_the_allow_list_are_urls() {
        assert_eq!(go("about:blank"), "about:blank");
        assert_eq!(go("http://example.com"), "http://example.com/");
        assert_eq!(go("HTTP://example.com"), "http://example.com/");
        // The URL parser repairs a missing slash.
        assert_eq!(go("http:/example.com"), "http://example.com/");
        assert_eq!(
            go("file:///Users/me/My Docs/a.html"),
            "file:///Users/me/My%20Docs/a.html"
        );
        assert_eq!(go("https://example.com/a b"), "https://example.com/a%20b");
        // Blanks in `about:` text mean a sentence, not a page.
        assert!(is_search("about: how to cook rice"));
        // A scheme with nothing after it is not a page.
        assert!(is_search("https://"));
        assert!(is_search("http://exa mple.com"));
    }

    fn unknown(input: &str) -> Option<String> {
        match interpret(input, DDG) {
            Intent::UnknownPage { name } => Some(name),
            _ => None,
        }
    }

    /// QA F-E: `emblem://nonsense` and `emblem://` went to the search engine.
    #[test]
    fn emblem_text_is_never_a_search() {
        for engine in [SearchEngine::DuckDuckGo, SearchEngine::Google] {
            for text in [
                "emblem://nonsense",
                "emblem://",
                "emblem:",
                "EMBLEM://Nonsense",
                "  emblem://newtab  ",
                "emblem:history",
                "emblem:///history",
                "emblem://history.evil.example",
                "emblem://u:p@settings",
                "emblem://history:80",
                "emblem://no such page",
                "emblem://hist ory",
            ] {
                let got = interpret(text, engine);
                assert!(
                    matches!(got, Intent::UnknownPage { .. }),
                    "{text:?} with {engine:?}: {got:?}"
                );
            }
        }
    }

    #[test]
    fn an_unknown_page_carries_the_typed_name_made_safe() {
        assert_eq!(unknown("emblem://nonsense").as_deref(), Some("nonsense"));
        assert_eq!(
            unknown("EMBLEM://NonSense/x?y#z").as_deref(),
            Some("nonsense")
        );
        assert_eq!(unknown("emblem://newtab").as_deref(), Some("newtab"));
        assert_eq!(unknown("emblem:history").as_deref(), Some("history"));
        // `emblem://` alone, and a name with nothing readable in it, is an empty name.
        for bare in [
            "emblem://",
            "emblem:",
            "emblem:///",
            "emblem://<>\"\u{202e}",
        ] {
            assert_eq!(unknown(bare).as_deref(), Some(""), "{bare:?}");
        }
        // Credentials and a port are never part of the name; nor are blanks and what follows.
        assert_eq!(unknown("emblem://u:secret@nope").as_deref(), Some("nope"));
        assert_eq!(unknown("emblem://nope:8080").as_deref(), Some("nope"));
        assert_eq!(unknown("emblem://no such page").as_deref(), Some("no"));
        // Only letters, digits, `-`, `_` and `.`: no markup, no direction marks, no newlines.
        assert_eq!(
            unknown("emblem://a<b>c\u{202e}d\u{200b}\u{e9}-f_g.h").as_deref(),
            Some("abcd-f_g.h")
        );
        // The length is capped, and a cut is marked.
        let long = format!("emblem://{}", "x".repeat(500));
        let name = unknown(&long).unwrap_or_default();
        assert_eq!(name.chars().count(), MAX_PAGE_NAME_CHARS + 1);
        assert!(name.ends_with('\u{2026}'));
        let exact = format!("emblem://{}", "y".repeat(MAX_PAGE_NAME_CHARS));
        assert_eq!(unknown(&exact), Some("y".repeat(MAX_PAGE_NAME_CHARS)));
    }

    #[test]
    fn emblem_pages_still_open() {
        for page in [
            "history",
            "bookmarks",
            "downloads",
            "settings",
            "hidden",
            "passwords",
            "welcome",
        ] {
            assert_eq!(go(&format!("emblem://{page}")), format!("emblem://{page}"));
            assert_eq!(
                go(&format!("Emblem://{}", page.to_ascii_uppercase())),
                format!("emblem://{page}")
            );
        }
        assert_eq!(go("emblem://reader?tab=3"), "emblem://reader?tab=3");
        // Blanks after a known page are escaped, not a reason to search.
        assert_eq!(go("emblem://history?q=a b"), "emblem://history?q=a%20b");
        // `emblem` as a host with a port is a host, as any other name is (rule 4).
        assert_eq!(go("emblem:8080"), "http://emblem:8080/");
        // A word that only starts like the scheme is not it.
        assert!(is_search("emblems: a history"));
        assert!(is_search("emblem browser"));
    }

    #[test]
    fn empty_and_blank_input_is_empty() {
        for text in ["", " ", "\t\n", "\u{3000}"] {
            assert_eq!(interpret(text, DDG), Intent::Empty, "{text:?}");
        }
    }

    #[test]
    fn a_search_carries_the_trimmed_query_and_the_engines_url() {
        let Intent::Search { query, url } = interpret("  rust & cargo  ", SearchEngine::Google)
        else {
            panic!("not a Search");
        };
        assert_eq!(query, "rust & cargo");
        assert_eq!(
            url.as_str(),
            "https://www.google.com/search?q=rust+%26+cargo"
        );
    }

    #[test]
    fn every_engine_gives_a_search_url() {
        for engine in [
            SearchEngine::DuckDuckGo,
            SearchEngine::Google,
            SearchEngine::Bing,
            SearchEngine::Kagi,
            SearchEngine::Brave,
            SearchEngine::Ecosia,
            SearchEngine::Startpage,
        ] {
            for text in ["rust", "?", "a&b=c d", "café #1", "javascript:void(0)"] {
                let Intent::Search { query, url } = interpret(text, engine) else {
                    panic!("{text:?} with {engine:?} is not a Search");
                };
                assert_eq!(query, text);
                assert_eq!(url.as_str(), engine.query_url(text));
            }
        }
    }
}
