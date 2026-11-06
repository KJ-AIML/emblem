//! The Shield's rules as data, and the hash of their canonical text.

use super::list::{self, ParseError};
use sha2::{Digest, Sha256};

/// One line of the list, understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rule {
    /// Block third-party loads from `domain` and its subdomains.
    Block { domain: String },
    /// Hide the elements `selector` matches, on every page.
    Hide { selector: String },
    /// Hide the elements `selector` matches, on `host` and its subdomains.
    HideOn { host: String, selector: String },
}

impl Rule {
    /// The rule as `list::parse` reads it back: `domain`, `##selector` or `host##selector`.
    pub fn canonical_line(&self) -> String {
        match self {
            Rule::Block { domain } => domain.clone(),
            Rule::Hide { selector } => format!("##{selector}"),
            Rule::HideOn { host, selector } => format!("{host}##{selector}"),
        }
    }
}

/// The rules in list order, and the SHA-256 of their canonical text. The hash names the list:
/// it changes when a rule, or the order of the rules, changes, and not when a comment, a blank
/// line, the line endings or the case of a domain does. The web engine uses it to know whether
/// the rule list it compiled last time is still the right one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSet {
    pub rules: Vec<Rule>,
    pub hash: [u8; 32],
}

impl RuleSet {
    /// The set for `rules`, with its hash.
    pub fn new(rules: Vec<Rule>) -> RuleSet {
        let hash = Sha256::digest(canonical_text(&rules).as_bytes()).into();
        RuleSet { rules, hash }
    }

    /// Reads the list text (`list::parse`) into a set.
    pub fn parse(text: &str) -> Result<RuleSet, ParseError> {
        list::parse(text).map(RuleSet::new)
    }

    /// The hash as 64 lower case hex digits, for a file or rule-list identifier.
    pub fn hash_hex(&self) -> String {
        self.hash.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// The canonical text of `rules`: one canonical line per rule, each ended by a newline.
pub fn canonical_text(rules: &[Rule]) -> String {
    rules
        .iter()
        .map(|rule| {
            let mut line = rule.canonical_line();
            line.push('\n');
            line
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(text: &str) -> RuleSet {
        RuleSet::parse(text).expect("parses")
    }

    #[test]
    fn hash_stable_across_whitespace() {
        let tidy = "a.com\nb.com\n##.ad\nsite.com##.x\n";
        let messy =
            "# the list\n\n  a.com  # one\r\n\tb.com\n\n   ##.ad  \n\n#c\nsite.com  ##  .x\n\n\n";
        assert_eq!(set(tidy).hash, set(messy).hash);
        assert_eq!(set(tidy), set(messy));
        // Upper case in a domain is the same domain.
        assert_eq!(set("A.com\n").hash, set("a.com\n").hash);
    }

    #[test]
    fn hash_changes_with_the_rules() {
        let base = set("a.com\nb.com\n").hash;
        assert_ne!(base, set("a.com\nc.com\n").hash, "another domain");
        assert_ne!(base, set("b.com\na.com\n").hash, "another order");
        assert_ne!(base, set("a.com\n").hash, "a rule fewer");
        assert_ne!(base, set("a.com\nb.com\n##.x\n").hash, "a rule more");
        assert_ne!(
            set("##.x\n").hash,
            set("a.com##.x\n").hash,
            "global or per site"
        );
        assert_ne!(set("##.x\n").hash, set("##.y\n").hash, "another selector");
    }

    #[test]
    fn hash_is_sha256_of_the_canonical_text() {
        // `printf 'a.com\n' | shasum -a 256`
        let s = set("a.com\n");
        assert_eq!(canonical_text(&s.rules), "a.com\n");
        assert_eq!(
            s.hash_hex(),
            "9d91b1739830114a547f6d9474a26aea5da18addc6ecc5c23c87c613b1d11aed"
        );
    }

    #[test]
    fn canonical_text_reads_back_to_the_same_rules() {
        let s = set("a.com\n##.x\nsite.com###id\nb.co.uk\n");
        let text = canonical_text(&s.rules);
        assert_eq!(text, "a.com\n##.x\nsite.com###id\nb.co.uk\n");
        assert_eq!(set(&text), s);
    }

    #[test]
    fn an_empty_list_has_the_hash_of_empty_text() {
        let s = set("# nothing\n");
        assert!(s.rules.is_empty());
        assert_eq!(
            s.hash_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn hash_hex_is_64_lower_case_hex_digits() {
        let h = set("a.com\n").hash_hex();
        assert_eq!(h.len(), 64);
        assert!(
            h.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }
}
