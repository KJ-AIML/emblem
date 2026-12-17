//! Shared secret and credential redaction for `emblem-mcp` v2 (Phase 2a).
//!
//! Pure, allocation-light, dependency-free redaction used by `emblem-engine`, `emblem-web-wk`,
//! `emblem-web-wv2`, and `emblem-mcp` so sensitive headers, cookie values, storage secrets, and
//! token-looking strings (JWTs, Bearer/Basic credentials, API key prefixes, long base64 tokens)
//! are uniformly replaced with [`REDACTED`] (`"•••"`).

/// Replacement marker for any redacted header, cookie value, or token-looking string.
pub const REDACTED: &str = "•••";

/// Minimum length for a standalone base64/base64url token to be treated as secret-like.
const MIN_BASE64_TOKEN_LEN: usize = 40;

/// Returns `true` if `name` is an HTTP header whose value must always be redacted.
#[must_use]
pub fn is_sensitive_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "x-api-key"
            | "x-auth-token"
            | "x-access-token"
            | "x-session-token"
            | "x-csrf-token"
            | "x-xsrf-token"
    )
}

/// Redacts an HTTP header value: sensitive headers become [`REDACTED`]; all other headers still
/// have token-looking substrings (JWTs, Bearer tokens, long base64) scrubbed.
#[must_use]
pub fn redact_header_value(name: &str, value: &str) -> String {
    if is_sensitive_header(name) {
        REDACTED.to_owned()
    } else {
        redact_tokens(value)
    }
}

/// Redacts a list of `(name, value)` HTTP headers while preserving header order.
#[must_use]
pub fn redact_headers<I, K, V>(headers: I) -> Vec<(String, String)>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
{
    headers
        .into_iter()
        .map(|(k, v)| {
            let name = k.as_ref().to_owned();
            let val = redact_header_value(&name, v.as_ref());
            (name, val)
        })
        .collect()
}

/// Cookie values are always redacted to [`REDACTED`]; callers expose metadata only.
#[must_use]
pub const fn redact_cookie_value(_value: &str) -> &'static str {
    REDACTED
}

/// Returns `true` if a web storage key (`localStorage` / `sessionStorage`) or query parameter name
/// is likely to hold a credential or session token.
#[must_use]
pub fn is_sensitive_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "token",
        "secret",
        "password",
        "passwd",
        "apikey",
        "api_key",
        "api-key",
        "auth",
        "session",
        "jwt",
        "bearer",
        "cookie",
        "credential",
        "private_key",
        "private-key",
        "access_key",
        "access-key",
        "refresh",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

/// Redacts a storage entry value: sensitive keys become [`REDACTED`]; other values have
/// token-looking substrings scrubbed.
#[must_use]
pub fn redact_storage_value(key: &str, value: &str) -> String {
    if is_sensitive_key(key) {
        REDACTED.to_owned()
    } else {
        redact_tokens(value)
    }
}

/// Redacts sensitive query parameter values and token-looking strings inside a URL while keeping
/// the scheme, host, path, and benign query parameters intact.
#[must_use]
pub fn redact_url(url: &str) -> String {
    let (before_frag, frag) = match url.split_once('#') {
        Some((a, b)) => (a, Some(b)),
        None => (url, None),
    };
    let (base, query) = match before_frag.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (before_frag, None),
    };

    let mut out = redact_tokens(base);
    if let Some(q) = query {
        out.push('?');
        for (idx, pair) in q.split('&').enumerate() {
            if idx > 0 {
                out.push('&');
            }
            if let Some((k, v)) = pair.split_once('=') {
                out.push_str(k);
                out.push('=');
                if is_sensitive_key(k) || is_sensitive_query_param(k) {
                    out.push_str(REDACTED);
                } else {
                    out.push_str(&redact_tokens(v));
                }
            } else {
                out.push_str(&redact_tokens(pair));
            }
        }
    }
    if let Some(f) = frag {
        out.push('#');
        out.push_str(&redact_tokens(f));
    }
    out
}

fn is_sensitive_query_param(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "key" | "sig" | "signature" | "code" | "sid" | "state"
    )
}

/// Scans arbitrary text (headers, console logs, response bodies, storage values) and replaces
/// token-looking substrings (JWTs, `Bearer`/`Basic` credentials, known API key prefixes, and long
/// high-entropy base64 strings) with [`REDACTED`].
#[must_use]
pub fn redact_tokens(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len());
    let mut prev_was_auth_scheme = false;
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        // Copy any delimiter run verbatim.
        if is_delimiter(bytes[i]) {
            let start = i;
            let mut only_spaces = true;
            while i < bytes.len() && is_delimiter(bytes[i]) {
                if bytes[i] != b' ' && bytes[i] != b'\t' {
                    only_spaces = false;
                }
                i += 1;
            }
            out.push_str(&input[start..i]);
            if !only_spaces {
                prev_was_auth_scheme = false;
            }
            continue;
        }

        // Read one contiguous non-delimiter token, keeping up to 2 trailing base64 `=` padding
        // chars attached when they sit at the end of the token (before EOF or another delimiter).
        let start = i;
        while i < bytes.len() && !is_delimiter(bytes[i]) {
            i += 1;
        }
        let mut eq = 0;
        while eq < 2 && i + eq < bytes.len() && bytes[i + eq] == b'=' {
            eq += 1;
        }
        if eq > 0 && (i + eq == bytes.len() || is_delimiter(bytes[i + eq])) {
            i += eq;
        }
        let tok = &input[start..i];

        if prev_was_auth_scheme && tok.len() >= 8 {
            out.push_str(REDACTED);
            prev_was_auth_scheme = false;
            continue;
        }

        if tok.eq_ignore_ascii_case("bearer") || tok.eq_ignore_ascii_case("basic") {
            out.push_str(tok);
            prev_was_auth_scheme = true;
            continue;
        }
        prev_was_auth_scheme = false;

        if looks_like_secret_token(tok) {
            out.push_str(REDACTED);
        } else {
            out.push_str(tok);
        }
    }

    out
}

fn is_delimiter(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t'
            | b'\r'
            | b'\n'
            | b'"'
            | b'\''
            | b','
            | b';'
            | b'='
            | b'&'
            | b'('
            | b')'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'<'
            | b'>'
            | b':'
    )
}

/// Returns `true` if `tok` looks like a JWT, a known API key prefix, or a long base64 secret.
#[must_use]
pub fn looks_like_secret_token(tok: &str) -> bool {
    is_jwt(tok) || has_known_secret_prefix(tok) || is_long_base64_token(tok)
}

/// Three dot-separated base64url segments where the header decodes to JSON (`eyJ...`).
fn is_jwt(tok: &str) -> bool {
    let mut parts = tok.split('.');
    let (Some(h), Some(p), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    h.starts_with("eyJ")
        && h.len() >= 10
        && p.len() >= 10
        && s.len() >= 8
        && is_base64url(h)
        && is_base64url(p)
        && is_base64url(s)
}

fn is_base64url(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'=')
}

fn has_known_secret_prefix(tok: &str) -> bool {
    if tok.len() < 16 {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "rk_test_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxs-",
        "AIza",
        "AKIA",
        "ASIA",
    ];
    PREFIXES.iter().any(|p| tok.starts_with(p))
}

/// Long base64 / base64url token (≥ 40 chars) with mixed character classes (uppercase + lowercase
/// + digit, or padding `=` with ≥ 2 classes), rejecting URL paths and plain words.
fn is_long_base64_token(tok: &str) -> bool {
    if tok.len() < MIN_BASE64_TOKEN_LEN {
        return false;
    }
    // Reject tokens that look like URL paths or file paths (multiple slashes or dot extensions).
    if tok.starts_with("http") || tok.contains("://") {
        return false;
    }
    let trimmed = tok.trim_end_matches('=');
    let pad_len = tok.len() - trimmed.len();
    if pad_len > 2 || trimmed.is_empty() {
        return false;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'-' || b == b'_')
    {
        return false;
    }
    // Avoid false positives on slash-separated relative paths like `assets/chunks/index-abc123.js`
    // (note: `.` already fails the charset check above; also reject leading `/`).
    if trimmed.starts_with('/') {
        return false;
    }

    let mut has_upper = false;
    let mut has_lower = false;
    let mut has_digit = false;
    let mut has_sym = false;
    for b in trimmed.bytes() {
        if b.is_ascii_uppercase() {
            has_upper = true;
        } else if b.is_ascii_lowercase() {
            has_lower = true;
        } else if b.is_ascii_digit() {
            has_digit = true;
        } else {
            has_sym = true;
        }
    }

    // Require at least upper + lower + digit (standard high-entropy base64/base64url token),
    // or explicit base64 `=` padding with at least two alphanumeric classes.
    (has_upper && has_lower && has_digit)
        || (pad_len > 0
            && (usize::from(has_upper) + usize::from(has_lower) + usize::from(has_digit)) >= 2)
        || (has_upper && has_lower && has_sym && trimmed.contains('+'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_headers_are_redacted_case_insensitively() {
        for name in [
            "Authorization",
            "authorization",
            "PROXY-AUTHORIZATION",
            "Cookie",
            "Set-Cookie",
            "set-cookie",
            "X-API-Key",
            "X-Auth-Token",
            "X-CSRF-Token",
        ] {
            assert!(is_sensitive_header(name), "{name} should be sensitive");
            assert_eq!(redact_header_value(name, "secret-value"), REDACTED);
        }
    }

    #[test]
    fn benign_headers_are_preserved_unless_carrying_tokens() {
        assert!(!is_sensitive_header("Content-Type"));
        assert_eq!(
            redact_header_value("Content-Type", "application/json; charset=utf-8"),
            "application/json; charset=utf-8"
        );
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        assert_eq!(
            redact_header_value("X-Custom-Debug", &format!("user={jwt}")),
            format!("user={REDACTED}")
        );
    }

    #[test]
    fn redact_headers_preserves_order_and_redacts_sensitive_ones() {
        let out = redact_headers([
            ("Content-Type", "text/html"),
            ("Authorization", "Bearer abcdef123456"),
            ("Cookie", "sid=secret123"),
            ("Set-Cookie", "sid=newsecret; HttpOnly; Secure"),
            ("Proxy-Authorization", "Basic dXNlcjpwYXNz"),
            ("Cache-Control", "no-store"),
        ]);
        assert_eq!(
            out,
            vec![
                ("Content-Type".to_owned(), "text/html".to_owned()),
                ("Authorization".to_owned(), REDACTED.to_owned()),
                ("Cookie".to_owned(), REDACTED.to_owned()),
                ("Set-Cookie".to_owned(), REDACTED.to_owned()),
                ("Proxy-Authorization".to_owned(), REDACTED.to_owned()),
                ("Cache-Control".to_owned(), "no-store".to_owned()),
            ]
        );
    }

    #[test]
    fn cookie_values_always_become_bullets() {
        assert_eq!(redact_cookie_value("session=xyz"), REDACTED);
        assert_eq!(redact_cookie_value(""), REDACTED);
    }

    #[test]
    fn jwt_bearer_basic_and_known_prefixes_are_redacted() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        assert_eq!(
            redact_tokens(&format!("got token {jwt} ok")),
            format!("got token {REDACTED} ok")
        );
        assert_eq!(
            redact_tokens("Bearer supersecret12345"),
            format!("Bearer {REDACTED}")
        );
        assert_eq!(
            redact_tokens("Basic dXNlcjpwYXNzd29yZA=="),
            format!("Basic {REDACTED}")
        );
        assert_eq!(
            redact_tokens("key=ghp_1234567890abcdefghijklmnop"),
            format!("key={REDACTED}")
        );
        assert_eq!(
            redact_tokens("openai=sk-proj1234567890abcdef"),
            format!("openai={REDACTED}")
        );
    }

    #[test]
    fn long_base64_tokens_are_redacted_but_normal_text_is_kept() {
        let b64 = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+/AbCdEf==";
        assert_eq!(
            redact_tokens(&format!("payload={b64}&ok=1")),
            format!("payload={REDACTED}&ok=1")
        );
        // Plain prose, kebab-case identifiers, and file paths must not be falsely redacted.
        let safe = "some-very-long-component-name-in-a-javascript-bundle /assets/chunks/app.js";
        assert_eq!(redact_tokens(safe), safe);
        let repeated = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_eq!(redact_tokens(repeated), repeated);
    }

    #[test]
    fn storage_and_url_redaction_scrub_secrets_and_keep_benign_fields() {
        assert_eq!(redact_storage_value("auth_token", "short"), REDACTED);
        assert_eq!(redact_storage_value("theme", "dark"), "dark");

        let url = "https://example.test/callback?page=2&access_token=abc123&q=hello#id_token=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        assert_eq!(
            redact_url(url),
            format!(
                "https://example.test/callback?page=2&access_token={REDACTED}&q=hello#id_token={REDACTED}"
            )
        );
    }
}
