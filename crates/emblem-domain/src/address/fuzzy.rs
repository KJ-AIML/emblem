//! `score`: how well a typed query matches one candidate string.
//!
//! The match is on bytes, ASCII case folded, and it is a subsequence match: the query's bytes
//! must appear in the candidate in order, with anything between them. A query of 4 bytes or more
//! may also leave out one byte, which forgives one wrong letter (`gethub`), a swapped pair
//! (`gtihub`) and a missing or extra one at either end. Two mistakes are not forgiven.
//!
//! It runs over every history entry on every keystroke, so it allocates nothing: two forward
//! cursors (exact, and with the one byte left out) find where a match ends, and one backward
//! pass from there scores the tightest match that ends at the same place.

/// A query shorter than this is matched exactly. With one byte left out, a 3-byte query would
/// match almost anything.
pub const MIN_FORGIVEN_LEN: usize = 4;

/// Scores `candidate` against `query`. `None` means no match; a higher score is a better match.
/// An empty query matches everything with score 0; any other match scores at least 1.
///
/// What raises a score: a match at the start of the candidate or right after a separator
/// (`.`, `/`, `-`, a space, ...), matched bytes that sit side by side, and few bytes in between.
/// What lowers it: leaving a byte out (the score is halved), bytes before the first match, and a
/// long candidate.
pub fn score(query: &[u8], candidate: &[u8]) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    let (end, left_out) = locate(query, candidate)?;
    tighten(query, candidate, end, left_out)
}

// Scoring weights. A matched byte is worth `MATCH`; the rest decide between two matches.
const MATCH: u32 = 16;
/// Matched bytes side by side.
const ADJACENT: u32 = 12;
/// A match at the start of the candidate or right after a separator.
const BOUNDARY: u32 = 10;
/// The first query byte matches the first candidate byte.
const PREFIX: u32 = 14;
/// The cost of the first byte skipped between two matches, and of each one after it (up to
/// `GAP_MAX_EXTRA`).
const GAP_START: u32 = 3;
const GAP_EXTEND: u32 = 1;
const GAP_MAX_EXTRA: u32 = 8;
/// The cost of each byte before the first match (up to `LEADING_MAX`).
const LEADING: u32 = 1;
const LEADING_MAX: u32 = 6;
/// One point off for every this many bytes in the candidate: a tie goes to the shorter one.
const LENGTH_STEP: u32 = 16;

fn same(a: u8, b: u8) -> bool {
    a.eq_ignore_ascii_case(&b)
}

/// The index just after the first `q` in `candidate` at or after `from`.
fn after(candidate: &[u8], from: usize, q: u8) -> Option<usize> {
    let rest = candidate.get(from..)?;
    rest.iter().position(|&c| same(c, q)).map(|p| from + p + 1)
}

/// Where the leftmost match ends, and which query byte it left out (`None` for an exact match).
/// The result is the index of the last matched candidate byte.
///
/// Two cursors move through the query together. `exact` is the index after the leftmost match
/// of the bytes so far; `forgiven` is the same with one byte left out, and which one. Leaving a
/// byte out costs nothing in position, so from `exact` it is always possible: `forgiven` is the
/// smaller of "match this byte after the forgiven cursor" and "leave this byte out, staying at
/// the exact cursor". A smaller cursor never loses a match a larger one would find.
fn locate(query: &[u8], candidate: &[u8]) -> Option<(usize, Option<usize>)> {
    let may_leave_out = query.len() >= MIN_FORGIVEN_LEN;
    let mut exact = Some(0_usize);
    let mut forgiven: Option<(usize, usize)> = None;
    for (i, &q) in query.iter().enumerate() {
        let next_exact = exact.and_then(|from| after(candidate, from, q));
        let kept = forgiven.and_then(|(from, left)| after(candidate, from, q).map(|c| (c, left)));
        let spent = if may_leave_out {
            exact.map(|from| (from, i))
        } else {
            None
        };
        forgiven = match (kept, spent) {
            (Some(a), Some(b)) => Some(if b.0 < a.0 { b } else { a }),
            (a, b) => a.or(b),
        };
        exact = next_exact;
        if exact.is_none() && forgiven.is_none() {
            return None;
        }
    }
    match (exact, forgiven) {
        (Some(cursor), _) => Some((cursor.checked_sub(1)?, None)),
        (None, Some((cursor, left))) => Some((cursor.checked_sub(1)?, Some(left))),
        (None, None) => None,
    }
}

/// Scores the tightest match that ends at `end`, found from the right: each query byte (but
/// `left_out`) takes the last candidate byte that is still before the one to its right. That
/// closes the gaps a leftmost match leaves (`a-b-abc` for `abc`).
fn tighten(query: &[u8], candidate: &[u8], end: usize, left_out: Option<usize>) -> Option<u32> {
    let mut gain = 0_u32;
    let mut loss = 0_u32;
    let mut right: Option<usize> = None;
    let mut limit = end.checked_add(1)?;
    for (i, &q) in query.iter().enumerate().rev() {
        if Some(i) == left_out {
            continue;
        }
        let p = candidate.get(..limit)?.iter().rposition(|&c| same(c, q))?;
        gain = gain.saturating_add(MATCH);
        if p == 0 || candidate.get(p - 1).is_some_and(|&b| !is_word(b)) {
            gain = gain.saturating_add(BOUNDARY);
        }
        if let Some(r) = right {
            let gap = r.saturating_sub(p).saturating_sub(1);
            if gap == 0 {
                gain = gain.saturating_add(ADJACENT);
            } else {
                let extra = small(gap - 1).min(GAP_MAX_EXTRA);
                loss = loss.saturating_add(GAP_START + extra * GAP_EXTEND);
            }
        }
        right = Some(p);
        limit = p;
    }
    let first = right?;
    if first == 0 {
        gain = gain.saturating_add(PREFIX);
    } else {
        loss = loss.saturating_add(small(first).min(LEADING_MAX) * LEADING);
    }
    loss = loss.saturating_add(small(candidate.len()) / LENGTH_STEP);
    let mut score = gain.saturating_sub(loss).max(1);
    if left_out.is_some() {
        score = (score / 2).max(1);
    }
    Some(score)
}

/// Part of a word: a letter or digit, or a byte of a non-ASCII character.
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || !b.is_ascii()
}

/// A length as a `u32`, saturating (`as` is denied).
fn small(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(q: &str, c: &str) -> Option<u32> {
        score(q.as_bytes(), c.as_bytes())
    }

    #[test]
    fn fuzzy_forgives_one_typo() {
        // A swapped pair, a wrong letter, an extra letter, a missing letter, at either end.
        for q in [
            "gtihub", "gethub", "gitthub", "githb", "bithub", "githuz", "githubb", "ggithub",
        ] {
            assert!(s(q, "github.com").is_some(), "{q}");
        }
        // And the typo scores below the clean query.
        let clean = s("github", "github.com").unwrap();
        let typo = s("gtihub", "github.com").unwrap();
        assert!(typo < clean, "{typo} < {clean}");
    }

    #[test]
    fn fuzzy_rejects_unrelated() {
        assert_eq!(s("zebra", "github.com"), None);
        assert_eq!(s("rust", "github.com"), None);
        // Two mistakes are one too many.
        assert_eq!(s("gxthxb", "github.com"), None);
        assert_eq!(s("gtiuhb", "github.com"), None);
        // The query is longer than the candidate.
        assert_eq!(s("github.com/rust", "github"), None);
        // Nothing to match in.
        assert_eq!(s("abc", ""), None);
        // A short query is not forgiven: "gz" has no z to find.
        assert_eq!(s("gz", "github"), None);
        assert_eq!(s("gxt", "github"), None);
        // Order matters: the bytes must come in the query's order.
        assert_eq!(s("buhtig", "github.com"), None);
    }

    #[test]
    fn fuzzy_is_case_insensitive_and_byte_level() {
        assert_eq!(s("GITHUB", "github.com"), s("github", "github.com"));
        assert_eq!(s("github", "GitHub.COM"), s("github", "github.com"));
        // Non-ASCII bytes compare as they are: no folding for `Ü`, so that byte is the one
        // mistake the match forgives, and the score shows it.
        assert!(s("bücher", "xn--bücher.de").is_some());
        let exact = s("bücher", "bücher.de").unwrap();
        let upper = s("BÜCHER", "bücher.de").unwrap();
        assert!(upper < exact, "{upper} < {exact}");
    }

    #[test]
    fn fuzzy_subsequence_gaps_are_allowed() {
        assert!(s("ghb", "github.com").is_some());
        assert!(s("rustlang", "rust-lang.org").is_some());
        assert!(s("gh.c", "github.com").is_some());
    }

    #[test]
    fn fuzzy_empty_query_matches_everything() {
        assert_eq!(s("", "anything"), Some(0));
        assert_eq!(s("", ""), Some(0));
    }

    #[test]
    fn fuzzy_a_match_always_scores_at_least_one() {
        let long = "x".repeat(5000) + "abcd";
        assert!(s("abcd", &long).unwrap() >= 1);
        assert!(s("abxd", &long).unwrap() >= 1);
    }

    #[test]
    fn fuzzy_prefers_the_start_and_the_unbroken() {
        // A prefix beats the same bytes in the middle.
        assert!(s("git", "github.com") > s("git", "legit.com"));
        // Side by side beats scattered.
        assert!(s("rust", "rust-lang.org") > s("rust", "r-u-s-t.org"));
        // A match after a separator beats one in the middle of a word.
        assert!(s("hub", "my-hub.com") > s("hub", "github.com"));
        // A shorter candidate beats a longer one with the same match.
        assert!(s("github", "github.com") > s("github", "github.com/rust-lang/rust/issues"));
    }

    #[test]
    fn fuzzy_finds_the_tightest_match_not_the_first() {
        // Left to right, "abc" takes a(0) b(2) c(6) in "a-b-abc". The match that counts is the
        // unbroken one at the end, so the score is the same as where nothing comes before it.
        assert_eq!(s("abc", "a-b-abc"), s("abc", "q-q-abc"));
        assert_eq!(s("abc", "xx-abc"), s("abc", "yy-abc"));
        // And it is better than the scattered match the same letters make elsewhere.
        assert!(s("abc", "a-b-abc") > s("abc", "a-b-xxxxxxxxxxxxxxc"));
    }

    #[test]
    fn fuzzy_a_scattered_exact_match_beats_a_neat_forgiven_one() {
        // "abcd" is all there in the first, spread out; the second leaves out the `c` but is
        // a clean prefix. Without the halving the second would win.
        let exact = s("abcd", "axxbxxcxxdxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx").unwrap();
        let forgiven = s("abcd", "abd.com").unwrap();
        assert!(exact > forgiven, "{exact} > {forgiven}");
    }

    #[test]
    fn fuzzy_exact_match_is_preferred_over_a_forgiven_one() {
        // "rust" is found as it is, so the score is not halved.
        let exact = s("rust", "rust.rs").unwrap();
        let forgiven = s("rusx", "rust.rs").unwrap();
        assert!(exact > forgiven);
    }
}
