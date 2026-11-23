//! Property tests of the vault's rules (P4 Stream B), on a seeded xorshift generator (no crate):
//! the offers never cross a scheme, a port or a registrable domain; the CSV reader never panics
//! and reads back what a writer wrote; `plan` is idempotent. Each failure names its case seed:
//! `Gen::new(seed)` replays it.

use std::collections::BTreeSet;

use emblem_primitives::{LoginId, Username};

use super::import::{self, ImportReport, Parsed};
use super::{FieldKind, Kept, Site, offers};

/// The base seed. A failing case prints its own seed (`case_seed`).
const SEED: u64 = 0x5EED_0FE3_B1E3_0004;

fn case_seed(i: u64) -> u64 {
    SEED ^ i.wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// xorshift64*.
struct Gen(u64);

impl Gen {
    fn new(seed: u64) -> Gen {
        Gen(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        let n = u64::try_from(n).unwrap();
        usize::try_from(self.next() % n).unwrap()
    }

    fn below_u64(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }
}

const HOSTS: [&str; 24] = [
    "example.com",
    "accounts.example.com",
    "mail.example.com",
    "www.example.com",
    "a.b.example.com",
    "example.org",
    "example.co.uk",
    "shop.example.co.uk",
    "other.co.uk",
    "co.uk",
    "alice.github.io",
    "bob.github.io",
    "x.alice.github.io",
    "github.io",
    "127.0.0.1",
    "127.0.0.2",
    "10.0.0.2",
    "x.app.localhost",
    "[::1]",
    "localhost",
    "app.localhost",
    "bücher.de",
    "login.xn--bcher-kva.de",
    "аpple.com",
];
const SCHEMES: [&str; 2] = ["http", "https"];
const PORTS: [Option<u16>; 6] = [None, None, Some(443), Some(80), Some(8443), Some(8080)];

fn gen_site(g: &mut Gen) -> Site {
    loop {
        let scheme = g.pick(&SCHEMES);
        let host = g.pick(&HOSTS);
        let text = match g.pick(&PORTS) {
            Some(port) => format!("{scheme}://{host}:{port}/login"),
            None => format!("{scheme}://{host}/"),
        };
        if let Some(site) = Site::parse(&text) {
            return site;
        }
    }
}

fn gen_kept(g: &mut Gen) -> Vec<Kept> {
    let n = g.below(20);
    (0..n)
        .map(|_| Kept {
            // A small id range, so a list sometimes holds one id twice.
            id: LoginId(1 + g.below_u64(25)),
            site: gen_site(g),
            user: Username::new(&format!("u{}", g.below(6))).unwrap(),
            last_used_s: if g.chance(4) {
                None
            } else {
                Some(g.below_u64(50))
            },
        })
        .collect()
}

#[test]
fn offers_never_cross_scheme_port_or_registrable_domain() {
    let kinds = [
        FieldKind::Password,
        FieldKind::Username,
        FieldKind::FirstStepName,
    ];
    for i in 0..4_000 {
        let seed = case_seed(i);
        let mut g = Gen::new(seed);
        let page = gen_site(&mut g);
        let kind = *g.pick(&kinds);
        let wide = g.chance(2);
        let kept = gen_kept(&mut g);
        let got = offers(&page, kind, wide, &kept);
        let find = |id: LoginId| kept.iter().find(|k| k.id == id);
        let ctx =
            format!("case seed {seed:#x}: page {page:?} wide {wide} kept {kept:?} got {got:?}");

        // Offers come from the list, each once.
        let all: Vec<LoginId> = got.exact.iter().chain(&got.siblings).copied().collect();
        let unique: BTreeSet<LoginId> = all.iter().copied().collect();
        assert_eq!(unique.len(), all.len(), "a duplicate: {ctx}");
        for id in &all {
            assert!(find(*id).is_some(), "not kept: {ctx}");
        }
        // Exact is the same site, all of them (the first of a repeated id).
        for id in &got.exact {
            assert_eq!(find(*id).map(|k| &k.site), Some(&page), "exact: {ctx}");
        }
        let want_exact: BTreeSet<LoginId> = kept
            .iter()
            .filter(|k| find(k.id).is_some_and(|first| first.site == page))
            .map(|k| k.id)
            .collect();
        assert_eq!(
            got.exact.iter().copied().collect::<BTreeSet<_>>(),
            want_exact,
            "exact is every same-site login: {ctx}"
        );
        // Siblings: wide, https both, the same port, the same registrable domain, another host.
        let page_domain = page.registrable();
        for id in &got.siblings {
            let k = find(*id).unwrap();
            assert!(wide, "siblings without wide: {ctx}");
            assert!(
                !page.is_clear() && !k.site.is_clear(),
                "siblings on http: {ctx}"
            );
            assert_eq!(k.site.port(), page.port(), "siblings across ports: {ctx}");
            assert!(
                page_domain.is_some(),
                "siblings of an IP or localhost: {ctx}"
            );
            assert_eq!(
                k.site.registrable(),
                page_domain,
                "siblings across domains: {ctx}"
            );
            assert_ne!(
                k.site.host(),
                page.host(),
                "a sibling on the page's host: {ctx}"
            );
        }
        let ip_or_local = page.host().starts_with('[')
            || page.host().bytes().all(|b| b.is_ascii_digit() || b == b'.')
            || page.host() == "localhost"
            || page.host().ends_with(".localhost");
        if ip_or_local || !wide || page.is_clear() {
            assert!(got.siblings.is_empty(), "exact only: {ctx}");
        }
        // Newest first.
        for group in [&got.exact, &got.siblings] {
            let used: Vec<Option<u64>> = group
                .iter()
                .map(|id| find(*id).and_then(|k| k.last_used_s))
                .collect();
            for w in used.windows(2) {
                let key = |u: Option<u64>| u.map_or(0, |s| s + 1);
                assert!(key(w[0]) >= key(w[1]), "order by last used: {ctx}");
            }
        }
    }
}

// ---- the CSV ----------------------------------------------------------------------------------

const PIECES: [&[u8]; 16] = [
    b",",
    b"\"",
    b"\"\"",
    b"\r\n",
    b"\n",
    b"\r",
    b"url,username,password\n",
    b"name,url,username,password,note\n",
    b"https://a.example",
    b"android://x@y/",
    b"=HYPERLINK(\"https://evil.example\")",
    b"\0",
    b"\xEF\xBB\xBF",
    b"\xFF\xFE",
    b"\xFE\xFF",
    b"\xC3",
];

#[test]
fn parse_csv_never_panics_on_any_bytes() {
    for i in 0..10_000 {
        let seed = case_seed(i);
        let mut g = Gen::new(seed);
        let len = g.below(4_097);
        let mut bytes = Vec::with_capacity(len + 64);
        while bytes.len() < len {
            if g.chance(2) {
                bytes.push(g.next().to_le_bytes()[0]);
            } else {
                bytes.extend_from_slice(g.pick(&PIECES));
            }
        }
        let got = std::panic::catch_unwind(|| import::parse_csv(&bytes).map(|p| p.rows.len()));
        assert!(got.is_ok(), "parse_csv panicked: case seed {seed:#x}");
    }
}

const TEXT_CHARS: [char; 14] = [
    'a', 'Z', '7', ' ', ',', '"', '\'', '=', 'é', 'ä', '中', '😀', '@', '\t',
];

fn gen_text(g: &mut Gen, max: usize, newlines: bool) -> String {
    let n = 1 + g.below(max);
    let mut s = String::new();
    for _ in 0..n {
        if newlines && g.chance(8) {
            s.push_str(g.pick(&["\n", "\r\n", "\r"]));
        } else {
            let c = *g.pick(&TEXT_CHARS);
            // A username has no control character (`Username::new`).
            if c == '\t' && !newlines {
                s.push('t');
            } else {
                s.push(c);
            }
        }
    }
    s
}

/// A row as a test writes it: `(site text, username, password)`.
type Row = (String, String, String);

fn field(text: &str) -> String {
    if text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

/// The test-only writer: a header, then each row, every field quoted when it has to be.
fn write_csv(rows: &[Row], crlf: bool) -> String {
    let end = if crlf { "\r\n" } else { "\n" };
    let mut out = format!("url,username,password{end}");
    for (url, user, password) in rows {
        out.push_str(&format!(
            "{},{},{}{end}",
            field(url),
            field(user),
            field(password)
        ));
    }
    out
}

fn encode(text: &str, how: usize) -> Vec<u8> {
    match how {
        0 => text.as_bytes().to_vec(),
        1 => [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat(),
        2 => {
            let mut out = vec![0xFF, 0xFE];
            text.encode_utf16()
                .for_each(|u| out.extend_from_slice(&u.to_le_bytes()));
            out
        }
        _ => {
            let mut out = vec![0xFE, 0xFF];
            text.encode_utf16()
                .for_each(|u| out.extend_from_slice(&u.to_be_bytes()));
            out
        }
    }
}

fn gen_rows(g: &mut Gen) -> Vec<Row> {
    (0..1 + g.below(12))
        .map(|_| {
            let site = gen_site(g).text();
            let user = if g.chance(3) {
                format!("u{}", g.below(6))
            } else {
                gen_text(g, 12, false).trim().to_owned()
            };
            let password = gen_text(g, 24, true);
            (site, user, password)
        })
        .collect()
}

fn read_back(p: &Parsed) -> Vec<Row> {
    p.rows
        .iter()
        .map(|r| {
            (
                r.site.text(),
                r.user.as_str().to_owned(),
                r.password.expose().to_owned(),
            )
        })
        .collect()
}

#[test]
fn csv_written_by_a_writer_reads_back_the_same() {
    for i in 0..3_000 {
        let seed = case_seed(i);
        let mut g = Gen::new(seed);
        let rows = gen_rows(&mut g);
        let text = write_csv(&rows, g.chance(2));
        let how = g.below(4);
        let parsed = import::parse_csv(&encode(&text, how));
        let parsed = parsed.unwrap_or_else(|e| panic!("case seed {seed:#x}: {e:?}"));
        assert_eq!(
            read_back(&parsed),
            rows,
            "case seed {seed:#x}, encoding {how}"
        );
        assert!(parsed.skipped.is_empty(), "case seed {seed:#x}");
    }
}

#[test]
fn plan_is_idempotent_and_a_second_import_adds_nothing() {
    for i in 0..2_000 {
        let seed = case_seed(i);
        let mut g = Gen::new(seed);
        let mut rows = gen_rows(&mut g);
        // Some rows twice in the file.
        let again: Vec<Row> = rows.iter().filter(|_| g.chance(3)).cloned().collect();
        rows.extend(again);
        let csv = write_csv(&rows, false);
        let parse = || import::parse_csv(csv.as_bytes()).unwrap_or_else(|e| panic!("{e:?}"));
        let saved = gen_kept(&mut g);
        let first = import::plan(parse(), &saved);
        // Planned once more against the same list: nothing moves.
        let twice = import::plan(import::plan(parse(), &saved), &saved);
        assert_eq!(read_back(&twice), read_back(&first), "case seed {seed:#x}");
        // Nothing already saved is planned (never overwritten).
        for r in &first.rows {
            assert!(
                !saved.iter().any(|k| k.site == r.site && k.user == r.user),
                "an already-saved row: case seed {seed:#x}"
            );
        }
        // The same file after the first import: 0 added.
        let mut after = saved.clone();
        for (n, r) in first.rows.iter().enumerate() {
            after.push(Kept {
                id: LoginId(1_000 + u64::try_from(n).unwrap()),
                site: r.site.clone(),
                user: r.user.clone(),
                last_used_s: None,
            });
        }
        let second = import::plan(parse(), &after);
        assert!(second.rows.is_empty(), "case seed {seed:#x}");
        let report = ImportReport {
            added: second.rows.len(),
            ..ImportReport::default()
        };
        assert_eq!(report.added, 0);
    }
}
