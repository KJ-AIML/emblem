//! The agent activity log (ADR-010 decision 8, MCP 3f): what one line of `agent-activity.jsonl`
//! says, how a call's arguments are summarised, and what Settings › Agent activity shows of it.
//!
//! - **One record per line** (`ActivityRecord`, JSON): when (`ts`, UTC ISO-8601 from the engine's
//!   clock), which session, client and mode, the kind of event (`call`, `began`, `origin`,
//!   `confirm`, `ended`), the tool, the tab and its origin, a summary of the arguments, the
//!   decision, the error code and the size of the answer.
//! - **The arguments are an allow-list** (`call_args`), never the raw params: for `agent.act` the
//!   action and the ref (never a typed value), for `agent.fillForm` the number of fields, for
//!   `tab.navigate` and `tab.new` the address through `redact::redact_url` (credentials dropped,
//!   and only origin and path when the query and fragment carry more than 256 bytes). Every other
//!   param is dropped. No field value, cookie, header value or page text is ever in a record: the
//!   only strings are the command's own words, refs, addresses after redaction, origins, the
//!   client's name and version, the peer's signature sentence and space names.
//! - **What a held call was** (`confirm_args`) is its kind in fixed words (`submit`, `click`,
//!   `password-field`…), the submit-like word of Emblem's own table for a click (never the
//!   element's name), the bytes and the destination of an exfiltration (with the site's unasked
//!   total so far and the ADR-011 rule that held it: `size`, `budget` or `ceiling`), and the
//!   high-risk category.
//! - **The viewer** (`view`): the newest `VIEW_MAX_LINES` records, newest first, grouped by session
//!   (a run of records of one session is one group), each line in plain words (`describe`).
//!
//! Pure: the file is written by `emblem_store::activity` and read by the app.

use std::collections::BTreeMap;

use emblem_primitives::redact::{redact_tokens, redact_url};
use emblem_primitives::{Millis, SiteUrl};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::consequence::{ConfirmAsk, Consequence, EXFIL_MAX_BYTES, SensitiveField, submit_word};
use crate::high_risk::Category;

/// The log's file in the profile's folder.
pub const LOG_FILE: &str = "agent-activity.jsonl";

/// The one older file kept after a rotation; anything older is dropped.
pub const ROTATED_FILE: &str = "agent-activity.1.jsonl";

/// The most bytes `LOG_FILE` holds: a line that would take it past this rotates first, so the two
/// files hold at most about twice this.
pub const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

/// The most lines Settings › Agent activity reads and shows.
pub const VIEW_MAX_LINES: usize = 500;

/// The longest line written or read, in bytes: a record is far shorter (every string in it is
/// capped), so a longer line is damage and is skipped.
pub const MAX_LINE_BYTES: usize = 4_096;

/// The longest string an argument keeps, in characters.
pub const MAX_ARG_CHARS: usize = 300;

/// The longest client name or version kept, in characters.
pub const MAX_CLIENT_CHARS: usize = 64;

/// The most space names a `began` record lists.
pub const MAX_SCOPE_NAMES: usize = 16;

/// What a record is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityKind {
    /// A tool call of the session.
    Call,
    /// The person approved the session.
    Began,
    /// The person granted or denied an origin.
    Origin,
    /// A held (consequential) call: the person's answer, Touch ID's, or the check after it.
    Confirm,
    /// The session ended.
    Ended,
}

/// Who decided, and what.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    /// Nobody had to: the call went through the gates on its own.
    Auto,
    /// The person allowed it (a held call, an origin).
    Approved,
    /// The person denied an origin.
    Denied,
    /// The person (or the time limit, or Touch ID) declined a held call.
    Declined,
    /// The session ended before the call was decided.
    Stopped,
    /// A gate refused the call (its mode, its origin grant, Agent access off).
    Refused,
}

impl Decision {
    /// The viewer's word.
    pub const fn word(self) -> &'static str {
        match self {
            Decision::Auto => "auto",
            Decision::Approved => "approved",
            Decision::Denied => "denied",
            Decision::Declined => "declined",
            Decision::Stopped => "stopped",
            Decision::Refused => "refused",
        }
    }
}

/// Why a session ended (the `ended` record's `outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// The person pressed **Stop**.
    Stop,
    /// 30 minutes without a call (8 hours with Full access, ADR-015).
    Idle,
    /// Its one call (**Allow once**) is done.
    OnceSpent,
    /// The Mac slept or its screen locked.
    Away,
    /// The profile changed.
    ProfileSwitch,
    /// Settings › Agent access was turned off.
    AccessOff,
    /// Its connection closed.
    Closed,
    /// A new approval on the same connection replaced it.
    Replaced,
    /// Emblem quit.
    Quit,
}

impl SessionEnd {
    pub const ALL: [SessionEnd; 9] = [
        SessionEnd::Stop,
        SessionEnd::Idle,
        SessionEnd::OnceSpent,
        SessionEnd::Away,
        SessionEnd::ProfileSwitch,
        SessionEnd::AccessOff,
        SessionEnd::Closed,
        SessionEnd::Replaced,
        SessionEnd::Quit,
    ];

    /// The code in the record.
    pub const fn code(self) -> &'static str {
        match self {
            SessionEnd::Stop => "stop",
            SessionEnd::Idle => "idle",
            SessionEnd::OnceSpent => "allow-once-spent",
            SessionEnd::Away => "sleep-or-lock",
            SessionEnd::ProfileSwitch => "profile-switch",
            SessionEnd::AccessOff => "agent-access-off",
            SessionEnd::Closed => "connection-closed",
            SessionEnd::Replaced => "replaced",
            SessionEnd::Quit => "quit",
        }
    }

    /// The words of the app's log and the viewer: "the person pressed Stop".
    pub const fn words(self) -> &'static str {
        match self {
            SessionEnd::Stop => "the person pressed Stop",
            SessionEnd::Idle => "too long without a call",
            SessionEnd::OnceSpent => "its one call (Allow once) is done",
            SessionEnd::Away => "the computer slept or its screen locked",
            SessionEnd::ProfileSwitch => "the profile changed",
            SessionEnd::AccessOff => "Agent access was turned off",
            SessionEnd::Closed => "its connection closed",
            SessionEnd::Replaced => "a new session replaced it",
            SessionEnd::Quit => "Emblem quit",
        }
    }

    fn of_code(code: &str) -> Option<SessionEnd> {
        SessionEnd::ALL.into_iter().find(|w| w.code() == code)
    }
}

/// How a held call went (the `confirm` record's `outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmOutcome {
    /// **Allow once** in the bar.
    Allowed,
    /// **Deny** or Esc in the bar.
    Declined,
    /// Nobody answered the bar (or the Touch ID sheet) in time.
    TimedOut,
    /// Touch ID (or the password) said yes.
    TouchIdAllowed,
    /// Touch ID failed or was cancelled.
    TouchIdDeclined,
    /// The site needs Touch ID and this Mac can't ask.
    CantAsk,
    /// After **Allow**, the element was not what the person was shown: the call did not run.
    PageChanged,
}

impl ConfirmOutcome {
    pub const ALL: [ConfirmOutcome; 7] = [
        ConfirmOutcome::Allowed,
        ConfirmOutcome::Declined,
        ConfirmOutcome::TimedOut,
        ConfirmOutcome::TouchIdAllowed,
        ConfirmOutcome::TouchIdDeclined,
        ConfirmOutcome::CantAsk,
        ConfirmOutcome::PageChanged,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            ConfirmOutcome::Allowed => "allowed",
            ConfirmOutcome::Declined => "declined",
            ConfirmOutcome::TimedOut => "timed-out",
            ConfirmOutcome::TouchIdAllowed => "touch-id-allowed",
            ConfirmOutcome::TouchIdDeclined => "touch-id-declined",
            ConfirmOutcome::CantAsk => "cant-ask",
            ConfirmOutcome::PageChanged => "page-changed",
        }
    }

    /// The person's (or Touch ID's) decision this outcome is, if any.
    pub const fn decision(self) -> Option<Decision> {
        match self {
            ConfirmOutcome::Allowed | ConfirmOutcome::TouchIdAllowed => Some(Decision::Approved),
            ConfirmOutcome::Declined
            | ConfirmOutcome::TimedOut
            | ConfirmOutcome::TouchIdDeclined
            | ConfirmOutcome::CantAsk => Some(Decision::Declined),
            ConfirmOutcome::PageChanged => None,
        }
    }

    const fn words(self) -> &'static str {
        match self {
            ConfirmOutcome::Allowed => "allowed",
            ConfirmOutcome::Declined => "declined",
            ConfirmOutcome::TimedOut => "no answer in time",
            ConfirmOutcome::TouchIdAllowed => "Touch ID allowed",
            ConfirmOutcome::TouchIdDeclined => "Touch ID declined",
            ConfirmOutcome::CantAsk => "this computer can't ask for Touch ID",
            ConfirmOutcome::PageChanged => "the page changed, so it did not run",
        }
    }

    fn of_code(code: &str) -> Option<ConfirmOutcome> {
        ConfirmOutcome::ALL.into_iter().find(|o| o.code() == code)
    }
}

/// The summary of a call's arguments (or a session's facts): short scalars and lists of short
/// strings only.
pub type Args = BTreeMap<String, Value>;

/// One line of the log (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityRecord {
    /// UTC, ISO-8601 with milliseconds: `2026-12-22T10:31:05.123Z`.
    pub ts: String,
    pub session: u64,
    pub client: String,
    pub mode: String,
    pub event: ActivityKind,
    /// The command id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// The tab, only while it showed an http(s) page (never a private tab, never `emblem://`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<u64>,
    /// That page's origin (`https://shop.example`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: Args,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    /// A `confirm` record's outcome (`ConfirmOutcome::code`), an `ended` record's reason
    /// (`SessionEnd::code`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// The size of the answer, in bytes of JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

impl ActivityRecord {
    /// A record of `event` at `at` for `session`, everything else empty.
    pub fn new(
        at: Millis,
        session: u64,
        client: &str,
        mode: &str,
        event: ActivityKind,
    ) -> ActivityRecord {
        ActivityRecord {
            ts: iso_utc(at),
            session,
            client: short(client, MAX_CLIENT_CHARS),
            mode: short(mode, MAX_CLIENT_CHARS),
            event,
            tool: None,
            tab: None,
            origin: None,
            args: Args::new(),
            decision: None,
            outcome: None,
            error_code: None,
            bytes: None,
        }
    }

    /// The record as one line of JSON, without the newline. A JSON string never holds a raw
    /// newline, so a line is always one record.
    pub fn to_line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// One line read back; `None` for anything that is not a record (a torn last line, damage, a
    /// line over `MAX_LINE_BYTES`).
    pub fn from_line(line: &str) -> Option<ActivityRecord> {
        if line.len() > MAX_LINE_BYTES {
            return None;
        }
        serde_json::from_str(line.trim()).ok()
    }

    /// When it happened, read back from `ts`.
    pub fn at(&self) -> Option<Millis> {
        parse_iso(&self.ts)
    }
}

/// `s` with control characters out and at most `max` characters.
pub fn short(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

fn text(s: &str) -> Value {
    Value::String(short(s, MAX_ARG_CHARS))
}

/// Is `r` a ref as snapshots hand them out (`e12`, `f2:e7`)? Anything else is not logged.
fn is_ref(r: &str) -> bool {
    let element = match r.split_once(':') {
        Some((frame, element)) => {
            let Some(digits) = frame.strip_prefix('f') else {
                return false;
            };
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            element
        }
        None => r,
    };
    r.len() <= 24
        && element
            .strip_prefix('e')
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// The actions of `agent.act` the log names; any other word is logged as `other`.
const ACT_ACTIONS: [&str; 9] = [
    "click", "dblclick", "fill", "press", "hover", "scroll", "focus", "select", "check",
];

/// A chord of named keys (`Enter`, `Shift+Tab`, `Meta+ArrowDown`): each part letters and digits,
/// the last a key name of two characters or more. A single character is typing, and is not
/// logged.
fn named_chord(keys: &str) -> Option<&str> {
    let parts: Vec<&str> = keys.split('+').collect();
    let ok = keys.len() <= 32
        && parts.iter().all(|p| {
            !p.is_empty() && p.len() <= 12 && p.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        && parts.last().is_some_and(|last| last.chars().count() >= 2);
    ok.then_some(keys)
}

/// The conditions of `agent.waitFor` the log names.
const WAIT_CONDITIONS: [&str; 4] = ["load", "network_idle", "selector", "text"];

/// The summary of a call of `tool` with `params` (see the module docs): an allow-list per tool.
/// Unknown tools and unknown params give nothing.
pub fn call_args(tool: &str, params: &Value) -> Args {
    let mut args = Args::new();
    let get = |key: &str| params.get(key).and_then(Value::as_str);
    match tool {
        "agent.act" => {
            if let Some(action) = get("action") {
                let action = if ACT_ACTIONS.contains(&action) {
                    action
                } else {
                    "other"
                };
                args.insert("action".to_owned(), text(action));
                if action == "press"
                    && let Some(keys) = get("keys").and_then(named_chord)
                {
                    args.insert("keys".to_owned(), text(keys));
                }
            }
            if let Some(r) = get("ref_id").filter(|r| is_ref(r)) {
                args.insert("ref_id".to_owned(), text(r));
            }
        }
        "agent.fillForm" => {
            let count = params
                .get("fields")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            args.insert("fields".to_owned(), Value::from(count));
        }
        "tab.navigate" | "tab.new" => {
            if let Some(url) = get("url").and_then(url_summary) {
                args.insert("url".to_owned(), text(&url));
            }
        }
        "agent.waitFor" => {
            if let Some(c) = get("condition").filter(|c| WAIT_CONDITIONS.contains(c)) {
                args.insert("condition".to_owned(), text(c));
            }
        }
        "agent.handleDialog" => {
            if let Some(accept) = params.get("accept").and_then(Value::as_bool) {
                args.insert("accept".to_owned(), Value::Bool(accept));
            }
        }
        "agent.requestOrigin" => {
            if let Some(level) = get("level").filter(|l| matches!(*l, "act" | "dev")) {
                args.insert("level".to_owned(), text(level));
            }
        }
        _ => {}
    }
    args
}

/// An address as the log keeps it: no credentials, sensitive query values and token-looking
/// strings redacted (`redact_url`), and only origin and path, with the size of what was left out,
/// when the query and fragment carry more than `EXFIL_MAX_BYTES`. A non-web address keeps its
/// scheme only (`about:`); text that is no address gives `None`.
pub fn url_summary(url: &str) -> Option<String> {
    let parsed = SiteUrl::parse(url).ok()?;
    let Some(origin) = parsed.web_origin() else {
        return Some(format!("{}:", parsed.scheme()));
    };
    let bare = parsed.display_without_credentials();
    let path = url_path(&bare);
    // `redact_url` reads the path as one token; each segment is scrubbed on its own here, so a
    // token in the path (`/callback/<jwt>`) is caught too.
    let scrubbed = path
        .split('/')
        .map(redact_tokens)
        .collect::<Vec<_>>()
        .join("/");
    let data = parsed.data_bytes();
    if data > EXFIL_MAX_BYTES {
        return Some(format!("{origin}{scrubbed} ({data} bytes of data)"));
    }
    let rest = bare
        .find(['?', '#'])
        .and_then(|at| bare.get(at..))
        .unwrap_or("");
    Some(redact_url(&format!("{origin}{scrubbed}{rest}")))
}

/// The path of a whole address (`https://a.com/x/y?q#f` is `/x/y`).
fn url_path(whole: &str) -> &str {
    let after_scheme = whole.split_once("://").map_or(whole, |(_, rest)| rest);
    let from_path = after_scheme
        .find('/')
        .map_or("", |at| after_scheme.get(at..).unwrap_or(""));
    let end = from_path.find(['?', '#']).unwrap_or(from_path.len());
    from_path.get(..end).unwrap_or("")
}

/// What a held call was, in fixed words (see the module docs).
pub fn confirm_args(ask: &ConfirmAsk) -> Args {
    let mut args = Args::new();
    let action = match &ask.consequence {
        Consequence::Submit => "submit",
        Consequence::EnterText => "enter-in-text",
        Consequence::Click { name } => {
            if let Some(word) = submit_word(name) {
                args.insert("word".to_owned(), text(word));
            }
            "click"
        }
        // The page's question is its own words: never kept.
        Consequence::Answer { .. } => "answer-question",
        Consequence::Sensitive(SensitiveField::Password) => "password-field",
        Consequence::Sensitive(SensitiveField::OneTimeCode) => "one-time-code-field",
        Consequence::Sensitive(SensitiveField::Payment) => "payment-field",
        Consequence::Upload => "upload",
        Consequence::Download => "download",
        Consequence::Permission => "permission",
        Consequence::Site => "site",
        Consequence::Exfiltration {
            to,
            site: _,
            bytes,
            so_far,
            rule,
        } => {
            args.insert("to".to_owned(), text(&to.to_string()));
            args.insert("data_bytes".to_owned(), Value::from(*bytes));
            args.insert("site_bytes".to_owned(), Value::from(*so_far));
            args.insert("rule".to_owned(), text(rule.code()));
            "exfiltration"
        }
    };
    args.insert("action".to_owned(), text(action));
    if let crate::consequence::Risk::High(category) = ask.risk {
        let code = match category {
            Category::Email => "email",
            Category::Money => "money",
            Category::Health => "health",
            Category::Listed => "listed",
        };
        args.insert("touch_id".to_owned(), text(code));
    }
    args
}

// ---- time ---------------------------------------------------------------------------------------

/// Days since 1970-01-01 of the civil date `y-m-d` (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9).rem_euclid(12);
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of `days` since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `at` as UTC ISO-8601 with milliseconds: `2026-12-22T10:31:05.123Z`.
pub fn iso_utc(at: Millis) -> String {
    let ms = i64::try_from(at.0).unwrap_or(i64::MAX);
    let days = ms.div_euclid(86_400_000);
    let in_day = ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1_000 % 60,
        in_day % 1_000
    )
}

/// `iso_utc`'s text read back (exactly that form); `None` for anything else.
pub fn parse_iso(s: &str) -> Option<Millis> {
    let b = s.as_bytes();
    if b.len() != 24
        || b.get(4) != Some(&b'-')
        || b.get(7) != Some(&b'-')
        || b.get(10) != Some(&b'T')
        || b.get(13) != Some(&b':')
        || b.get(16) != Some(&b':')
        || b.get(19) != Some(&b'.')
        || b.get(23) != Some(&b'Z')
    {
        return None;
    }
    let num = |from: usize, to: usize| -> Option<i64> {
        let part = s.get(from..to)?;
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, se, ms) = (num(11, 13)?, num(14, 16)?, num(17, 19)?, num(20, 23)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    let total = days_from_civil(y, mo, d)
        .checked_mul(86_400_000)?
        .checked_add(h * 3_600_000 + mi * 60_000 + se * 1_000 + ms)?;
    u64::try_from(total).ok().map(Millis)
}

// ---- the viewer ---------------------------------------------------------------------------------

/// One line of the viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewEntry {
    pub at: Option<Millis>,
    /// What happened, in plain words (`describe`).
    pub what: String,
    pub decision: Option<Decision>,
    pub error_code: Option<String>,
}

/// A run of one session's records, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewGroup {
    pub session: u64,
    pub client: String,
    pub mode: String,
    pub entries: Vec<ViewEntry>,
}

impl ViewGroup {
    /// The group's heading: "try-agent · act · session 3".
    pub fn heading(&self) -> String {
        let client = if self.client.is_empty() {
            "an agent"
        } else {
            self.client.as_str()
        };
        format!(
            "{client} \u{00b7} {} \u{00b7} session {}",
            self.mode, self.session
        )
    }
}

/// What the viewer shows of `oldest_first` (the log's records in file order): the newest
/// `VIEW_MAX_LINES`, newest first, in groups of one session's consecutive records.
pub fn view(oldest_first: &[ActivityRecord]) -> Vec<ViewGroup> {
    let mut groups: Vec<ViewGroup> = Vec::new();
    for r in oldest_first.iter().rev().take(VIEW_MAX_LINES) {
        let entry = ViewEntry {
            at: r.at(),
            what: describe(r),
            decision: r.decision,
            error_code: r.error_code.clone(),
        };
        match groups.last_mut() {
            Some(g) if g.session == r.session => g.entries.push(entry),
            _ => groups.push(ViewGroup {
                session: r.session,
                client: r.client.clone(),
                mode: r.mode.clone(),
                entries: vec![entry],
            }),
        }
    }
    groups
}

/// The host of an origin (`https://shop.example:8443` is `shop.example:8443`).
fn host_of(origin: &str) -> &str {
    origin.split_once("://").map_or(origin, |(_, rest)| rest)
}

fn arg<'a>(r: &'a ActivityRecord, key: &str) -> Option<&'a str> {
    r.args.get(key).and_then(Value::as_str)
}

/// `r` in plain words: "clicked e12 on shop.example", "opened https://a.example/x", "session
/// began", "allowed: submit a form on shop.example", "session ended: the person pressed Stop".
pub fn describe(r: &ActivityRecord) -> String {
    let on = r
        .origin
        .as_deref()
        .map(|o| format!(" on {}", host_of(o)))
        .unwrap_or_default();
    match r.event {
        ActivityKind::Call => describe_call(r, &on),
        ActivityKind::Began => {
            let mut words = format!("session began ({}", r.mode);
            if r.args.get("once").and_then(Value::as_bool) == Some(true) {
                words.push_str(", once");
            }
            if r.args.get("full").and_then(Value::as_bool) == Some(true) {
                words.push_str(", full access");
            }
            words.push(')');
            if let Some(v) = arg(r, "version").filter(|v| !v.is_empty()) {
                words.push_str(&format!(" \u{00b7} version {v}"));
            }
            if let Some(scope) = r.args.get("scope").and_then(Value::as_array) {
                let names: Vec<&str> = scope.iter().filter_map(Value::as_str).collect();
                if !names.is_empty() {
                    words.push_str(&format!(" \u{00b7} spaces: {}", names.join(", ")));
                }
            }
            if let Some(peer) = arg(r, "peer") {
                words.push_str(&format!(" \u{00b7} {peer}"));
            }
            words
        }
        ActivityKind::Origin => {
            let level = arg(r, "level").unwrap_or("act");
            let verb = if r.decision == Some(Decision::Approved) {
                "granted"
            } else {
                "denied"
            };
            format!(
                "{verb} {level} on {}",
                r.origin.as_deref().map_or("a site", host_of)
            )
        }
        ActivityKind::Confirm => {
            let what = match arg(r, "action") {
                Some("submit") => "submit a form".to_owned(),
                Some("click") => match arg(r, "word") {
                    Some(word) => format!("click a \u{201c}{word}\u{201d} button"),
                    None => "click".to_owned(),
                },
                Some("password-field") => "type into a password field".to_owned(),
                Some("one-time-code-field") => "type into a one-time code field".to_owned(),
                Some("payment-field") => "type into a payment field".to_owned(),
                Some("enter-in-text") => "press Enter in a text box".to_owned(),
                Some("answer-question") => "answer OK to a page's question".to_owned(),
                Some("upload") => "upload a file".to_owned(),
                Some("download") => "download a file".to_owned(),
                Some("permission") => "answer a permission prompt".to_owned(),
                Some("exfiltration") => format!(
                    "open a link carrying data to {}",
                    arg(r, "to").map_or("another site", host_of)
                ),
                _ => "a consequential action".to_owned(),
            };
            let how = r
                .outcome
                .as_deref()
                .and_then(ConfirmOutcome::of_code)
                .map_or("asked", ConfirmOutcome::words);
            format!("{how}: {what}{on}")
        }
        ActivityKind::Ended => {
            let why = r
                .outcome
                .as_deref()
                .and_then(SessionEnd::of_code)
                .map_or("", SessionEnd::words);
            if why.is_empty() {
                "session ended".to_owned()
            } else {
                format!("session ended: {why}")
            }
        }
    }
}

fn describe_call(r: &ActivityRecord, on: &str) -> String {
    let tool = r.tool.as_deref().unwrap_or("");
    let target = arg(r, "ref_id")
        .map(|x| format!(" {x}"))
        .unwrap_or_default();
    match tool {
        "agent.act" => {
            let verb = match arg(r, "action") {
                Some("click") => "clicked".to_owned(),
                Some("dblclick") => "double-clicked".to_owned(),
                Some("fill") => "typed into".to_owned(),
                Some("press") => format!("pressed {} in", arg(r, "keys").unwrap_or("a key")),
                Some("hover") => "hovered over".to_owned(),
                Some("scroll") => "scrolled".to_owned(),
                Some("focus") => "focused".to_owned(),
                Some("select") => "chose an option in".to_owned(),
                Some("check") => "checked".to_owned(),
                _ => "acted on".to_owned(),
            };
            format!("{verb}{target}{on}")
        }
        "agent.fillForm" => {
            let n = r.args.get("fields").and_then(Value::as_u64).unwrap_or(0);
            let s = if n == 1 { "" } else { "s" };
            format!("filled {n} field{s}{on}")
        }
        "tab.navigate" => match arg(r, "url") {
            Some(url) => format!("opened {url}"),
            None => format!("navigated{on}"),
        },
        "tab.new" => match arg(r, "url") {
            Some(url) => format!("opened a new tab at {url}"),
            None => "opened a new tab".to_owned(),
        },
        "agent.snapshot" => format!("read the page{on}"),
        "page.text" => format!("read the page's text{on}"),
        "page.screenshot" => format!("took a screenshot{on}"),
        "agent.requestOrigin" => {
            format!("asked for {}{on}", arg(r, "level").map_or("a grant", |l| l))
        }
        "agent.requestSession" => "asked for a session".to_owned(),
        "tab.close" => format!("closed a tab{on}"),
        "tab.select" => format!("switched to a tab{on}"),
        "tab.reload" => format!("reloaded{on}"),
        "tab.back" => format!("went back{on}"),
        "tab.forward" => format!("went forward{on}"),
        "" => "a call".to_owned(),
        other => format!("{other}{on}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(event: ActivityKind) -> ActivityRecord {
        ActivityRecord::new(Millis(1_766_399_465_123), 3, "try-agent", "act", event)
    }

    /// A record goes to one line and back unchanged, with the field names of the schema; empty
    /// fields are left out; a damaged or overlong line is no record.
    #[test]
    fn a_record_round_trips_through_one_line() {
        let mut r = record(ActivityKind::Call);
        r.tool = Some("agent.act".to_owned());
        r.tab = Some(7);
        r.origin = Some("https://shop.example".to_owned());
        r.args = call_args(
            "agent.act",
            &json!({ "id": 7, "action": "click", "ref_id": "e12" }),
        );
        r.decision = Some(Decision::Approved);
        r.bytes = Some(812);
        let line = r.to_line();
        assert!(!line.contains('\n'));
        assert_eq!(
            line,
            r#"{"ts":"2025-12-22T10:31:05.123Z","session":3,"client":"try-agent","mode":"act","event":"call","tool":"agent.act","tab":7,"origin":"https://shop.example","args":{"action":"click","ref_id":"e12"},"decision":"approved","bytes":812}"#
        );
        assert_eq!(ActivityRecord::from_line(&line), Some(r.clone()));
        let mut ended = record(ActivityKind::Ended);
        ended.outcome = Some(SessionEnd::Stop.code().to_owned());
        let line = ended.to_line();
        assert!(!line.contains("tool") && !line.contains("args") && !line.contains("bytes"));
        assert_eq!(ActivityRecord::from_line(&line), Some(ended));
        for word in [
            Decision::Auto,
            Decision::Approved,
            Decision::Denied,
            Decision::Declined,
            Decision::Stopped,
            Decision::Refused,
        ] {
            assert_eq!(
                serde_json::to_value(word).unwrap(),
                json!(word.word()),
                "{word:?}"
            );
        }
        assert_eq!(ActivityRecord::from_line("{\"ts\":"), None, "a torn line");
        assert_eq!(ActivityRecord::from_line("not json"), None);
        let long = format!("{{\"ts\":\"{}\"}}", "x".repeat(MAX_LINE_BYTES));
        assert_eq!(ActivityRecord::from_line(&long), None);
        // A client name is tidied and capped.
        let r = ActivityRecord::new(
            Millis(0),
            1,
            &format!("a\nb{}", "c".repeat(200)),
            "act",
            ActivityKind::Began,
        );
        assert_eq!(r.client.chars().count(), MAX_CLIENT_CHARS);
        assert!(r.client.starts_with("abc"));
    }

    #[test]
    fn time_is_utc_iso_with_milliseconds_and_reads_back() {
        assert_eq!(iso_utc(Millis(0)), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_utc(Millis(951_782_400_000)), "2000-02-29T00:00:00.000Z");
        assert_eq!(
            iso_utc(Millis(1_798_000_000_999)),
            "2026-12-23T04:26:40.999Z"
        );
        for ms in [0, 1, 951_782_400_000, 1_766_399_465_123, 4_102_444_799_999] {
            assert_eq!(parse_iso(&iso_utc(Millis(ms))), Some(Millis(ms)));
        }
        for bad in [
            "",
            "2026-12-22",
            "2026-13-01T00:00:00.000Z",
            "2026-12-22T24:00:00.000Z",
            "2026-12-22T10:31:05Z",
            "2026-12-22T10:31:05.12xZ",
        ] {
            assert_eq!(parse_iso(bad), None, "{bad}");
        }
    }

    /// The arguments are an allow-list: what each tool keeps, and nothing else.
    #[test]
    fn the_args_are_an_allow_list() {
        let act = call_args(
            "agent.act",
            &json!({ "id": 1, "action": "fill", "ref_id": "f2:e7", "value": "hunter2" }),
        );
        assert_eq!(
            act,
            call_args("agent.act", &json!({ "action": "fill", "ref_id": "f2:e7" }))
        );
        assert_eq!(
            serde_json::to_value(&act).unwrap(),
            json!({ "action": "fill", "ref_id": "f2:e7" })
        );
        // A press names its key only when it is a named key, never a typed character.
        let press = |keys: &str| {
            call_args(
                "agent.act",
                &json!({ "action": "press", "keys": keys, "ref_id": "e1" }),
            )
            .get("keys")
            .cloned()
        };
        assert_eq!(press("Enter"), Some(json!("Enter")));
        assert_eq!(press("Shift+Tab"), Some(json!("Shift+Tab")));
        assert_eq!(press("a"), None);
        assert_eq!(press("Shift+x"), None);
        assert_eq!(press("hunter2 secret"), None);
        // An action the log does not know, and a ref that is not one.
        let odd = call_args(
            "agent.act",
            &json!({ "action": "type my password", "ref_id": "e1; DROP" }),
        );
        assert_eq!(
            serde_json::to_value(&odd).unwrap(),
            json!({ "action": "other" })
        );
        assert_eq!(
            serde_json::to_value(call_args(
                "agent.fillForm",
                &json!({ "id": 1, "fields": [{ "ref_id": "e1", "value": "a" }, { "ref_id": "e2", "value": "b" }] })
            ))
            .unwrap(),
            json!({ "fields": 2 })
        );
        assert_eq!(
            serde_json::to_value(call_args(
                "tab.navigate",
                &json!({ "id": 1, "url": "https://a.example/x?q=1#top" })
            ))
            .unwrap(),
            json!({ "url": "https://a.example/x?q=1#top" })
        );
        assert_eq!(
            serde_json::to_value(call_args(
                "agent.waitFor",
                &json!({ "condition": "text", "text": "Order placed for Jane" })
            ))
            .unwrap(),
            json!({ "condition": "text" })
        );
        // Unknown tools and unknown params give nothing.
        for (tool, params) in [
            ("agent.findRefs", json!({ "query": "my secret" })),
            ("agent.storage", json!({ "key": "token" })),
            ("agent.snapshot", json!({ "id": 1, "mode": "all" })),
            ("tab.close", json!({ "id": 1 })),
            ("agent.act", json!({ "value": "x", "text": "y" })),
        ] {
            assert!(call_args(tool, &params).is_empty(), "{tool}");
        }
    }

    #[test]
    fn an_address_is_redacted_and_long_data_is_counted_not_kept() {
        assert_eq!(
            url_summary("https://user:pw@a.example/p?token=abc&q=shoes"),
            Some("https://a.example/p?token=\u{2022}\u{2022}\u{2022}&q=shoes".to_owned())
        );
        let data = "x".repeat(300);
        assert_eq!(
            url_summary(&format!("https://a.example/send?d={data}")),
            Some("https://a.example/send (302 bytes of data)".to_owned())
        );
        let data = "y".repeat(256);
        assert_eq!(
            url_summary(&format!("https://a.example/?{data}")),
            Some(format!("https://a.example/?{data}")),
            "256 bytes are kept"
        );
        assert_eq!(url_summary("about:blank"), Some("about:".to_owned()));
        assert_eq!(url_summary("not an address"), None);
        assert_eq!(url_path("https://a.com/x/y?q#f"), "/x/y");
        assert_eq!(url_path("https://a.com"), "");
    }

    /// The scrub test of the schema's own pieces: secrets fed everywhere never reach a line.
    #[test]
    fn no_secret_reaches_a_line() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        let secrets = [
            "hunter2-very-secret",
            "4111111111111111",
            "Bearer sk-live-abcdef",
            jwt,
            "Jane's private note",
        ];
        let calls = [
            (
                "agent.act",
                json!({ "id": 1, "action": "fill", "ref_id": "e2", "value": secrets[0] }),
            ),
            (
                "agent.fillForm",
                json!({ "id": 1, "fields": [
                    { "ref_id": "e3", "value": secrets[1], "autocomplete": "cc-number" },
                    { "ref_id": "e4", "value": secrets[0] }
                ] }),
            ),
            (
                "agent.act",
                json!({ "id": 1, "action": "press", "keys": secrets[0], "headers": { "Authorization": secrets[2] } }),
            ),
            (
                "tab.navigate",
                json!({ "id": 1, "url": format!("https://a.example/cb/{jwt}?access_token={jwt}#id_token={jwt}") }),
            ),
            (
                "tab.new",
                json!({ "url": format!("https://a.example/?q={}&Authorization={}", "z".repeat(300), secrets[2]) }),
            ),
            ("agent.findRefs", json!({ "id": 1, "query": secrets[4] })),
            (
                "agent.waitFor",
                json!({ "id": 1, "condition": "text", "text": secrets[4] }),
            ),
        ];
        for (tool, params) in calls {
            let mut r = record(ActivityKind::Call);
            r.tool = Some(tool.to_owned());
            r.args = call_args(tool, &params);
            let line = r.to_line();
            for s in secrets {
                assert!(!line.contains(s), "{tool}: {s} in {line}");
            }
            assert!(!line.contains("eyJ"), "{line}");
        }
    }

    #[test]
    fn a_held_call_is_named_in_fixed_words() {
        use crate::consequence::{ExfilRule, Risk};
        use emblem_primitives::WebOrigin;
        let origin = |s: &str| -> WebOrigin { SiteUrl::parse(s).unwrap().web_origin().unwrap() };
        let ask = ConfirmAsk::new(
            Consequence::Click {
                name: "place order for jane@example.com".to_owned(),
            },
            Some(origin("https://shop.example")),
            None,
        )
        .with_risk(Risk::High(Category::Money));
        let args = confirm_args(&ask);
        assert_eq!(
            serde_json::to_value(&args).unwrap(),
            json!({ "action": "click", "word": "place order", "touch_id": "money" })
        );
        let exfil = ConfirmAsk::new(
            Consequence::Exfiltration {
                to: origin("https://b.example"),
                site: "b.example".to_owned(),
                bytes: 400,
                so_far: 0,
                rule: ExfilRule::Size,
            },
            Some(origin("https://a.example")),
            None,
        );
        assert_eq!(
            serde_json::to_value(confirm_args(&exfil)).unwrap(),
            json!({ "action": "exfiltration", "to": "https://b.example", "data_bytes": 400, "site_bytes": 0, "rule": "size" })
        );
        // ADR-011: a call held by the site's budget, or by the session's ceiling, says so.
        for (rule, code) in [
            (ExfilRule::SiteBudget, "budget"),
            (ExfilRule::Ceiling, "ceiling"),
        ] {
            let held = ConfirmAsk::new(
                Consequence::Exfiltration {
                    to: origin("https://c.b.example"),
                    site: "b.example".to_owned(),
                    bytes: 200,
                    so_far: 900,
                    rule,
                },
                None,
                None,
            );
            assert_eq!(
                serde_json::to_value(confirm_args(&held)).unwrap(),
                json!({ "action": "exfiltration", "to": "https://c.b.example", "data_bytes": 200, "site_bytes": 900, "rule": code })
            );
        }
    }

    /// The viewer: newest first, at most 500 lines, a run of one session's records is one group,
    /// each line in plain words.
    #[test]
    fn the_viewer_shows_the_newest_500_grouped_by_session() {
        let at = |i: u64, session: u64, event: ActivityKind| {
            let mut r = ActivityRecord::new(Millis(i * 1_000), session, "c", "act", event);
            r.tool = Some("agent.snapshot".to_owned());
            r
        };
        let mut log: Vec<ActivityRecord> = Vec::new();
        for i in 0..600 {
            log.push(at(i, 1 + i / 100, ActivityKind::Call));
        }
        let groups = view(&log);
        let lines: usize = groups.iter().map(|g| g.entries.len()).sum();
        assert_eq!(lines, VIEW_MAX_LINES);
        assert_eq!(
            groups.iter().map(|g| g.session).collect::<Vec<_>>(),
            [6, 5, 4, 3, 2]
        );
        assert_eq!(
            groups[0].entries[0].at,
            Some(Millis(599_000)),
            "newest first"
        );
        assert_eq!(groups[4].entries.last().unwrap().at, Some(Millis(100_000)));
        // Two sessions taking turns are separate groups each time.
        let turns = vec![
            at(1, 1, ActivityKind::Began),
            at(2, 2, ActivityKind::Began),
            at(3, 1, ActivityKind::Call),
            at(4, 1, ActivityKind::Call),
        ];
        let groups = view(&turns);
        assert_eq!(
            groups
                .iter()
                .map(|g| (g.session, g.entries.len()))
                .collect::<Vec<_>>(),
            [(1, 2), (2, 1), (1, 1)]
        );
        assert_eq!(groups[0].heading(), "c \u{00b7} act \u{00b7} session 1");
        assert!(view(&[]).is_empty());
    }

    #[test]
    fn each_record_reads_in_plain_words() {
        let mut click = record(ActivityKind::Call);
        click.tool = Some("agent.act".to_owned());
        click.origin = Some("https://shop.example".to_owned());
        click.args = call_args("agent.act", &json!({ "action": "click", "ref_id": "e12" }));
        assert_eq!(describe(&click), "clicked e12 on shop.example");
        let mut nav = record(ActivityKind::Call);
        nav.tool = Some("tab.navigate".to_owned());
        nav.args = call_args("tab.navigate", &json!({ "url": "https://a.example/x" }));
        assert_eq!(describe(&nav), "opened https://a.example/x");
        let mut began = record(ActivityKind::Began);
        began.args.insert("version".to_owned(), json!("1.2"));
        began
            .args
            .insert("scope".to_owned(), json!(["Agent", "Work"]));
        began.args.insert("peer".to_owned(), json!("unsigned"));
        assert_eq!(
            describe(&began),
            "session began (act) \u{00b7} version 1.2 \u{00b7} spaces: Agent, Work \u{00b7} unsigned"
        );
        let mut origin = record(ActivityKind::Origin);
        origin.origin = Some("https://shop.example".to_owned());
        origin.args.insert("level".to_owned(), json!("act"));
        origin.decision = Some(Decision::Approved);
        assert_eq!(describe(&origin), "granted act on shop.example");
        let mut confirm = record(ActivityKind::Confirm);
        confirm.origin = Some("https://shop.example".to_owned());
        confirm.args.insert("action".to_owned(), json!("submit"));
        confirm.outcome = Some(ConfirmOutcome::Allowed.code().to_owned());
        assert_eq!(describe(&confirm), "allowed: submit a form on shop.example");
        let mut ended = record(ActivityKind::Ended);
        ended.outcome = Some(SessionEnd::Idle.code().to_owned());
        assert_eq!(describe(&ended), "session ended: too long without a call");
        for why in SessionEnd::ALL {
            assert_eq!(SessionEnd::of_code(why.code()), Some(why));
        }
        for o in ConfirmOutcome::ALL {
            assert_eq!(ConfirmOutcome::of_code(o.code()), Some(o));
        }
    }
}
