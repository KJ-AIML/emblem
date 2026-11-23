//! The Passwords page's lists (P4 decision 19): search, and the list by site.

use std::collections::BTreeMap;

use emblem_primitives::LoginId;

use super::{Kept, Site};

/// The saved sign-ins whose site (`Site::text`) or username contains `query`, without regard to
/// case, in the order given. A blank query is every one.
pub fn filter(kept: &[Kept], query: &str) -> Vec<LoginId> {
    let query = query.trim().to_lowercase();
    kept.iter()
        .filter(|k| {
            query.is_empty()
                || k.site.text().to_lowercase().contains(&query)
                || k.user.as_str().to_lowercase().contains(&query)
        })
        .map(|k| k.id)
        .collect()
}

/// A site's place in `by_site`: host, scheme, port.
type SiteKey<'a> = (&'a str, super::Scheme, Option<u16>);

/// The saved sign-ins grouped by site: by host, then scheme (http first), then port; within a
/// site by username.
pub fn by_site(kept: &[Kept]) -> Vec<(Site, Vec<LoginId>)> {
    let mut groups: BTreeMap<SiteKey<'_>, (Site, Vec<&Kept>)> = BTreeMap::new();
    for k in kept {
        groups
            .entry((k.site.host(), k.site.scheme(), k.site.port()))
            .or_insert_with(|| (k.site.clone(), Vec::new()))
            .1
            .push(k);
    }
    groups
        .into_values()
        .map(|(site, mut list)| {
            list.sort_by(|a, b| (&a.user, a.id).cmp(&(&b.user, b.id)));
            (site, list.into_iter().map(|k| k.id).collect())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::Username;

    fn kept(id: u64, site: &str, user: &str) -> Kept {
        Kept {
            id: LoginId(id),
            site: Site::parse(site).unwrap(),
            user: Username::new(user).unwrap(),
            last_used_s: None,
        }
    }

    fn list() -> Vec<Kept> {
        vec![
            kept(1, "https://zeta.example", "Bob"),
            kept(2, "https://alpha.example", "carol"),
            kept(3, "http://alpha.example", "dave"),
            kept(4, "https://alpha.example:8443", "erin"),
            kept(5, "https://alpha.example", "Alice"),
        ]
    }

    #[test]
    fn filter_is_case_insensitive_on_site_and_username() {
        let l = list();
        let ids = |q: &str| filter(&l, q).into_iter().map(|i| i.0).collect::<Vec<_>>();
        assert_eq!(ids("ALPHA"), [2, 3, 4, 5]);
        assert_eq!(ids("bob"), [1]);
        assert_eq!(ids("HTTP://"), [3]);
        assert_eq!(ids("  "), [1, 2, 3, 4, 5]);
        assert!(ids("nobody").is_empty());
    }

    #[test]
    fn by_site_is_by_host_then_scheme_then_port() {
        let groups = by_site(&list());
        let got: Vec<(String, Vec<u64>)> = groups
            .into_iter()
            .map(|(s, ids)| (s.text(), ids.into_iter().map(|i| i.0).collect()))
            .collect();
        assert_eq!(
            got,
            [
                ("http://alpha.example".to_owned(), vec![3]),
                ("https://alpha.example".to_owned(), vec![5, 2]),
                ("https://alpha.example:8443".to_owned(), vec![4]),
                ("https://zeta.example".to_owned(), vec![1]),
            ]
        );
    }
}
