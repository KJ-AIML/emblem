//! The list's text format, one rule per line:
//!
//! | Line                  | Rule                                                              |
//! | --------------------- | ----------------------------------------------------------------- |
//! | `doubleclick.net`     | block third-party loads from the domain and its subdomains        |
//! | `##.ad-slot`          | hide the elements a CSS selector matches, on every page           |
//! | `cnn.com##.ad-slot`   | the same, on that site and its subdomains only                    |
//! | `# note`, `a.com # n` | a comment; blank lines are skipped                                |
//!
//! A line that starts with `##` is a rule, never a comment, so a comment may not start with two
//! hashes. After a domain, a comment needs a blank before its `#`. Domains are written in lower
//! case ASCII (upper case is lower-cased; an internationalised name is written as punycode) with
//! no scheme, path, port or wildcard: a domain already covers its subdomains. A bare public
//! suffix (`com`, `co.uk`, `github.io`) is not a domain, because it would block every site under
//! it. A selector is kept as written, apart from the blanks around it; it is only checked for
//! brackets and quotes that do not pair up and for `{`/`}`, which a CSS selector never needs
//! outside a string. Whether it is *valid CSS* is WebKit's call (Task 16 compiles the shipped
//! list). One rule per line, one host per cosmetic rule.

use super::ir::Rule;

/// The first line that is not a rule (1 is the first line of the text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("shield list: line {line} is not a rule")]
pub struct ParseError {
    pub line: usize,
}

/// Reads the whole text, or says which line is wrong. Rules come back in the order of the text.
pub fn parse(text: &str) -> Result<Vec<Rule>, ParseError> {
    let mut rules = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        match parse_line(raw) {
            Some(Line::Rule(rule)) => rules.push(rule),
            Some(Line::Skip) => {}
            None => {
                return Err(ParseError {
                    line: index.saturating_add(1),
                });
            }
        }
    }
    Ok(rules)
}

enum Line {
    Skip,
    Rule(Rule),
}

/// `None` when the line is not a rule.
fn parse_line(raw: &str) -> Option<Line> {
    let text = raw.trim();
    if text.is_empty() {
        return Some(Line::Skip);
    }
    let Some(hash) = text.find('#') else {
        return Some(Line::Rule(Rule::Block {
            domain: domain(text)?,
        }));
    };
    let (head, tail) = text.split_at(hash);
    if let Some(selector) = tail.strip_prefix("##") {
        let selector = selector.trim();
        if !is_selector(selector) {
            return None;
        }
        let selector = selector.to_owned();
        return Some(Line::Rule(match head.trim() {
            "" => Rule::Hide { selector },
            host => Rule::HideOn {
                host: domain(host)?,
                selector,
            },
        }));
    }
    if head.is_empty() {
        return Some(Line::Skip);
    }
    // `a.com # note`: a comment after a domain needs a blank before the hash.
    if head.ends_with(char::is_whitespace) {
        return Some(Line::Rule(Rule::Block {
            domain: domain(head.trim())?,
        }));
    }
    None
}

/// `text` as a domain in canonical form (lower case), or `None`: letters, digits and hyphens in
/// dot-separated labels of 1 to 63 bytes, 253 bytes at most, a last label that is not a number
/// (that is an address), and a registrable domain: a suffix plus a label, so not a single label
/// (`com`, `localhost`) and not a bare public suffix (`co.uk`, `github.io`).
pub(super) fn domain(text: &str) -> Option<String> {
    let name = text.to_ascii_lowercase();
    let label_ok = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let labels = name.split('.');
    if name.len() > 253 || !labels.clone().all(label_ok) {
        return None;
    }
    if labels
        .clone()
        .next_back()?
        .bytes()
        .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    psl::domain_str(&name)?;
    Some(name)
}

/// A selector WebKit has a chance to take: not empty, no control characters, no `{` or `}`
/// outside a quoted string, and every bracket and quote paired.
pub(super) fn is_selector(selector: &str) -> bool {
    if selector.is_empty() || selector.chars().any(|c| c.is_control() && c != '\t') {
        return false;
    }
    let mut open: Vec<char> = Vec::new();
    let mut quote: Option<char> = None;
    let mut chars = selector.chars();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            match c {
                '\\' => {
                    chars.next();
                }
                c if c == q => quote = None,
                _ => {}
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '\\' => {
                chars.next();
            }
            '(' | '[' => open.push(c),
            ')' => {
                if open.pop() != Some('(') {
                    return false;
                }
            }
            ']' => {
                if open.pop() != Some('[') {
                    return false;
                }
            }
            '{' | '}' => return false,
            _ => {}
        }
    }
    quote.is_none() && open.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(domain: &str) -> Rule {
        Rule::Block {
            domain: domain.to_owned(),
        }
    }

    fn line_of_error(text: &str) -> usize {
        match parse(text) {
            Err(e) => e.line,
            Ok(rules) => panic!("{text:?} should not parse, got {rules:?}"),
        }
    }

    #[test]
    fn bad_line_reports_line_number() {
        assert_eq!(
            parse("a.com\nb.com\nnot a rule\nc.com"),
            Err(ParseError { line: 3 })
        );
        // Comments and blank lines count, and the first bad line wins.
        assert_eq!(line_of_error("# one\n\n  \nbad line\nalso bad"), 4);
        assert_eq!(line_of_error("a.com\n\n##\n"), 3);
        assert_eq!(line_of_error("-bad.com"), 1);
        assert_eq!(
            ParseError { line: 7 }.to_string(),
            "shield list: line 7 is not a rule"
        );
    }

    #[test]
    fn a_domain_line_blocks_the_domain() {
        assert_eq!(parse("doubleclick.net"), Ok(vec![block("doubleclick.net")]));
        assert_eq!(
            parse("ads.example.co.uk\n33across.com\nxn--bcher-kva.de"),
            Ok(vec![
                block("ads.example.co.uk"),
                block("33across.com"),
                block("xn--bcher-kva.de")
            ])
        );
    }

    #[test]
    fn domains_are_lower_cased_and_trimmed() {
        assert_eq!(
            parse("  DoubleClick.NET \t"),
            Ok(vec![block("doubleclick.net")])
        );
    }

    #[test]
    fn comments_and_blank_lines_are_skipped() {
        let text =
            "# Ad networks\n\n  # indented comment\na.com   # trailing note\n\t\nb.com\t# tab\n#\n";
        assert_eq!(parse(text), Ok(vec![block("a.com"), block("b.com")]));
        assert_eq!(parse(""), Ok(vec![]));
        assert_eq!(parse("# only a comment"), Ok(vec![]));
    }

    #[test]
    fn crlf_line_endings_work() {
        assert_eq!(
            parse("a.com\r\n# c\r\nb.com\r\n"),
            Ok(vec![block("a.com"), block("b.com")])
        );
    }

    #[test]
    fn global_cosmetic_rule() {
        assert_eq!(
            parse("##.adsbygoogle\n##[id^=\"div-gpt-ad\"]\n##  ins.ad  "),
            Ok(vec![
                Rule::Hide {
                    selector: ".adsbygoogle".into()
                },
                Rule::Hide {
                    selector: "[id^=\"div-gpt-ad\"]".into()
                },
                Rule::Hide {
                    selector: "ins.ad".into()
                },
            ])
        );
    }

    #[test]
    fn per_site_cosmetic_rule() {
        assert_eq!(
            parse("cnn.com##.ad-slot-header__wrapper\nWWW.The-Independent.com###billboard-wrapper"),
            Ok(vec![
                Rule::HideOn {
                    host: "cnn.com".into(),
                    selector: ".ad-slot-header__wrapper".into()
                },
                Rule::HideOn {
                    host: "www.the-independent.com".into(),
                    selector: "#billboard-wrapper".into()
                },
            ])
        );
    }

    #[test]
    fn a_selector_may_hold_hashes_and_blanks() {
        assert_eq!(
            parse("##div #promo .x\n##a[href*=\"#\"]\n##[data-x=\"a##b\"]"),
            Ok(vec![
                Rule::Hide {
                    selector: "div #promo .x".into()
                },
                Rule::Hide {
                    selector: "a[href*=\"#\"]".into()
                },
                Rule::Hide {
                    selector: "[data-x=\"a##b\"]".into()
                },
            ])
        );
    }

    #[test]
    fn a_comment_may_not_start_with_two_hashes() {
        // `##` is a cosmetic rule, so a header like this one would hide a `<Ad>` element.
        assert_eq!(
            parse("## Ad networks"),
            Ok(vec![Rule::Hide {
                selector: "Ad networks".into()
            }])
        );
    }

    #[test]
    fn rejects_what_is_not_a_domain() {
        for bad in [
            "com",          // one label: it would block a whole top-level domain
            "co.uk",        // a public suffix: every .co.uk site
            "github.io",    // a private suffix: every project page
            "a..com",       // empty label
            ".a.com",       // leading dot
            "a.com.",       // trailing dot
            "-a.com",       // label starts with a hyphen
            "a-.com",       // label ends with a hyphen
            "a b.com",      // blank inside
            "a_b.com",      // not a host name
            "*.a.com",      // wildcards are implied: a domain already covers subdomains
            "http://a.com", // a URL
            "a.com/path",   // a path
            "a.com:8080",   // a port
            "a.com#x",      // single hash, not a comment (needs a blank before it) or a rule
            "bücher.de",    // internationalised names are written as punycode
            "a.com,b.com",  // one rule per line
            "a|b.com",      // regex syntax must never reach the filter
            "a(b).com",
            "a\\.com",
            "[::1]",
            "1.2.3.4", // an address, not a name
            "example.123",
        ] {
            assert_eq!(parse(bad), Err(ParseError { line: 1 }), "{bad:?}");
        }
        let long_label = format!("{}.com", "a".repeat(64));
        assert!(parse(&long_label).is_err());
        let long_name = format!("{}.com", vec!["a".repeat(60); 5].join("."));
        assert!(parse(&long_name).is_err());
        assert!(parse(&format!("{}.com", "a".repeat(63))).is_ok());
    }

    #[test]
    fn rejects_a_bad_selector_or_site() {
        for bad in [
            "##", // nothing to hide
            "##   ",
            "a.com##",
            "a.com##   ",
            "##a{color:red}", // a declaration block
            "##}",
            "##a[href", // unbalanced
            "##a]",
            "##a(b",
            "##a)",
            "##a[href=\"x]", // unterminated string
            "##a[href='x]",
            "bad host##.ad", // a site that is not a host name
            "com##.ad",
            "*a.com##.ad",
            ",##.ad",
            "a.com,b.com##.ad", // one site per rule
        ] {
            assert_eq!(parse(bad), Err(ParseError { line: 1 }), "{bad:?}");
        }
    }

    #[test]
    fn order_is_kept() {
        assert_eq!(
            parse("b.com\n##.x\na.com\nsite.com##.y\nb.com"),
            Ok(vec![
                block("b.com"),
                Rule::Hide {
                    selector: ".x".into()
                },
                block("a.com"),
                Rule::HideOn {
                    host: "site.com".into(),
                    selector: ".y".into()
                },
                block("b.com"),
            ])
        );
    }
}
