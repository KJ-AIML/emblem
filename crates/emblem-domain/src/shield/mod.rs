//! Shield: the ad and tracker list, as data, and its translation to WebKit content-blocker JSON.
//!
//! - `list` reads the list's text format into rules (`parse`), or says which line is wrong.
//! - `ir` holds the rules (`Rule`, `RuleSet`) and the hash of their canonical text.
//! - `webkit` writes the rules as the JSON that `WKContentRuleListStore` compiles.
//!
//! `DEFAULT` is the list that ships (`data/shield.txt`). Shield blocks third-party loads only
//! (a site's own requests are never blocked), is on by default, and a host can be paused. Pure:
//! text in, text out; compiling the JSON and attaching it to a tab is the web engine's job.

pub mod ir;
pub mod list;
pub mod webkit;

pub use ir::{Rule, RuleSet};
pub use list::{ParseError, parse};
pub use webkit::{content_rules_hash, plain_host, rule_list_id, to_content_rules};

/// The list that ships with Emblem, in the format `list::parse` reads.
pub const DEFAULT: &str = include_str!("../../data/shield.txt");

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn blocked(rules: &[Rule]) -> BTreeSet<&str> {
        rules
            .iter()
            .filter_map(|r| match r {
                Rule::Block { domain } => Some(domain.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn default_list_parses() {
        let rules = parse(DEFAULT).expect("the shipped list parses");
        assert!(
            blocked(&rules).len() >= 40,
            "only {} domains",
            blocked(&rules).len()
        );
    }

    #[test]
    fn default_list_has_the_major_networks_from_the_brief() {
        let rules = parse(DEFAULT).unwrap();
        let domains = blocked(&rules);
        for d in [
            "doubleclick.net",
            "googlesyndication.com",
            "googleadservices.com",
            "adnxs.com",
            "criteo.com",
            "taboola.com",
            "outbrain.com",
            "scorecardresearch.com",
            "amazon-adsystem.com",
            "adsrvr.org",
            "rubiconproject.com",
            "pubmatic.com",
            "openx.net",
            "moatads.com",
            "quantserve.com",
        ] {
            assert!(domains.contains(d), "{d} is missing");
        }
    }

    /// The domains in Search's `Shield.swift` (`unwanted`): everything it blocks, Emblem blocks.
    #[test]
    fn default_list_covers_everything_search_blocks() {
        let rules = parse(DEFAULT).unwrap();
        let domains = blocked(&rules);
        let search = [
            "doubleclick.net",
            "googlesyndication.com",
            "googleadservices.com",
            "googletagservices.com",
            "google-analytics.com",
            "googletagmanager.com",
            "adservice.google.com",
            "amazon-adsystem.com",
            "adnxs.com",
            "adsrvr.org",
            "criteo.com",
            "criteo.net",
            "taboola.com",
            "outbrain.com",
            "rubiconproject.com",
            "pubmatic.com",
            "openx.net",
            "casalemedia.com",
            "smartadserver.com",
            "sharethrough.com",
            "indexww.com",
            "bidswitch.net",
            "33across.com",
            "teads.tv",
            "moatads.com",
            "adroll.com",
            "scorecardresearch.com",
            "quantserve.com",
            "chartbeat.com",
            "hotjar.com",
            "mouseflow.com",
            "fullstory.com",
            "clarity.ms",
            "mixpanel.com",
            "amplitude.com",
            "segment.com",
            "segment.io",
            "branch.io",
            "appsflyer.com",
            "adjust.com",
            "analytics.tiktok.com",
            "connect.facebook.net",
            "ads-twitter.com",
            "analytics.twitter.com",
        ];
        for d in search {
            assert!(domains.contains(d), "{d} is missing");
        }
    }

    /// A rule for one of these would block what people open on purpose, and, as a parent domain,
    /// everything under it. (Third-party only would soften it, but the list should never say it.)
    #[test]
    fn default_list_never_names_a_site_people_use_directly() {
        let rules = parse(DEFAULT).unwrap();
        let domains = blocked(&rules);
        for site in [
            "google.com",
            "youtube.com",
            "facebook.com",
            "twitter.com",
            "x.com",
            "instagram.com",
            "linkedin.com",
            "amazon.com",
            "microsoft.com",
            "apple.com",
            "github.com",
            "reddit.com",
            "wikipedia.org",
            "bing.com",
            "yahoo.com",
            "tiktok.com",
            "cloudflare.com",
            "gstatic.com",
            "googleapis.com",
        ] {
            assert!(!domains.contains(site), "{site} must not be blocked");
        }
    }

    /// Hosts that look like trackers but also deliver what a page needs: embedded contact forms
    /// (Pardot), chat and cookie banners (HubSpot), tag managers that carry a site's own code
    /// (Adobe Launch, Tealium), a consent platform (InMobi) and a host that may be Snapchat's
    /// own assets. A list that blocks them breaks pages, so they stay out (and say why in the
    /// data file).
    #[test]
    fn default_list_leaves_out_hosts_that_break_embeds() {
        let rules = parse(DEFAULT).unwrap();
        let domains = blocked(&rules);
        for d in [
            "pardot.com",
            "hs-scripts.com",
            "adobedtm.com",
            "tiqcdn.com",
            "inmobi.com",
            "sc-static.net",
        ] {
            assert!(!domains.contains(d), "{d} must stay out of the list");
        }
        // Out of the list, and out of the file's rule lines for any subdomain of them.
        for d in &domains {
            for out in [
                "pardot.com",
                "hs-scripts.com",
                "adobedtm.com",
                "tiqcdn.com",
                "inmobi.com",
                "sc-static.net",
            ] {
                assert!(!d.ends_with(&format!(".{out}")), "{d} is under {out}");
            }
        }
    }

    #[test]
    fn default_list_has_no_duplicate_rules() {
        let rules = parse(DEFAULT).unwrap();
        let mut seen = BTreeSet::new();
        for rule in &rules {
            assert!(seen.insert(rule.canonical_line()), "twice: {rule:?}");
        }
    }

    #[test]
    fn default_list_has_global_and_per_site_cosmetic_rules() {
        let rules = parse(DEFAULT).unwrap();
        assert!(rules.iter().any(|r| matches!(r, Rule::Hide { .. })));
        assert!(rules.iter().any(|r| matches!(r, Rule::HideOn { .. })));
    }

    #[test]
    fn default_rule_set_hash_names_the_list() {
        let a = RuleSet::parse(DEFAULT).unwrap();
        let b = RuleSet::parse(DEFAULT).unwrap();
        assert_eq!(a.hash, b.hash);
        assert_ne!(a.hash, [0; 32]);
    }
}
