//! Which saved sign-ins a sign-in field is offered (P4 decision 7): the exact site's, then, for a
//! field that clearly is a sign-in's (`wide`), its https siblings on the same registrable domain.
//!
//! - **Exact:** the same `Site` (scheme, host, port).
//! - **Siblings:** only for a `wide` field: both https, the same port, another host, and the same
//!   registrable domain, which an IP address, `localhost` and a bare public suffix never have.
//! - http and https never meet, in either direction. Each group is newest first (`last_used_s`,
//!   never used last), then by username; a login is listed once.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use std::cmp::Reverse;
use std::collections::BTreeSet;

use super::{Kept, Site};
use emblem_primitives::LoginId;

/// What the forms script found focused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum FieldKind {
    Password,
    Username,
    /// The name box of a first step (the password comes on the next page).
    FirstStepName,
}

/// A field's box in points, from the page view's top-left. The web engine checks every number is
/// finite and inside 0..=100,000 before one is made, so `Eq` holds (no NaN ever reaches here).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Eq for PageRect {}

/// The offer's two groups, each newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offers {
    pub exact: Vec<LoginId>,
    pub siblings: Vec<LoginId>,
}

/// The saved sign-ins `page`'s field is offered. `kind` does not change the groups: a first
/// step's name box is as wide as the forms script says (`wide`).
pub fn offers(page: &Site, _kind: FieldKind, wide: bool, kept: &[Kept]) -> Offers {
    let page_domain = page.registrable();
    let siblings_too = wide && !page.is_clear() && page_domain.is_some();
    let mut seen = BTreeSet::new();
    let mut exact: Vec<&Kept> = Vec::new();
    let mut siblings: Vec<&Kept> = Vec::new();
    for k in kept {
        if !seen.insert(k.id) {
            continue;
        }
        if k.site == *page {
            exact.push(k);
        } else if siblings_too
            && !k.site.is_clear()
            && k.site.port() == page.port()
            && k.site.host() != page.host()
            && k.site.registrable() == page_domain
        {
            siblings.push(k);
        }
    }
    Offers {
        exact: newest_first(exact),
        siblings: newest_first(siblings),
    }
}

fn newest_first(mut group: Vec<&Kept>) -> Vec<LoginId> {
    group.sort_by(|a, b| {
        (Reverse(a.last_used_s), &a.user, a.id).cmp(&(Reverse(b.last_used_s), &b.user, b.id))
    });
    group.into_iter().map(|k| k.id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::Username;

    fn kept(id: u64, site: &str, user: &str, last: Option<u64>) -> Kept {
        Kept {
            id: LoginId(id),
            site: Site::parse(site).unwrap(),
            user: Username::new(user).unwrap(),
            last_used_s: last,
        }
    }

    fn ids(v: &[u64]) -> Vec<LoginId> {
        v.iter().map(|n| LoginId(*n)).collect()
    }

    #[test]
    fn exact_is_the_same_site_and_siblings_need_wide_https() {
        let list = [
            kept(1, "https://example.com", "a", Some(10)),
            kept(2, "https://accounts.example.com", "b", Some(30)),
            kept(3, "http://example.com", "c", Some(40)),
            kept(4, "https://example.com:8443", "d", None),
            kept(5, "https://mail.example.com", "e", Some(20)),
            kept(6, "https://example.org", "f", Some(50)),
            kept(7, "https://example.com", "g", Some(10)),
        ];
        let page = Site::parse("https://example.com").unwrap();
        let wide = offers(&page, FieldKind::Password, true, &list);
        assert_eq!(wide.exact, ids(&[1, 7]), "tie on last used: by username");
        assert_eq!(wide.siblings, ids(&[2, 5]), "newest first");
        let narrow = offers(&page, FieldKind::Password, false, &list);
        assert_eq!(narrow.exact, ids(&[1, 7]));
        assert!(narrow.siblings.is_empty());
        let name = offers(&page, FieldKind::FirstStepName, false, &list);
        assert!(name.siblings.is_empty());
        let clear = Site::parse("http://example.com").unwrap();
        let on_http = offers(&clear, FieldKind::Password, true, &list);
        assert_eq!(on_http.exact, ids(&[3]));
        assert!(on_http.siblings.is_empty(), "no siblings on http");
    }

    #[test]
    fn ip_and_localhost_get_exact_only() {
        let list = [
            kept(1, "https://127.0.0.1", "a", None),
            kept(2, "https://127.0.0.2", "b", None),
            kept(3, "https://localhost", "c", None),
            kept(4, "https://app.localhost", "d", None),
        ];
        for (page, want) in [
            ("https://127.0.0.1", 1),
            ("https://localhost", 3),
            ("https://app.localhost", 4),
        ] {
            let got = offers(
                &Site::parse(page).unwrap(),
                FieldKind::Password,
                true,
                &list,
            );
            assert_eq!(got.exact, ids(&[want]), "{page}");
            assert!(got.siblings.is_empty(), "{page}");
        }
    }

    #[test]
    fn a_login_listed_twice_is_offered_once() {
        let list = [
            kept(1, "https://example.com", "a", None),
            kept(1, "https://example.com", "a", None),
        ];
        let page = Site::parse("https://example.com").unwrap();
        assert_eq!(
            offers(&page, FieldKind::Username, true, &list).exact,
            ids(&[1])
        );
    }
}
