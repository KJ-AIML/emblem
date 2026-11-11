//! Click-ID stripping: the parameters ad platforms and mailers add to a link to follow a person
//! from one site to the next, taken off a URL that is about to be opened or shared.
//!
//! Only the names in `CLICK_IDS` go. `utm_*` stays: it is what "Copy Clean Link" removes (P3),
//! and a site may use it. The URL is not rebuilt from parsed parts: the query text is cut at
//! `&` and the parameters that remain are kept byte for byte (no re-encoding, same order), with
//! the fragment and the credentials as they were.

use emblem_primitives::SiteUrl;

/// The parameters that only identify a click.
const CLICK_IDS: [&str; 12] = [
    "gclid",
    "dclid",
    "fbclid",
    "msclkid",
    "twclid",
    "ttclid",
    "li_fat_id",
    "mc_eid",
    "igshid",
    "yclid",
    "gbraid",
    "wbraid",
];

/// `url` without its click IDs; the very same URL when it has none. A name matches as a whole
/// and without regard to case (`GCLID=` goes, `xgclid=` and `q=gclid` stay), with or without a
/// value. A query left with nothing in it loses its `?`, and one that is rebuilt keeps no empty
/// piece (`&&`).
pub fn strip_click_ids(url: &SiteUrl) -> SiteUrl {
    let text = url.as_str();
    let (without_fragment, fragment) = match text.split_once('#') {
        Some((before, fragment)) => (before, Some(fragment)),
        None => (text, None),
    };
    let Some((base, query)) = without_fragment.split_once('?') else {
        return url.clone();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|param| !is_click_id(param))
        .collect();
    if kept.len() == query.split('&').count() {
        return url.clone();
    }
    let mut rebuilt = base.to_owned();
    // A rebuilt query keeps no empty piece (`?gclid=1&&a=1` is `?a=1`, not `?&a=1`).
    let kept: Vec<&str> = kept.into_iter().filter(|param| !param.is_empty()).collect();
    let query = kept.join("&");
    if !query.is_empty() {
        rebuilt.push('?');
        rebuilt.push_str(&query);
    }
    if let Some(fragment) = fragment {
        rebuilt.push('#');
        rebuilt.push_str(fragment);
    }
    // It was a valid URL with some parameters taken out, so it parses; if it ever did not,
    // the URL as it was is the safe answer.
    SiteUrl::parse(&rebuilt).unwrap_or_else(|_| url.clone())
}

fn is_click_id(param: &str) -> bool {
    let name = param.split('=').next().unwrap_or(param);
    CLICK_IDS.iter().any(|id| id.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).expect("a URL")
    }

    fn stripped(s: &str) -> String {
        strip_click_ids(&url(s)).as_str().to_owned()
    }

    #[test]
    fn strips_click_ids_keeps_others() {
        assert_eq!(
            stripped("https://shop.example/p?id=7&gclid=abc&utm_source=news&fbclid=xyz&color=red"),
            "https://shop.example/p?id=7&utm_source=news&color=red"
        );
        // utm_* is left alone: only "Copy Clean Link" (P3) strips it.
        assert_eq!(
            stripped("https://a.example/?utm_source=x&utm_medium=y&utm_campaign=z"),
            "https://a.example/?utm_source=x&utm_medium=y&utm_campaign=z"
        );
    }

    #[test]
    fn every_listed_click_id_goes() {
        for id in [
            "gclid",
            "dclid",
            "fbclid",
            "msclkid",
            "twclid",
            "ttclid",
            "li_fat_id",
            "mc_eid",
            "igshid",
            "yclid",
            "gbraid",
            "wbraid",
        ] {
            assert_eq!(
                stripped(&format!("https://a.example/p?keep=1&{id}=TOKEN")),
                "https://a.example/p?keep=1",
                "{id}"
            );
            assert_eq!(
                stripped(&format!("https://a.example/p?{id}=TOKEN&keep=1")),
                "https://a.example/p?keep=1",
                "{id} first"
            );
        }
    }

    #[test]
    fn a_query_of_only_click_ids_leaves_no_question_mark() {
        assert_eq!(
            stripped("https://a.example/p?gclid=1"),
            "https://a.example/p"
        );
        assert_eq!(
            stripped("https://a.example/?gclid=1&fbclid=2"),
            "https://a.example/"
        );
        assert_eq!(
            stripped("https://a.example/p?gclid=1#top"),
            "https://a.example/p#top"
        );
    }

    /// Task 17: taking a click ID out never leaves an empty parameter behind (`?&a=1`): when a
    /// query is rebuilt, its empty pieces go with it.
    #[test]
    fn stripping_leaves_no_empty_parameter() {
        assert_eq!(
            stripped("https://a.example/?gclid=1&&a=1"),
            "https://a.example/?a=1"
        );
        assert_eq!(
            stripped("https://a.example/?a=1&&gclid=1&"),
            "https://a.example/?a=1"
        );
        assert_eq!(
            stripped("https://a.example/?&gclid=1&a=1&&b=2#f"),
            "https://a.example/?a=1&b=2#f"
        );
        assert_eq!(
            stripped("https://a.example/?&&gclid=1&&"),
            "https://a.example/"
        );
        // Nothing stripped: the URL is not touched, empty pieces and all.
        assert_eq!(
            stripped("https://a.example/p?a=1&&b=2"),
            "https://a.example/p?a=1&&b=2"
        );
    }

    #[test]
    fn everything_else_is_kept_exactly() {
        // Not re-encoded, not reordered, fragment and credentials intact.
        assert_eq!(
            stripped(
                "https://u:pw@a.example:8443/a%20b/c?q=a%20b+c&gclid=1&x=%E2%9C%93&y#frag?gclid=2"
            ),
            "https://u:pw@a.example:8443/a%20b/c?q=a%20b+c&x=%E2%9C%93&y#frag?gclid=2"
        );
        assert_eq!(stripped("https://a.example/p"), "https://a.example/p");
        assert_eq!(stripped("https://a.example/p?"), "https://a.example/p?");
        assert_eq!(
            stripped("https://a.example/p?a=1&&b=2"),
            "https://a.example/p?a=1&&b=2"
        );
        assert_eq!(stripped("about:blank"), "about:blank");
        assert_eq!(stripped("file:///tmp/x.html?gclid=1"), "file:///tmp/x.html");
    }

    #[test]
    fn only_whole_parameter_names_match() {
        for same in [
            "https://a.example/?xgclid=1",
            "https://a.example/?gclid2=1",
            "https://a.example/?gclid_=1",
            "https://a.example/?q=gclid=1",
            "https://a.example/?q=1&note=fbclid%3D1",
            "https://a.example/?gclids=1",
        ] {
            assert_eq!(stripped(same), same);
        }
    }

    #[test]
    fn names_match_without_regard_to_case_and_need_no_value() {
        assert_eq!(
            stripped("https://a.example/?GCLID=1&Fbclid=2&k=v"),
            "https://a.example/?k=v"
        );
        assert_eq!(
            stripped("https://a.example/?k=v&gclid"),
            "https://a.example/?k=v"
        );
        assert_eq!(
            stripped("https://a.example/?gclid=&k=v"),
            "https://a.example/?k=v"
        );
        assert_eq!(
            stripped("https://a.example/?gclid=1&gclid=2&k=v&fbclid=3"),
            "https://a.example/?k=v"
        );
    }

    #[test]
    fn stripping_twice_changes_nothing_more() {
        let once = strip_click_ids(&url("https://a.example/?gclid=1&k=v&msclkid=2"));
        assert_eq!(strip_click_ids(&once), once);
    }
}
