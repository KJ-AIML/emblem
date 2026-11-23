//! The CSV import (P4 decision 20): one pure parser for the Chromium family, Firefox, Safari and
//! the Passwords app, Bitwarden, 1Password and generic files, then a plan against what is saved.
//!
//! - **Encoding:** a UTF-8 byte order mark is dropped; UTF-16 (LE or BE) with its mark is
//!   decoded; anything else that is not UTF-8 is `NotText`. More than `MAX_IMPORT_BYTES` is
//!   `TooBig`.
//! - **Reader:** RFC 4180: quoted fields, doubled quotes, line ends inside quotes, `\r\n`, `\n` or
//!   `\r` row ends; blank rows are dropped. A cell is text and only text: `=HYPERLINK(..)` is a
//!   site that does not parse, never a formula.
//! - **Header:** the first row, lower case and trimmed. The family is told by its columns, and
//!   the url, username and password columns are found by their aliases.
//! - **Rows:** at most `MAX_IMPORT_ROWS`, the rest counted as `Malformed`; every row skipped is
//!   counted by its reason. A row's password is a `Secret` from the moment it is read.

use std::collections::{BTreeMap, BTreeSet};

use emblem_primitives::{Secret, Username};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Kept, Site};

/// The largest file read: 16 MiB.
pub const MAX_IMPORT_BYTES: usize = 16 << 20;
/// The most rows read.
pub const MAX_IMPORT_ROWS: usize = 50_000;

/// One row to save. Holds a password, so it is not `Clone` (and its `Debug` is redacted by
/// `Secret`'s and `Username`'s).
#[derive(Debug)]
pub struct ImportRow {
    pub site: Site,
    pub user: Username,
    pub password: Secret,
    pub last_used_s: Option<u64>,
}

/// Which family wrote the file (read from its header).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CsvFormat {
    Chromium,
    Firefox,
    Safari,
    Bitwarden,
    Generic,
}

/// Why a row was not imported.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum Skip {
    NotAWebsite,
    NoAddress,
    NoPassword,
    TooLong,
    Malformed,
    DuplicateInFile,
    AlreadySaved,
}

/// A file read: the rows to save and the counts of those skipped.
#[derive(Debug)]
pub struct Parsed {
    pub format: CsvFormat,
    pub rows: Vec<ImportRow>,
    pub skipped: BTreeMap<Skip, usize>,
}

/// Why a whole file was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ImportError {
    TooBig,
    NotText,
    NoHeader,
    MissingColumns,
}

/// The longest address read from a row, in bytes.
pub const MAX_URL_BYTES: usize = 2_048;
/// The longest password read from a row, in bytes.
pub const MAX_PASSWORD_BYTES: usize = 4_096;

const URL_COLUMNS: [&str; 5] = ["url", "login_uri", "website", "site", "web site"];
const USER_COLUMNS: [&str; 6] = [
    "username",
    "login_username",
    "user",
    "email",
    "login",
    "user name",
];
const PASSWORD_COLUMNS: [&str; 2] = ["password", "login_password"];

/// Reads a CSV export (see the module docs).
pub fn parse_csv(bytes: &[u8]) -> Result<Parsed, ImportError> {
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(ImportError::TooBig);
    }
    let text = decode(bytes)?;
    let mut rows = Rows::new(&text);
    let header: Vec<String> = rows
        .next()
        .ok_or(ImportError::NoHeader)?
        .iter()
        .map(|h| h.trim().to_lowercase())
        .collect();
    let column = |names: &[&str]| header.iter().position(|h| names.contains(&h.as_str()));
    let has = |name: &str| header.iter().any(|h| h == name);
    let (Some(url_at), Some(pass_at)) = (column(&URL_COLUMNS), column(&PASSWORD_COLUMNS)) else {
        return Err(ImportError::MissingColumns);
    };
    let user_at = column(&USER_COLUMNS);
    let format = if has("login_uri") && has("login_password") {
        CsvFormat::Bitwarden
    } else if has("httprealm") || has("timelastused") {
        CsvFormat::Firefox
    } else if has("title") && has("otpauth") {
        CsvFormat::Safari
    } else if has("name") && has("url") && has("username") && has("password") {
        CsvFormat::Chromium
    } else {
        CsvFormat::Generic
    };
    let used_at = (format == CsvFormat::Firefox)
        .then(|| column(&["timelastused"]))
        .flatten();
    let mut parsed = Parsed {
        format,
        rows: Vec::new(),
        skipped: BTreeMap::new(),
    };
    let mut read = 0usize;
    for row in rows {
        read += 1;
        if read > MAX_IMPORT_ROWS {
            skip(&mut parsed.skipped, Skip::Malformed);
            continue;
        }
        match import_row(&row, url_at, user_at, pass_at, used_at) {
            Ok(r) => parsed.rows.push(r),
            Err(why) => skip(&mut parsed.skipped, why),
        }
    }
    Ok(parsed)
}

fn skip(skipped: &mut BTreeMap<Skip, usize>, why: Skip) {
    *skipped.entry(why).or_default() += 1;
}

/// One data row as a sign-in, or why it is not one.
fn import_row(
    row: &[String],
    url_at: usize,
    user_at: Option<usize>,
    pass_at: usize,
    used_at: Option<usize>,
) -> Result<ImportRow, Skip> {
    let (Some(url), Some(password)) = (row.get(url_at), row.get(pass_at)) else {
        return Err(Skip::Malformed);
    };
    let user = match user_at {
        Some(at) => row.get(at).ok_or(Skip::Malformed)?.as_str(),
        None => "",
    };
    if url.trim().is_empty() {
        return Err(Skip::NoAddress);
    }
    if url.len() > MAX_URL_BYTES
        || user.trim().len() > emblem_primitives::MAX_USERNAME_BYTES
        || password.len() > MAX_PASSWORD_BYTES
    {
        return Err(Skip::TooLong);
    }
    let site = Site::parse(url).ok_or(Skip::NotAWebsite)?;
    if password.is_empty() {
        return Err(Skip::NoPassword);
    }
    let user = Username::new(user).ok_or(Skip::Malformed)?;
    // Firefox writes milliseconds.
    let last_used_s = used_at
        .and_then(|at| row.get(at))
        .and_then(|ms| ms.trim().parse::<u64>().ok())
        .map(|ms| ms / 1_000);
    Ok(ImportRow {
        site,
        user,
        password: Secret::new(password.clone()),
        last_used_s,
    })
}

/// The file's text: UTF-8 (its mark dropped), or UTF-16 with its mark.
fn decode(bytes: &[u8]) -> Result<String, ImportError> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8(rest.to_vec()).map_err(|_| ImportError::NotText);
    }
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| -> Result<String, ImportError> {
        if !rest.len().is_multiple_of(2) {
            return Err(ImportError::NotText);
        }
        let units = rest.as_chunks::<2>().0.iter().map(|c| unit(*c));
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .map_err(|_| ImportError::NotText)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes);
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| ImportError::NotText)
}

/// The rows of a CSV text, blank ones left out (RFC 4180, as Search's `Vault.parse(csv:)` reads
/// it: a quote opens a quoted field only at the start of a field; inside one a doubled quote is
/// a quote and a line end is text).
struct Rows<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    done: bool,
}

impl<'a> Rows<'a> {
    fn new(text: &'a str) -> Rows<'a> {
        Rows {
            chars: text.chars().peekable(),
            done: false,
        }
    }
}

impl Iterator for Rows<'_> {
    type Item = Vec<String>;

    fn next(&mut self) -> Option<Vec<String>> {
        while !self.done {
            let mut row = Vec::new();
            let mut field = String::new();
            let mut quoted = false;
            let mut at_start = true;
            loop {
                let Some(c) = self.chars.next() else {
                    self.done = true;
                    break;
                };
                if quoted {
                    if c == '"' {
                        if self.chars.peek() == Some(&'"') {
                            self.chars.next();
                            field.push('"');
                        } else {
                            quoted = false;
                        }
                    } else {
                        field.push(c);
                    }
                    continue;
                }
                match c {
                    '"' if at_start => {
                        quoted = true;
                        at_start = false;
                    }
                    ',' => {
                        row.push(std::mem::take(&mut field));
                        at_start = true;
                    }
                    '\r' | '\n' => {
                        if c == '\r' && self.chars.peek() == Some(&'\n') {
                            self.chars.next();
                        }
                        break;
                    }
                    _ => {
                        field.push(c);
                        at_start = false;
                    }
                }
            }
            row.push(field);
            if row.iter().any(|f| !f.is_empty()) {
                return Some(row);
            }
        }
        None
    }
}

/// Moves to `skipped` the rows already saved (`AlreadySaved`: an import never overwrites) and, of
/// two rows for the same (site, username) in the file, the second (`DuplicateInFile`).
pub fn plan(parsed: Parsed, kept: &[Kept]) -> Parsed {
    let saved: BTreeSet<(&Site, &Username)> = kept.iter().map(|k| (&k.site, &k.user)).collect();
    let Parsed {
        format,
        rows,
        mut skipped,
    } = parsed;
    let mut seen: BTreeSet<(Site, Username)> = BTreeSet::new();
    let mut keep = Vec::with_capacity(rows.len());
    for row in rows {
        if saved.contains(&(&row.site, &row.user)) {
            skip(&mut skipped, Skip::AlreadySaved);
        } else if !seen.insert((row.site.clone(), row.user.clone())) {
            skip(&mut skipped, Skip::DuplicateInFile);
        } else {
            keep.push(row);
        }
    }
    Parsed {
        format,
        rows: keep,
        skipped,
    }
}

/// What an import did, for the Passwords page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportReport {
    pub format: Option<CsvFormat>,
    pub added: usize,
    pub skipped: BTreeMap<Skip, usize>,
    pub failed: usize,
    pub plaintext_file: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::LoginId;

    fn parse(text: &str) -> Parsed {
        parse_csv(text.as_bytes()).unwrap()
    }

    fn skipped(p: &Parsed, why: Skip) -> usize {
        p.skipped.get(&why).copied().unwrap_or(0)
    }

    fn texts(p: &Parsed) -> Vec<(String, String, String)> {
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
    fn the_five_families_are_told_by_their_header() {
        let chromium = parse(
            "name,url,username,password,note\nEx,https://example.com/login,t4-user,Throwaway-Pass-1,\n",
        );
        assert_eq!(chromium.format, CsvFormat::Chromium);
        assert_eq!(
            texts(&chromium),
            [(
                "https://example.com".into(),
                "t4-user".into(),
                "Throwaway-Pass-1".into()
            )]
        );
        let firefox = parse(
            "\"url\",\"username\",\"password\",\"httpRealm\",\"formActionOrigin\",\"guid\",\"timeCreated\",\"timeLastUsed\",\"timePasswordChanged\"\r\n\
             \"https://example.com\",\"t4-user\",\"Throwaway-Pass-1\",,\"https://example.com\",\"{x}\",\"1700000000000\",\"1700000123456\",\"1700000000000\"\r\n",
        );
        assert_eq!(firefox.format, CsvFormat::Firefox);
        assert_eq!(firefox.rows[0].last_used_s, Some(1_700_000_123));
        let safari = parse(
            "Title,URL,Username,Password,Notes,OTPAuth\nEx,https://example.com,t4-user,Throwaway-Pass-1,,\n",
        );
        assert_eq!(safari.format, CsvFormat::Safari);
        assert_eq!(safari.rows.len(), 1);
        let bitwarden = parse(
            "folder,favorite,type,name,notes,fields,reprompt,login_uri,login_username,login_password,login_totp\n,,login,Ex,,,0,https://example.com,t4-user,Throwaway-Pass-1,\n",
        );
        assert_eq!(bitwarden.format, CsvFormat::Bitwarden);
        assert_eq!(texts(&bitwarden)[0].1, "t4-user");
        let generic = parse(" Website , Email ,PASSWORD\nexample.com,t4-user,Throwaway-Pass-1\n");
        assert_eq!(generic.format, CsvFormat::Generic);
        assert_eq!(texts(&generic)[0].0, "https://example.com");
        assert_eq!(chromium.rows[0].last_used_s, None);
    }

    #[test]
    fn a_file_without_its_columns_is_refused() {
        assert_eq!(parse_csv(b"").err(), Some(ImportError::NoHeader));
        assert_eq!(parse_csv(b"\n\n,,\n").err(), Some(ImportError::NoHeader));
        assert_eq!(
            parse_csv(b"name,username,password\n").err(),
            Some(ImportError::MissingColumns)
        );
        assert_eq!(
            parse_csv(b"url,username\nhttps://a.example,x\n").err(),
            Some(ImportError::MissingColumns)
        );
        let no_user = parse("url,password\nhttps://a.example,Throwaway-Pass-1\n");
        assert_eq!(texts(&no_user)[0].1, "");
    }

    #[test]
    fn every_skip_is_counted_by_its_reason() {
        let long_url = format!("https://example.com/{}", "a".repeat(MAX_URL_BYTES));
        let long_user = "u".repeat(513);
        let long_pass = "p".repeat(MAX_PASSWORD_BYTES + 1);
        let text = format!(
            "url,username,password\n\
             android://abc@com.vendor.app/,a,Throwaway-Pass-1\n\
             javascript:alert(1),a,Throwaway-Pass-1\n\
             ,a,Throwaway-Pass-1\n\
             https://a.example,a,\n\
             {long_url},a,p\n\
             https://a.example,{long_user},p\n\
             https://a.example,a,{long_pass}\n\
             https://a.example,a\n\
             https://a.example,\"bad\u{7}user\",p\n\
             =HYPERLINK(\"https://evil.example\"),a,p\n\
             https://ok.example,a,Throwaway-Pass-1\n"
        );
        let p = parse(&text);
        assert_eq!(skipped(&p, Skip::NotAWebsite), 3);
        assert_eq!(skipped(&p, Skip::NoAddress), 1);
        assert_eq!(skipped(&p, Skip::NoPassword), 1);
        assert_eq!(skipped(&p, Skip::TooLong), 3);
        assert_eq!(skipped(&p, Skip::Malformed), 2);
        assert_eq!(
            texts(&p),
            [(
                "https://ok.example".into(),
                "a".into(),
                "Throwaway-Pass-1".into()
            )]
        );
        let planned = plan(
            parse(
                "url,username,password\nhttps://a.example,a,1\nhttps://a.example,a,2\nhttps://b.example,b,3\n",
            ),
            &[Kept {
                id: LoginId(1),
                site: Site::parse("https://b.example").unwrap(),
                user: Username::new("b").unwrap(),
                last_used_s: None,
            }],
        );
        assert_eq!(skipped(&planned, Skip::DuplicateInFile), 1);
        assert_eq!(skipped(&planned, Skip::AlreadySaved), 1);
        assert_eq!(
            texts(&planned),
            [("https://a.example".into(), "a".into(), "1".into())],
            "the first wins"
        );
    }

    #[test]
    fn the_reader_handles_quotes_line_ends_and_marks() {
        let p = parse(
            "url,username,password\r\n\"https://a.example\",\"t4, \"\"user\"\"\",\"line\none\"\r\rhttps://b.example,b,x\rhttps://c.example,c,y",
        );
        assert_eq!(
            texts(&p),
            [
                (
                    "https://a.example".into(),
                    "t4, \"user\"".into(),
                    "line\none".into()
                ),
                ("https://b.example".into(), "b".into(), "x".into()),
                ("https://c.example".into(), "c".into(), "y".into()),
            ]
        );
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(b"url,username,password\nhttps://a.example,a,p\n");
        assert_eq!(parse_csv(&bom).unwrap().rows.len(), 1);
        let text = "url,username,password\nhttps://a.example,ä,p\n";
        let mut le = vec![0xFF, 0xFE];
        let mut be = vec![0xFE, 0xFF];
        for u in text.encode_utf16() {
            le.extend_from_slice(&u.to_le_bytes());
            be.extend_from_slice(&u.to_be_bytes());
        }
        assert_eq!(texts(&parse_csv(&le).unwrap())[0].1, "ä");
        assert_eq!(texts(&parse_csv(&be).unwrap())[0].1, "ä");
        assert_eq!(
            parse_csv(&[0xFF, 0xFE, 0x41]).err(),
            Some(ImportError::NotText)
        );
        assert_eq!(parse_csv(b"url,\xC3\x28").err(), Some(ImportError::NotText));
        assert_eq!(
            parse_csv(&[0xFF, 0xFE, 0x00, 0xD8]).err(),
            Some(ImportError::NotText),
            "a lone surrogate"
        );
    }

    #[test]
    fn the_caps_hold() {
        let big = vec![b'a'; MAX_IMPORT_BYTES + 1];
        assert_eq!(parse_csv(&big).err(), Some(ImportError::TooBig));
        let mut text = String::from("url,username,password\n");
        for i in 0..MAX_IMPORT_ROWS + 3 {
            text.push_str(&format!("https://a.example,u{i},p\n"));
        }
        let p = parse(&text);
        assert_eq!(p.rows.len(), MAX_IMPORT_ROWS);
        assert_eq!(skipped(&p, Skip::Malformed), 3, "past the cap");
    }

    #[test]
    fn a_cell_is_text_and_a_row_debug_shows_no_secret() {
        let p = parse("url,username,password\nhttps://a.example,t4\0user,Throwaway-Pass-1\n");
        assert_eq!(
            skipped(&p, Skip::Malformed),
            1,
            "a NUL in a username is malformed"
        );
        let p = parse(
            "url,username,password\nhttps://a.example,=SUM(1+1),=HYPERLINK(\"x\")\0Throwaway-Pass-UNIQUE\n",
        );
        assert_eq!(texts(&p)[0].1, "=SUM(1+1)");
        assert!(texts(&p)[0].2.starts_with("=HYPERLINK("));
        let debug = format!("{p:?}");
        assert!(!debug.contains("Throwaway-Pass-UNIQUE"), "{debug}");
        assert!(!debug.contains("SUM"), "{debug}");
    }
}
