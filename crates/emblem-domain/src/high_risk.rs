//! High-risk origins (ADR-010 decision 5, last bullet; MCP 3e-ii): the sites where a held agent
//! call needs Touch ID or the Mac's password after **Allow once**, on top of the confirmation bar.
//!
//! Two sources, both matched by `covers`: the site itself or a subdomain of it, never a substring
//! (`evil-paypal.com` and `paypal.com.evil.com` are not `paypal.com`).
//!
//! - `HIGH_RISK_SITES`: a small built-in table (email, banking and payments, health), on while the
//!   setting `agent_confirm_builtin` is (it is by default).
//! - The person's own list, `agent_confirm_hosts` ("Always confirm agent actions with Touch ID
//!   on"), each entry made by `listed_host`.
//!
//! Pure: no I/O, no clock.

use emblem_blueprint::Settings;
use emblem_primitives::{SiteUrl, WebOrigin};

use crate::consequence::Risk;
use crate::shield::plain_host;

/// Why a site is high-risk: what the bar says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// A webmail service.
    Email,
    /// A bank or a payment service.
    Money,
    /// A health record portal.
    Health,
    /// On the person's own list in Settings.
    Listed,
}

impl Category {
    /// The bar's name for such a site: "Email site", "Banking or payments site".
    pub fn site_words(self) -> &'static str {
        match self {
            Category::Email => "Email site",
            Category::Money => "Banking or payments site",
            Category::Health => "Health site",
            Category::Listed => "Site on your Touch ID list",
        }
    }
}

/// The built-in high-risk sites, each with its category. **Deliberately small:** well-known
/// webmail, payment services and banks (among them the owner's Thai banks), and one health portal.
/// It is no attempt at a complete list of such sites. The person extends it in Settings ("Always
/// confirm agent actions with Touch ID on"), and can turn it off ("Touch ID for agent actions
/// on bank, email and health sites"). Each entry covers itself and its subdomains (`covers`).
///
/// Left out on purpose: `kbank.com`, which no source checked names as Kasikornbank's (its site is
/// `kasikornbank.com`).
pub const HIGH_RISK_SITES: &[(&str, Category)] = &[
    // Email.
    ("gmail.com", Category::Email),
    ("mail.google.com", Category::Email),
    ("outlook.live.com", Category::Email),
    ("outlook.office.com", Category::Email),
    ("outlook.office365.com", Category::Email),
    ("mail.yahoo.com", Category::Email),
    ("icloud.com", Category::Email),
    ("proton.me", Category::Email),
    ("mail.proton.me", Category::Email),
    ("fastmail.com", Category::Email),
    // Payments and banks.
    ("paypal.com", Category::Money),
    ("stripe.com", Category::Money),
    ("wise.com", Category::Money),
    ("revolut.com", Category::Money),
    ("chase.com", Category::Money),
    ("bankofamerica.com", Category::Money),
    ("wellsfargo.com", Category::Money),
    ("citi.com", Category::Money),
    ("capitalone.com", Category::Money),
    ("hsbc.com", Category::Money),
    ("barclays.co.uk", Category::Money),
    // Thai banks.
    ("kasikornbank.com", Category::Money),
    ("scb.co.th", Category::Money),
    ("krungthai.com", Category::Money),
    ("bangkokbank.com", Category::Money),
    ("krungsri.com", Category::Money),
    ("ttbbank.com", Category::Money),
    ("gsb.or.th", Category::Money),
    // Health.
    ("mychart.com", Category::Health),
];

/// Four dot-separated numbers: an IPv4 address, which has no subdomains.
fn is_ipv4(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    labels.len() == 4
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit()))
}

/// Does the entry `entry` (a host name, lower case) cover the page host `host`: the same host, or
/// a subdomain of it (`www.paypal.com` under `paypal.com`)? Never a substring: `evil-paypal.com`
/// and `paypal.com.evil.com` are not under `paypal.com`. An IP address covers only itself. Case
/// and one trailing dot of `host` are ignored.
pub fn covers(entry: &str, host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if entry.is_empty() || host.is_empty() {
        return false;
    }
    if host == entry {
        return true;
    }
    if is_ipv4(entry) || is_ipv4(&host) {
        return false;
    }
    host.strip_suffix(entry)
        .is_some_and(|rest| rest.ends_with('.') && rest.len() > 1)
}

/// The built-in category of the page host `host`, if `HIGH_RISK_SITES` covers it.
pub fn builtin_category(host: &str) -> Option<Category> {
    HIGH_RISK_SITES
        .iter()
        .find(|(entry, _)| covers(entry, host))
        .map(|(_, c)| *c)
}

/// How strongly a held call on a page of `host` must be confirmed, with `settings`: `High` when
/// the built-in table covers it (and `agent_confirm_builtin` is on: its category), or when an
/// entry of `agent_confirm_hosts` covers it (`Listed`); else `Normal`.
pub fn risk_of_host(host: &str, settings: &Settings) -> Risk {
    if settings.agent_confirm_builtin
        && let Some(c) = builtin_category(host)
    {
        return Risk::High(c);
    }
    if settings
        .agent_confirm_hosts
        .iter()
        .any(|entry| covers(entry, host))
    {
        return Risk::High(Category::Listed);
    }
    Risk::Normal
}

/// `risk_of_host` for the host of `origin` (its scheme and port do not matter).
pub fn risk_of(origin: &WebOrigin, settings: &Settings) -> Risk {
    risk_of_host(origin.host(), settings)
}

/// The site of `origin`: its registrable domain, or its host when it has none (`localhost`).
pub fn site_of(origin: &WebOrigin) -> &str {
    let host = origin.host();
    psl::domain_str(host).unwrap_or(host)
}

/// The most characters of what the person typed an error repeats.
const SHOWN_CHARS: usize = 60;

/// An entry of "Always confirm agent actions with Touch ID on" from what the person typed: the
/// host name as a page's origin carries it (lower case, one trailing dot dropped, an
/// internationalised name in its `xn--` form, an IPv4 address in its dotted form), or why it can't
/// be one, in words for the notice bar. Refused: a scheme, a path, a port, an IPv6 address, a bare
/// domain ending (`com`, `co.th`), and anything that is no host name.
pub fn listed_host(text: &str) -> Result<String, String> {
    let typed = text.trim();
    let shown: String = typed.chars().take(SHOWN_CHARS).collect();
    if typed.is_empty() {
        return Err("type a site name, such as mybank.example".to_owned());
    }
    if typed.contains("://") {
        return Err(format!(
            "`{shown}`: type the site name only, without http:// or https://"
        ));
    }
    if typed.contains(['/', '?', '#', '\\']) {
        return Err(format!(
            "`{shown}`: type the site name only, without a path"
        ));
    }
    if typed.starts_with('[') || typed.matches(':').count() > 1 {
        return Err(format!("`{shown}`: IPv6 addresses can't be listed"));
    }
    if typed.contains(':') {
        return Err(format!("`{shown}`: type the site name without a port"));
    }
    if typed.contains(['@', ' ', '\t']) {
        return Err(format!("`{shown}` is not a site name"));
    }
    // The URL parser makes the host as a page's origin will carry it: lower case, an
    // internationalised name in its `xn--` form, any IPv4 spelling as a dotted quad.
    let host = SiteUrl::parse(&format!("https://{typed}/"))
        .ok()
        .and_then(|url| url.web_origin())
        .map(|origin| origin.host().to_owned())
        .and_then(|host| plain_host(&host))
        .ok_or_else(|| format!("`{shown}` is not a site name"))?;
    if crate::site_identity::is_public_suffix(&host) {
        return Err(format!(
            "`{shown}` is a domain ending many sites share; type one site, such as mybank.{host}"
        ));
    }
    Ok(host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn settings(builtin: bool, listed: &[&str]) -> Settings {
        Settings {
            agent_confirm_builtin: builtin,
            agent_confirm_hosts: listed.iter().map(|s| (*s).to_owned()).collect(),
            ..Settings::default()
        }
    }

    fn origin(s: &str) -> WebOrigin {
        SiteUrl::parse(s).unwrap().web_origin().unwrap()
    }

    /// The built-in table, the site and its subdomains, and the near-misses that must not match.
    #[test]
    fn the_builtin_list_covers_sites_and_subdomains_never_substrings() {
        let on = settings(true, &[]);
        for (url, want) in [
            ("https://paypal.com/", Risk::High(Category::Money)),
            (
                "https://www.paypal.com/checkout",
                Risk::High(Category::Money),
            ),
            ("https://WWW.PayPal.COM/", Risk::High(Category::Money)),
            ("http://paypal.com:8080/", Risk::High(Category::Money)),
            (
                "https://mail.google.com/mail/u/0",
                Risk::High(Category::Email),
            ),
            ("https://gmail.com/", Risk::High(Category::Email)),
            (
                "https://outlook.office365.com/",
                Risk::High(Category::Email),
            ),
            ("https://account.proton.me/", Risk::High(Category::Email)),
            ("https://www.icloud.com/mail", Risk::High(Category::Email)),
            (
                "https://online.bangkokbank.com/",
                Risk::High(Category::Money),
            ),
            ("https://www.kasikornbank.com/", Risk::High(Category::Money)),
            ("https://www.scb.co.th/", Risk::High(Category::Money)),
            ("https://www.gsb.or.th/", Risk::High(Category::Money)),
            (
                "https://online.barclays.co.uk/",
                Risk::High(Category::Money),
            ),
            ("https://www.mychart.com/", Risk::High(Category::Health)),
            // Near-misses.
            ("https://evil-paypal.com/", Risk::Normal),
            ("https://paypal.com.evil.com/", Risk::Normal),
            ("https://paypalcom.example/", Risk::Normal),
            ("https://mypaypal.com/", Risk::Normal),
            ("https://paypal.co/", Risk::Normal),
            ("https://google.com/", Risk::Normal),
            ("https://www.google.com/search?q=gmail.com", Risk::Normal),
            ("https://docs.google.com/", Risk::Normal),
            ("https://notmail.google.com.example/", Risk::Normal),
            ("https://yahoo.com/", Risk::Normal),
            ("https://evilgsb.or.th/", Risk::Normal),
            ("https://or.th/", Risk::Normal),
            ("https://shop.example/?to=paypal.com", Risk::Normal),
            ("https://kbank.com/", Risk::Normal),
        ] {
            assert_eq!(risk_of(&origin(url), &on), want, "{url}");
        }
    }

    /// The switch turns the built-in table off; the person's list is on either way.
    #[test]
    fn the_switch_and_the_persons_list() {
        let paypal = origin("https://www.paypal.com/");
        assert_eq!(risk_of(&paypal, &settings(false, &[])), Risk::Normal);
        assert_eq!(
            risk_of(&paypal, &settings(false, &["paypal.com"])),
            Risk::High(Category::Listed)
        );
        // The table's category wins when both cover the site.
        assert_eq!(
            risk_of(&paypal, &settings(true, &["paypal.com"])),
            Risk::High(Category::Money)
        );
        let mine = settings(false, &["mybank.example", "127.0.0.1"]);
        for (url, want) in [
            ("https://mybank.example/", Risk::High(Category::Listed)),
            (
                "https://login.mybank.example/",
                Risk::High(Category::Listed),
            ),
            ("https://evil-mybank.example/", Risk::Normal),
            ("https://mybank.example.evil.com/", Risk::Normal),
            ("http://127.0.0.1:5000/", Risk::High(Category::Listed)),
            ("http://127.0.0.2:5000/", Risk::Normal),
            ("http://localhost:5000/", Risk::Normal),
        ] {
            assert_eq!(risk_of(&origin(url), &mine), want, "{url}");
        }
        // By default: the table on, no list of the person's.
        let default = Settings::default();
        assert!(default.agent_confirm_builtin);
        assert!(default.agent_confirm_hosts.is_empty());
        assert_eq!(risk_of(&paypal, &default), Risk::High(Category::Money));
        assert_eq!(
            risk_of(&origin("https://shop.example/"), &default),
            Risk::Normal
        );
    }

    #[test]
    fn covers_is_a_label_suffix_and_an_ip_is_only_itself() {
        assert!(covers("paypal.com", "paypal.com"));
        assert!(covers("paypal.com", "a.b.paypal.com"));
        assert!(covers("paypal.com", "www.paypal.com."));
        assert!(!covers("paypal.com", ".paypal.com"));
        assert!(!covers("paypal.com", "xpaypal.com"));
        assert!(!covers("paypal.com", "paypal.com.evil"));
        assert!(!covers("", "paypal.com"));
        assert!(!covers("paypal.com", ""));
        assert!(covers("10.0.0.1", "10.0.0.1"));
        assert!(!covers("0.0.1", "10.0.0.1"));
        assert!(!covers("0.0.0.1", "10.0.0.0.1"));
    }

    /// The table is one table: lower-case host names that `listed_host` would keep as they are,
    /// none twice, and no bare domain ending.
    #[test]
    fn the_table_is_tidy() {
        let mut seen = BTreeSet::new();
        for (entry, _) in HIGH_RISK_SITES {
            assert_eq!(listed_host(entry).as_deref(), Ok(*entry), "{entry}");
            assert!(seen.insert(*entry), "{entry} twice");
        }
        assert!(!seen.contains("kbank.com"));
        assert_eq!(Category::Money.site_words(), "Banking or payments site");
    }

    /// What the person may type, in what form it is kept, and why anything else is refused.
    #[test]
    fn a_listed_host_is_a_plain_host_name() {
        for (typed, kept) in [
            ("mybank.example", "mybank.example"),
            ("  MyBank.Example. ", "mybank.example"),
            ("127.0.0.1", "127.0.0.1"),
            ("localhost", "localhost"),
            ("bücher.de", "xn--bcher-kva.de"),
            ("BÜCHER.de", "xn--bcher-kva.de"),
            ("xn--bcher-kva.de", "xn--bcher-kva.de"),
            ("ธนาคาร.example", "xn--42c3bd5b5db.example"),
        ] {
            assert_eq!(listed_host(typed).as_deref(), Ok(kept), "{typed}");
        }
        for (typed, why) in [
            ("", "type a site name"),
            ("   ", "type a site name"),
            ("https://mybank.example", "without http:// or https://"),
            ("http://mybank.example/", "without http:// or https://"),
            ("mybank.example/login", "without a path"),
            ("mybank.example?x=1", "without a path"),
            ("mybank.example:8443", "without a port"),
            ("[::1]", "IPv6"),
            ("::1", "IPv6"),
            ("user@mybank.example", "is not a site name"),
            ("my bank.example", "is not a site name"),
            ("bad..example", "is not a site name"),
            ("com", "domain ending"),
            ("co.th", "domain ending"),
        ] {
            let err = listed_host(typed).expect_err(typed);
            assert!(err.contains(why), "{typed}: {err}");
        }
        // A long entry is cut in the error.
        let long = "a".repeat(500);
        assert!(listed_host(&format!("{long}/")).unwrap_err().len() < 120);
    }
}
