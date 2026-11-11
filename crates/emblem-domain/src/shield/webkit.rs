//! WebKit content-blocker JSON: what `WKContentRuleListStore` compiles.
//!
//! The output is an array of rules, in this order: the list's rules in list order, then one
//! `ignore-previous-rules` rule per paused host (sorted). Each rule is one of:
//!
//! - **block**: `{"trigger":{"url-filter":"^https?://([^/]+\\.)?<domain>\\.?[:/]","load-type":
//!   ["third-party"]},"action":{"type":"block"}}`. The pattern matches the domain and any
//!   subdomain of it, and nothing where the domain is only part of a longer name
//!   (`notdoubleclick.net`) or of a path or query (`evil.com/doubleclick.net/`); a trailing root
//!   dot (`ads.doubleclick.net./x`) is the same host and is blocked too. Third-party only: a
//!   site's own requests are never blocked.
//! - **hide everywhere**: `{"trigger":{"url-filter":".*"},"action":{"type":"css-display-none",
//!   "selector":"<selector>"}}`.
//! - **hide on a site**: the same with `"if-domain":["*<host>"]`; the `*` makes it the host and
//!   its subdomains (WebKit builds `[a-z][a-z+.-]*://([^/]*\.)*<host>[:/]` from it, so
//!   `notexample.com` is not `example.com`).
//! - **pause**: `{"trigger":{"url-filter":".*","if-top-url":
//!   ["^https?://([^/:@]+\\.)?<host>\\.?(:[0123456789]+)?/"]},"action":{"type":"ignore-previous-rules"}}`.
//!   `ignore-previous-rules` undoes every rule
//!   before it for the loads it matches, so it has to come last. `if-top-url` is matched against
//!   the URL of the page the tab is on (the top document), not the URL being loaded, so a paused
//!   host turns Shield off for the whole page and everything on it. WebKit compiles it with the
//!   same pattern parser as `url-filter`, so it takes the same restricted syntax. The pattern is
//!   the block rule's without userinfo (no `:` or `@` before the host, only a port after it), so a
//!   paused `github.com` covers `docs.github.com` too and `https://github.com:x@evil.com/` is not
//!   paused. (A trigger may
//!   hold only one condition key, so the pause rule has no `if-domain`.)
//!
//! Every pattern uses only what WebKit's content-blocker regular expressions allow: literals,
//! `.`, character classes, groups, `?`, `*`, `+` and the anchors. No `|`, no `{n}`, no look-around.
//! Everything that is not a letter, a digit, `-` or `_` is written with a backslash, so text from
//! a list or from the person's settings cannot add an operator. A pattern WebKit cannot parse
//! (`JSONInvalidRegex`) makes it refuse the whole list, so a rule that `list::parse` would refuse
//! (possible only for a `Rule` built by hand) and a paused host that is not a plain host name
//! are left out.
//!
//! The output is compact JSON with the keys in a fixed order, the same bytes for the same input.
//! An empty set with nothing paused is `[]`, which WebKit refuses (`JSONContainsNoRules`): the
//! caller does not compile a list with no rules.

use super::ir::{Rule, RuleSet};
use super::list;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// The JSON for `set`, and for each host in `paused_hosts` a rule that turns the rest off there.
pub fn to_content_rules(set: &RuleSet, paused_hosts: &BTreeSet<String>) -> String {
    let mut rules: Vec<JsonRule> = set.rules.iter().filter_map(rule_json).collect();
    let paused: BTreeSet<String> = paused_hosts.iter().filter_map(|h| plain_host(h)).collect();
    rules.extend(paused.iter().map(|host| JsonRule {
        trigger: Trigger {
            url_filter: ".*".to_owned(),
            if_top_url: Some([top_url_pattern(host)]),
            ..Trigger::default()
        },
        action: Action::of("ignore-previous-rules"),
    }));
    // These types hold strings and options only, so this cannot fail; an empty list is the safe
    // answer to the impossible.
    serde_json::to_string(&rules).unwrap_or_else(|_| "[]".to_owned())
}

/// The hash that names a compiled list: the SHA-256 of its JSON. It is the hash of the output of
/// `to_content_rules`, not of the `RuleSet` alone (`RuleSet::hash`), because pausing a host
/// changes the JSON and not the rules: a web engine that skips a list whose hash it has already
/// compiled must see a new hash for it.
pub fn content_rules_hash(json: &str) -> [u8; 32] {
    Sha256::digest(json.as_bytes()).into()
}

/// The identifier of the rule list compiled from the JSON with this hash:
/// `emblem-shield-v1-` and the first 16 hex digits (8 bytes) of `hash`. The web engine names the
/// list in `WKContentRuleListStore` with it, so a list is compiled once per hash, and the old
/// ones can be told apart from the current one. The `v1` changes with the way the JSON is built.
pub fn rule_list_id(hash: &[u8; 32]) -> String {
    let hex: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("emblem-shield-v1-{hex}")
}

#[derive(Serialize)]
struct JsonRule {
    trigger: Trigger,
    action: Action,
}

#[derive(Serialize, Default)]
struct Trigger {
    #[serde(rename = "url-filter")]
    url_filter: String,
    #[serde(rename = "load-type", skip_serializing_if = "Option::is_none")]
    load_type: Option<[&'static str; 1]>,
    #[serde(rename = "if-domain", skip_serializing_if = "Option::is_none")]
    if_domain: Option<[String; 1]>,
    #[serde(rename = "if-top-url", skip_serializing_if = "Option::is_none")]
    if_top_url: Option<[String; 1]>,
}

#[derive(Serialize)]
struct Action {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    selector: Option<String>,
}

impl Action {
    fn of(kind: &'static str) -> Action {
        Action {
            kind,
            selector: None,
        }
    }

    fn hide(selector: &str) -> Action {
        Action {
            kind: "css-display-none",
            selector: Some(selector.to_owned()),
        }
    }
}

/// The JSON rule for one list rule, or `None` for one that is not valid.
fn rule_json(rule: &Rule) -> Option<JsonRule> {
    Some(match rule {
        Rule::Block { domain } => JsonRule {
            trigger: Trigger {
                url_filter: host_pattern(&list::domain(domain)?),
                load_type: Some(["third-party"]),
                ..Trigger::default()
            },
            action: Action::of("block"),
        },
        Rule::Hide { selector } => {
            list::is_selector(selector).then_some(())?;
            JsonRule {
                trigger: Trigger {
                    url_filter: ".*".to_owned(),
                    ..Trigger::default()
                },
                action: Action::hide(selector),
            }
        }
        Rule::HideOn { host, selector } => {
            list::is_selector(selector).then_some(())?;
            JsonRule {
                trigger: Trigger {
                    url_filter: ".*".to_owned(),
                    if_domain: Some([format!("*{}", list::domain(host)?)]),
                    ..Trigger::default()
                },
                action: Action::hide(selector),
            }
        }
    })
}

/// `^https?://([^/]+\.)?<host>\.?[:/]`: an http or https URL whose host is `host` or ends in
/// `.host`, with or without the root dot (`example.com.` is the same host); the host ends at a
/// port or the path.
fn host_pattern(host: &str) -> String {
    format!("^https?://([^/]+\\.)?{}\\.?[:/]", escape(host))
}

/// The pause rule's top-URL pattern for `host`: the block pattern without userinfo. No `:` or `@`
/// before the host, and only a port (digits; WebKit's subset has no ranges, so the class lists
/// them) between the host and the path, so `https://paused.com:x@other.com/` (other.com, with
/// `paused.com:x` as its userinfo) is not paused. A top URL always has its path (`/` at least).
fn top_url_pattern(host: &str) -> String {
    format!(
        "^https?://([^/:@]+\\.)?{}\\.?(:[0123456789]+)?/",
        escape(host)
    )
}

/// `text` with a backslash before everything but letters, digits, `-` and `_`, so it is a
/// literal in any regular expression syntax.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if !(c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A paused host as the rule wants it: trimmed, lower case, one root dot at the end taken off
/// (`localhost.` is `localhost`; the pattern allows the dot again), and only letters, digits,
/// `-`, `_` and dots in non-empty labels (so `localhost` and `127.0.0.1` work; an IPv6 literal
/// does not, and stays unpaused). `None` for anything else. `shield.pause` stores the host in
/// this form, so what is saved is what `to_content_rules` uses.
pub fn plain_host(host: &str) -> Option<String> {
    let host = host.trim().to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    let plain = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    plain.then(|| host.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shield::{DEFAULT, Rule};
    use serde_json::Value;

    // ---- A matcher for the part of regular expressions WebKit's content blocker accepts ------
    //
    // WebKit compiles `url-filter` and `if-top-url` with its own restricted syntax: literals,
    // `.`, character classes, groups, the quantifiers `?`, `*` and `+`, and the anchors `^` and
    // `$`. No `|`, no `{n,m}`, no look-around, no back-references. This matcher accepts exactly
    // that and refuses anything else, so a pattern that passes here uses only what WebKit takes.
    // (A pattern that is in the subset still has to compile in WebKit; Task 16 does that.)

    enum Node {
        Char(char),
        Any,
        Class { negated: bool, set: Vec<char> },
        Group(Vec<Item>),
    }

    struct Item {
        node: Node,
        min: usize,
        max: Option<usize>,
    }

    struct Pattern {
        anchored_start: bool,
        anchored_end: bool,
        items: Vec<Item>,
    }

    fn parse_pattern(text: &str) -> Result<Pattern, String> {
        let chars: Vec<char> = text.chars().collect();
        let (anchored_start, from) = match chars.first() {
            Some('^') => (true, 1),
            _ => (false, 0),
        };
        let (items, end) = parse_seq(&chars, from, false)?;
        if end != chars.len() {
            return Err(format!("stopped at {end} in {text:?}"));
        }
        // A trailing `$` is parsed as an item of its own; take it off as the end anchor.
        let mut items = items;
        let anchored_end = matches!(
            items.last(),
            Some(Item {
                node: Node::Char('\u{0}'),
                ..
            })
        );
        if anchored_end {
            items.pop();
        }
        Ok(Pattern {
            anchored_start,
            anchored_end,
            items,
        })
    }

    /// Items until the end of the text or, inside a group, the `)`; returns where it stopped.
    fn parse_seq(
        chars: &[char],
        mut at: usize,
        in_group: bool,
    ) -> Result<(Vec<Item>, usize), String> {
        let mut items = Vec::new();
        while let Some(&c) = chars.get(at) {
            let node = match c {
                ')' if in_group => return Ok((items, at)),
                ')' => return Err("unmatched )".into()),
                '(' => {
                    if chars.get(at + 1) == Some(&'?') {
                        return Err("(? is not in WebKit's syntax".into());
                    }
                    let (inner, close) = parse_seq(chars, at + 1, true)?;
                    if chars.get(close) != Some(&')') {
                        return Err("unclosed (".into());
                    }
                    at = close + 1;
                    Node::Group(inner)
                }
                '|' | '{' | '}' => return Err(format!("{c} is not in WebKit's syntax")),
                '^' => return Err("^ only at the start".into()),
                '$' => {
                    if at + 1 != chars.len() {
                        return Err("$ only at the end".into());
                    }
                    at += 1;
                    items.push(Item {
                        node: Node::Char('\u{0}'),
                        min: 1,
                        max: Some(1),
                    });
                    continue;
                }
                '?' | '*' | '+' => return Err(format!("nothing to repeat before {c}")),
                '.' => {
                    at += 1;
                    Node::Any
                }
                '[' => {
                    let negated = chars.get(at + 1) == Some(&'^');
                    let mut i = at + 1 + usize::from(negated);
                    let mut set = Vec::new();
                    loop {
                        match chars.get(i) {
                            None => return Err("unclosed [".into()),
                            Some(']') if !set.is_empty() => break,
                            Some('\\') => {
                                set.push(*chars.get(i + 1).ok_or("dangling \\")?);
                                i += 2;
                            }
                            Some('[' | '-') => return Err("range or nested class".into()),
                            Some(&other) => {
                                set.push(other);
                                i += 1;
                            }
                        }
                    }
                    at = i + 1;
                    Node::Class { negated, set }
                }
                '\\' => {
                    let escaped = *chars.get(at + 1).ok_or("dangling \\")?;
                    if escaped.is_ascii_alphanumeric() {
                        return Err(format!("\\{escaped} is not used here"));
                    }
                    at += 2;
                    Node::Char(escaped)
                }
                literal => {
                    at += 1;
                    Node::Char(literal)
                }
            };
            let (min, max) = match chars.get(at) {
                Some('?') => (0, Some(1)),
                Some('*') => (0, None),
                Some('+') => (1, None),
                _ => {
                    items.push(Item {
                        node,
                        min: 1,
                        max: Some(1),
                    });
                    continue;
                }
            };
            at += 1;
            items.push(Item { node, min, max });
        }
        if in_group {
            return Err("unclosed (".into());
        }
        Ok((items, at))
    }

    type Cont<'a> = &'a dyn Fn(usize) -> bool;

    fn match_seq(items: &[Item], s: &[char], pos: usize, k: Cont) -> bool {
        match items.split_first() {
            None => k(pos),
            Some((first, rest)) => match_rep(first, 0, s, pos, &|p| match_seq(rest, s, p, k)),
        }
    }

    /// Greedy repetition of one item, `count` times so far.
    fn match_rep(item: &Item, count: usize, s: &[char], pos: usize, k: Cont) -> bool {
        if item.max.is_none_or(|max| count < max)
            && match_node(&item.node, s, pos, &|p| {
                p != pos && match_rep(item, count + 1, s, p, k)
            })
        {
            return true;
        }
        count >= item.min && k(pos)
    }

    fn match_node(node: &Node, s: &[char], pos: usize, k: Cont) -> bool {
        match node {
            Node::Char(c) => s.get(pos) == Some(c) && k(pos + 1),
            Node::Any => pos < s.len() && k(pos + 1),
            Node::Class { negated, set } => {
                s.get(pos).is_some_and(|c| set.contains(c) != *negated) && k(pos + 1)
            }
            Node::Group(items) => match_seq(items, s, pos, k),
        }
    }

    /// `Err` when the pattern leaves WebKit's syntax; otherwise whether it matches `text`
    /// (anywhere, unless it starts with `^`).
    fn matches(pattern: &str, text: &str) -> Result<bool, String> {
        let p = parse_pattern(pattern)?;
        let s: Vec<char> = text.to_lowercase().chars().collect();
        let starts: Vec<usize> = if p.anchored_start {
            vec![0]
        } else {
            (0..=s.len()).collect()
        };
        Ok(starts.into_iter().any(|start| {
            match_seq(&p.items, &s, start, &|end| {
                !p.anchored_end || end == s.len()
            })
        }))
    }

    #[test]
    fn the_matcher_itself_is_right() {
        let yes = |p: &str, t: &str| matches(p, t).unwrap();
        assert!(yes("abc", "xxabcxx"));
        assert!(!yes("^abc", "xabc"));
        assert!(yes("^abc$", "abc"));
        assert!(!yes("^abc$", "abcd"));
        assert!(yes("a.c", "abc"));
        assert!(yes("a\\.c", "a.c"));
        assert!(!yes("a\\.c", "abc"));
        assert!(yes("^(ab)+c", "ababc"));
        assert!(!yes("^(ab)+c", "c"));
        assert!(yes("^(ab)?c", "c"));
        assert!(yes("^a*b", "aaab"));
        assert!(yes("^[^/]+x", "yyx"));
        assert!(!yes("^[^/]+x", "y/x"));
        assert!(yes("^[ab]+$", "abba"));
        assert!(yes("^([^/]+\\.)?x\\.com[:/]", "a.x.com/"));
        assert!(!yes("^([^/]+\\.)?x\\.com[:/]", "ax.com/"));
        // Outside the subset.
        for bad in [
            "a|b", "a{2}", "(?:a)", "(?=a)", "\\d", "a**", "(a", "a)", "[a", "[a-z]", "a^b",
        ] {
            assert!(matches(bad, "a").is_err(), "{bad}");
        }
    }

    // ---- The JSON ----------------------------------------------------------------------------

    fn set(text: &str) -> RuleSet {
        RuleSet::parse(text).expect("parses")
    }

    fn json_of(text: &str, paused: &[&str]) -> Value {
        let paused: BTreeSet<String> = paused.iter().map(|h| (*h).to_owned()).collect();
        serde_json::from_str(&to_content_rules(&set(text), &paused)).expect("valid JSON")
    }

    fn rules_of(v: &Value) -> &Vec<Value> {
        v.as_array().expect("an array of rules")
    }

    fn url_filter(rule: &Value) -> &str {
        rule["trigger"]["url-filter"]
            .as_str()
            .expect("a url-filter")
    }

    #[test]
    fn webkit_json_blocks_subdomains() {
        let v = json_of("doubleclick.net\n", &[]);
        let rules = rules_of(&v);
        assert_eq!(rules.len(), 1);
        let rule = &rules[0];
        assert_eq!(rule["action"]["type"], "block");
        assert_eq!(
            rule["trigger"]["load-type"],
            serde_json::json!(["third-party"])
        );
        let filter = url_filter(rule);
        assert_eq!(filter, "^https?://([^/]+\\.)?doubleclick\\.net\\.?[:/]");

        let hit = |url: &str| matches(filter, url).unwrap();
        assert!(hit("https://ads.doubleclick.net/x"));
        assert!(hit("https://doubleclick.net/"));
        assert!(hit("http://a.b.c.doubleclick.net/p?q=1"));
        assert!(hit("https://g.doubleclick.net:8443/x"));
        assert!(hit("HTTPS://ADS.DoubleClick.NET/x"));
        assert!(!hit("https://notdoubleclick.net/"));
        assert!(!hit("https://doubleclick.net.evil.com/x"));
        assert!(!hit("https://evil.com/doubleclick.net/x"));
        assert!(!hit("https://evil.com/?u=https://doubleclick.net/"));
        assert!(!hit("https://doubleclickxnet/"));
        assert!(!hit("ftp://doubleclick.net/"));
    }

    #[test]
    fn a_host_written_with_a_trailing_dot_is_blocked_too() {
        // `https://ads.doubleclick.net./x` is the same host as `https://ads.doubleclick.net/x`;
        // the URL parser keeps the dot, so the pattern has to allow it.
        let v = json_of("doubleclick.net\n", &[]);
        let filter = url_filter(&rules_of(&v)[0]).to_owned();
        let hit = |url: &str| matches(&filter, url).unwrap();
        assert!(hit("https://ads.doubleclick.net./x"));
        assert!(hit("https://doubleclick.net./"));
        assert!(hit("http://doubleclick.net.:8080/x"));
        assert!(hit("https://doubleclick.net/x"));
        // The dot is optional and single: it does not open a way around the host boundary.
        assert!(!hit("https://doubleclick.net.evil.com/"));
        assert!(!hit("https://doubleclick.net../"));
        assert!(!hit("https://notdoubleclick.net./"));
        assert!(!hit("https://evil.com/doubleclick.net./"));
    }

    #[test]
    fn a_paused_host_matches_its_pages_with_a_trailing_dot_too() {
        let v = json_of("a.com\n", &["github.com"]);
        let gh = pause_pattern(rules_of(&v), "github");
        assert!(matches(&gh, "https://github.com./rust-lang").unwrap());
        assert!(matches(&gh, "https://docs.github.com.:8443/").unwrap());
        assert!(!matches(&gh, "https://github.com.evil.com/").unwrap());
        assert!(!matches(&gh, "https://github.com../").unwrap());
    }

    #[test]
    fn a_blocked_subdomain_does_not_block_its_parent() {
        let v = json_of("analytics.tiktok.com\n", &[]);
        let filter = url_filter(&rules_of(&v)[0]).to_owned();
        assert!(matches(&filter, "https://analytics.tiktok.com/x").unwrap());
        assert!(matches(&filter, "https://eu.analytics.tiktok.com/x").unwrap());
        assert!(!matches(&filter, "https://www.tiktok.com/x").unwrap());
        assert!(!matches(&filter, "https://tiktok.com/").unwrap());
    }

    #[test]
    fn cosmetic_rules() {
        let v = json_of("##.adsbygoogle\nsite.com##.top > .ad\n", &[]);
        let rules = rules_of(&v);
        assert_eq!(rules.len(), 2);
        assert_eq!(
            rules[0],
            serde_json::json!({
                "trigger": {"url-filter": ".*"},
                "action": {"type": "css-display-none", "selector": ".adsbygoogle"}
            })
        );
        assert_eq!(
            rules[1],
            serde_json::json!({
                "trigger": {"url-filter": ".*", "if-domain": ["*site.com"]},
                "action": {"type": "css-display-none", "selector": ".top > .ad"}
            })
        );
    }

    #[test]
    fn rule_order_follows_the_list() {
        let v = json_of("b.com\n##.x\na.com\ns.com##.y\n", &[]);
        let kinds: Vec<&str> = rules_of(&v)
            .iter()
            .map(|r| r["action"]["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            ["block", "css-display-none", "block", "css-display-none"]
        );
        assert!(url_filter(&rules_of(&v)[0]).contains("b\\.com"));
        assert!(url_filter(&rules_of(&v)[2]).contains("a\\.com"));
    }

    /// Task 17: a page on another host cannot turn Shield off by naming a paused host as the
    /// userinfo of its own URL (`https://paused.com:x@other.com/` is other.com). The pause pattern
    /// allows only a port (digits) between the host and the path.
    #[test]
    fn a_paused_host_is_not_matched_through_userinfo() {
        let v = json_of("a.com\n", &["paused.com"]);
        let p = pause_pattern(rules_of(&v), "paused");
        for other in [
            "https://paused.com:x@other.com/",
            "https://paused.com:123@other.com/",
            "https://paused.com@other.com/",
            "https://a.paused.com:x@other.com/",
            "http://paused.com.:@other.com/",
            "https://paused.com:/",
            // Userinfo-free: a URL that has any is never paused, even on the paused host (Shield
            // stays on: the safe side).
            "https://user@docs.paused.com/",
        ] {
            assert!(!matches(&p, other).unwrap(), "{other}");
        }
        for paused in [
            "https://paused.com/",
            "https://paused.com/a?b=c@d:e",
            "http://paused.com:8080/",
            "https://docs.paused.com.:8443/x",
        ] {
            assert!(matches(&p, paused).unwrap(), "{paused}");
        }
    }

    #[test]
    fn paused_host_rule_is_last() {
        let v = json_of("a.com\n##.x\nsite.com##.y\nb.com\n", &["github.com"]);
        let rules = rules_of(&v);
        assert_eq!(rules.len(), 5);
        let last = rules.last().unwrap();
        assert_eq!(
            last["action"],
            serde_json::json!({"type": "ignore-previous-rules"})
        );
        assert_eq!(last["trigger"]["url-filter"], ".*");
        assert_eq!(
            last["trigger"]["if-top-url"],
            serde_json::json!(["^https?://([^/:@]+\\.)?github\\.com\\.?(:[0123456789]+)?/"])
        );
        // Nothing but the pause comes after the others.
        for other in &rules[..4] {
            assert_ne!(other["action"]["type"], "ignore-previous-rules");
        }
    }

    /// The `if-top-url` pattern of the paused-host rule whose pattern contains `needle`.
    fn pause_pattern(rules: &[Value], needle: &str) -> String {
        rules
            .iter()
            .filter_map(|r| r["trigger"]["if-top-url"][0].as_str())
            .find(|p| p.contains(needle))
            .unwrap_or_else(|| panic!("no pause rule for {needle}"))
            .to_owned()
    }

    #[test]
    fn paused_hosts_match_the_host_and_its_subdomains_only() {
        let v = json_of("a.com\n", &["github.com", "localhost", "127.0.0.1"]);
        let rules = rules_of(&v);

        let gh = pause_pattern(rules, "github");
        assert!(matches(&gh, "https://github.com/rust-lang").unwrap());
        assert!(matches(&gh, "https://docs.github.com/en").unwrap());
        assert!(matches(&gh, "http://github.com:8080/").unwrap());
        assert!(!matches(&gh, "https://notgithub.com/").unwrap());
        assert!(!matches(&gh, "https://github.com.evil.com/").unwrap());
        assert!(!matches(&gh, "https://evil.com/github.com/").unwrap());
        assert!(!matches(&gh, "https://githubxcom/").unwrap());

        let local = pause_pattern(rules, "localhost");
        assert!(matches(&local, "http://localhost:3000/").unwrap());
        assert!(matches(&local, "http://app.localhost/").unwrap());
        assert!(!matches(&local, "http://notlocalhost/").unwrap());

        let v4 = pause_pattern(rules, "127");
        assert_eq!(
            v4,
            "^https?://([^/:@]+\\.)?127\\.0\\.0\\.1\\.?(:[0123456789]+)?/"
        );
        assert!(matches(&v4, "http://127.0.0.1:8080/x").unwrap());
        assert!(!matches(&v4, "http://127.0.0.12/x").unwrap());
        assert!(!matches(&v4, "http://127x0x0x1/x").unwrap());
    }

    #[test]
    fn several_paused_hosts_come_last_in_sorted_order() {
        let v = json_of("a.com\n", &["zeta.org", "alpha.org", "mid.org"]);
        let rules = rules_of(&v);
        assert_eq!(rules.len(), 4);
        let hosts: Vec<&str> = rules[1..]
            .iter()
            .map(|r| r["trigger"]["if-top-url"][0].as_str().unwrap())
            .collect();
        assert!(hosts[0].contains("alpha\\.org"));
        assert!(hosts[1].contains("mid\\.org"));
        assert!(hosts[2].contains("zeta\\.org"));
    }

    #[test]
    fn no_paused_hosts_means_no_ignore_rule() {
        let v = json_of("a.com\n##.x\n", &[]);
        assert!(
            rules_of(&v)
                .iter()
                .all(|r| r["action"]["type"] != "ignore-previous-rules")
        );
    }

    #[test]
    fn a_paused_host_with_a_trailing_dot_is_normalised_not_dropped() {
        // `localhost.` is `localhost`; with both given it is one rule, not two.
        let v = json_of("a.com\n", &["localhost."]);
        let rules = rules_of(&v);
        assert_eq!(rules.len(), 2, "{v}");
        let p = pause_pattern(rules, "localhost");
        assert_eq!(p, "^https?://([^/:@]+\\.)?localhost\\.?(:[0123456789]+)?/");
        assert!(matches(&p, "http://localhost:3000/").unwrap());
        assert!(matches(&p, "http://localhost./").unwrap());

        let v = json_of(
            "a.com\n",
            &["GitHub.com.", "github.com", "github.com.", " github.com. "],
        );
        assert_eq!(rules_of(&v).len(), 2, "{v}");

        // One dot goes; what is left must still be a plain host name.
        for junk in [".", "..", "a..", "a..com.", ".a.com.", "a b.com."] {
            let v = json_of("a.com\n", &[junk]);
            assert_eq!(rules_of(&v).len(), 1, "{junk:?}: {v}");
        }
    }

    #[test]
    fn a_paused_host_is_normalised_and_junk_is_dropped() {
        // Upper case is lower-cased and a repeat is one rule; text that is not a plain host name
        // (it could only widen the pattern or break the whole list in WebKit) is left out.
        let v = json_of(
            "a.com\n",
            &[
                "GitHub.com",
                "github.com",
                "",
                " ",
                "a b.com",
                "[::1]",
                "a|b.com",
                ".*",
                "x(y).com",
                "a.com/",
            ],
        );
        let rules = rules_of(&v);
        assert_eq!(rules.len(), 2, "{v}");
        assert!(
            rules[1]["trigger"]["if-top-url"][0]
                .as_str()
                .unwrap()
                .contains("github\\.com")
        );
    }

    #[test]
    fn output_is_compact_valid_json_and_the_same_every_time() {
        let paused: BTreeSet<String> = ["b.org", "a.org"].iter().map(|s| (*s).to_owned()).collect();
        let s = set("a.com\n##.x\nsite.com##.y\n");
        let one = to_content_rules(&s, &paused);
        let two = to_content_rules(&s.clone(), &paused);
        assert_eq!(one, two);
        assert!(!one.contains('\n'));
        assert!(serde_json::from_str::<Value>(&one).is_ok());
    }

    #[test]
    fn a_rule_built_by_hand_that_would_not_parse_is_left_out() {
        // An empty domain would give a pattern that matches every third-party load, and one
        // bad pattern makes WebKit refuse the whole list.
        let hand = RuleSet::new(vec![
            Rule::Block {
                domain: String::new(),
            },
            Rule::Block {
                domain: "com".into(),
            },
            Rule::Block {
                domain: "a|b.com".into(),
            },
            Rule::Hide {
                selector: String::new(),
            },
            Rule::Hide {
                selector: "a{b}".into(),
            },
            Rule::HideOn {
                host: "x".into(),
                selector: ".ad".into(),
            },
            Rule::HideOn {
                host: "x.com".into(),
                selector: "[".into(),
            },
            Rule::Block {
                domain: "good.com".into(),
            },
        ]);
        let json: Value = serde_json::from_str(&to_content_rules(&hand, &BTreeSet::new())).unwrap();
        let rules = rules_of(&json);
        assert_eq!(rules.len(), 1, "{json}");
        assert!(url_filter(&rules[0]).contains("good\\.com"));
    }

    #[test]
    fn an_empty_set_is_an_empty_array() {
        assert_eq!(to_content_rules(&set(""), &BTreeSet::new()), "[]");
    }

    #[test]
    fn every_pattern_stays_inside_webkits_syntax() {
        let paused: BTreeSet<String> = ["github.com".to_owned(), "127.0.0.1".to_owned()].into();
        let json: Value = serde_json::from_str(&to_content_rules(&set(DEFAULT), &paused)).unwrap();
        let mut seen = 0;
        for rule in rules_of(&json) {
            let mut patterns = vec![url_filter(rule)];
            if let Some(tops) = rule["trigger"]["if-top-url"].as_array() {
                patterns.extend(tops.iter().map(|p| p.as_str().unwrap()));
            }
            for p in patterns {
                assert!(matches(p, "https://example.com/").is_ok(), "{p}");
                seen += 1;
            }
        }
        assert!(seen > 40);
    }

    #[test]
    fn every_rule_has_the_shape_webkit_wants() {
        let paused: BTreeSet<String> = ["github.com".to_owned()].into();
        let json: Value = serde_json::from_str(&to_content_rules(&set(DEFAULT), &paused)).unwrap();
        for rule in rules_of(&json) {
            let trigger = rule["trigger"].as_object().expect("trigger");
            let action = rule["action"].as_object().expect("action");
            assert!(trigger["url-filter"].is_string());
            let kind = action["type"].as_str().unwrap();
            match kind {
                "block" => {
                    assert_eq!(trigger["load-type"], serde_json::json!(["third-party"]));
                    assert_eq!(action.len(), 1);
                    assert_eq!(trigger.len(), 2);
                }
                "css-display-none" => {
                    assert!(!action["selector"].as_str().unwrap().is_empty());
                    assert_eq!(action.len(), 2);
                    assert!(
                        trigger
                            .keys()
                            .all(|k| k == "url-filter" || k == "if-domain")
                    );
                }
                "ignore-previous-rules" => {
                    assert_eq!(action.len(), 1);
                    assert!(
                        trigger
                            .keys()
                            .all(|k| k == "url-filter" || k == "if-top-url")
                    );
                }
                other => panic!("unexpected action {other}"),
            }
        }
        // The compile step needs at least one rule, and the default list is full of them.
        let blocks = rules_of(&json)
            .iter()
            .filter(|r| r["action"]["type"] == "block")
            .count();
        let expected = set(DEFAULT)
            .rules
            .iter()
            .filter(|r| matches!(r, Rule::Block { .. }))
            .count();
        assert_eq!(blocks, expected);
    }

    #[test]
    fn the_default_list_never_pauses_or_blocks_first_party() {
        // Every block rule is third-party only: the one thing that keeps a site's own requests
        // (google.com on google.com, youtube.com on youtube.com) from ever being blocked.
        let json: Value =
            serde_json::from_str(&to_content_rules(&set(DEFAULT), &BTreeSet::new())).unwrap();
        for rule in rules_of(&json) {
            if rule["action"]["type"] == "block" {
                assert_eq!(
                    rule["trigger"]["load-type"],
                    serde_json::json!(["third-party"])
                );
            }
        }
        assert!(
            rules_of(&json)
                .iter()
                .all(|r| r["action"]["type"] != "ignore-previous-rules")
        );
    }

    // ---- The name of a compiled list ---------------------------------------------------------

    #[test]
    fn rule_list_id_is_the_version_and_sixteen_hex_digits_of_the_hash() {
        let mut hash = [0_u8; 32];
        for (i, b) in hash.iter_mut().enumerate() {
            *b = u8::try_from(i * 7 + 1).unwrap();
        }
        // The first 8 bytes only: 01 08 0f 16 1d 24 2b 32.
        assert_eq!(rule_list_id(&hash), "emblem-shield-v1-01080f161d242b32");
        assert_eq!(
            rule_list_id(&[0xab; 32]),
            "emblem-shield-v1-abababababababab"
        );
        let id = rule_list_id(&content_rules_hash("[]"));
        assert_eq!(id.len(), "emblem-shield-v1-".len() + 16);
        assert!(id.starts_with("emblem-shield-v1-"));
    }

    #[test]
    fn the_hash_names_the_json_so_pausing_a_host_changes_it() {
        let set = set(DEFAULT);
        let none = to_content_rules(&set, &BTreeSet::new());
        let paused = to_content_rules(&set, &BTreeSet::from(["example.com".to_owned()]));
        assert_ne!(none, paused);
        // Same rules, different JSON: the hash of the rules alone would not tell them apart.
        assert_ne!(content_rules_hash(&none), content_rules_hash(&paused));
        assert_ne!(
            rule_list_id(&content_rules_hash(&none)),
            rule_list_id(&content_rules_hash(&paused))
        );
        // And it is a function of the text: the same JSON, the same hash.
        assert_eq!(content_rules_hash(&none), content_rules_hash(&none.clone()));
        // SHA-256 of the empty text.
        assert_eq!(
            rule_list_id(&content_rules_hash("")),
            "emblem-shield-v1-e3b0c44298fc1c14"
        );
    }

    #[test]
    fn plain_host_trims_lowercases_and_drops_one_root_dot() {
        assert_eq!(plain_host("Example.COM"), Some("example.com".to_owned()));
        assert_eq!(
            plain_host("  example.com. "),
            Some("example.com".to_owned())
        );
        assert_eq!(plain_host("localhost"), Some("localhost".to_owned()));
        assert_eq!(plain_host("127.0.0.1"), Some("127.0.0.1".to_owned()));
        for bad in [
            "",
            " ",
            ".",
            "a..b",
            "a b",
            "a/b",
            "http://a.com",
            "[::1]",
            "a.com:80",
        ] {
            assert_eq!(plain_host(bad), None, "{bad:?}");
        }
    }
}
