//! Consequential actions (ADR-010 decision 5, MCP 3e-i): which of an agent session's page actions
//! Emblem holds until the person allows it, decided here from facts Emblem itself read in the page,
//! never from anything the agent said.
//!
//! The engine resolves the target element of a page-acting call in the page's isolated world
//! (`ElementFacts`: tag, `type`, `autocomplete`, the form it belongs to, its accessible name or
//! visible text, `href` and `download` for links), says what the call does to it (`Gesture`), and
//! asks `classify_element`. A navigation is asked of `classify_navigation` with the address it
//! loads. Both take the session's `read` set: an address that carries more than `EXFIL_MAX_BYTES`
//! of data to an origin the session never read is the exfiltration rule.
//!
//! Pure: no I/O, no clock. The words the confirmation bar and the errors use are here too
//! (`Consequence::action`, `ConfirmAsk::title`, `ConfirmAsk::summary`), so the engine and the app
//! say the same thing. No value the agent types is ever in them: a sensitive field's value is
//! `SECRET_SHOWN`.

use std::collections::BTreeSet;

use emblem_primitives::{SiteUrl, WebOrigin};
use serde::{Deserialize, Serialize};

pub use crate::high_risk::Category;

/// The longest accessible name or visible text kept for an element, in characters.
pub const MAX_NAME_CHARS: usize = 80;

/// The most bytes of query and fragment an address may carry to an origin the session never read
/// before the navigation is held: 256 passes, 257 is asked (ADR-010 decision 5).
pub const EXFIL_MAX_BYTES: usize = 256;

/// What the bar and every error show for a value typed into a sensitive field (ADR-010 decision 6).
pub const SECRET_SHOWN: &str = "\u{2022}\u{2022}\u{2022}";

/// The submit-like words (ADR-010 decision 5): a click on an element whose accessible name holds
/// one of them, as whole words in any case, is held. "Payment history" holds no "pay"; "Delete"
/// is "delete".
pub const SUBMIT_WORDS: [&str; 16] = [
    "pay",
    "buy",
    "checkout",
    "order",
    "place order",
    "purchase",
    "delete",
    "remove",
    "send",
    "confirm",
    "transfer",
    "subscribe",
    "sign up",
    "publish",
    "post",
    "unsubscribe",
];

/// What Emblem read of one element in the page's isolated world (`agent_facts.js`). Every string
/// is the page's, so it is shown only as the page's words, and kept short (`tidy`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementFacts {
    /// The tag, lower case (`button`, `input`, `a`).
    pub tag: String,
    /// The `type` attribute, lower case; empty when it has none.
    #[serde(rename = "type", default)]
    pub kind: String,
    /// The `autocomplete` attribute, lower case; empty when it has none.
    #[serde(default)]
    pub autocomplete: String,
    /// The address the element's form submits to (`form.action`), when it belongs to a form.
    #[serde(default)]
    pub form: Option<String>,
    /// Its accessible name, or its visible text: trimmed, blanks folded, at most `MAX_NAME_CHARS`.
    /// Never a field's value.
    #[serde(default)]
    pub name: String,
    /// A link's address (`a`, `area`), resolved against the page.
    #[serde(default)]
    pub href: Option<String>,
    /// A link with a `download` attribute.
    #[serde(default)]
    pub download: bool,
}

impl ElementFacts {
    /// The facts as Emblem keeps them, whatever the script sent: the tag, type and autocomplete in
    /// lower case, the name with blanks folded, no control characters and at most
    /// `MAX_NAME_CHARS`.
    pub fn tidy(mut self) -> ElementFacts {
        self.tag = self.tag.trim().to_lowercase();
        self.kind = self.kind.trim().to_lowercase();
        self.autocomplete = self.autocomplete.trim().to_lowercase();
        let folded: String = self
            .name
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_NAME_CHARS)
            .collect();
        self.name = folded;
        self
    }

    fn is_link(&self) -> bool {
        matches!(self.tag.as_str(), "a" | "area") && self.href.is_some()
    }

    fn is_file_input(&self) -> bool {
        self.tag == "input" && self.kind == "file"
    }

    /// A control that submits its form when clicked: a `button` whose type is not `button` or
    /// `reset` (no type, `submit`, or a word HTML does not know, which is `submit`) inside a form,
    /// or an `input` of type `submit` or `image`.
    pub fn is_submit_control(&self) -> bool {
        match self.tag.as_str() {
            "button" => self.form.is_some() && !matches!(self.kind.as_str(), "button" | "reset"),
            "input" => matches!(self.kind.as_str(), "submit" | "image"),
            _ => false,
        }
    }

    /// A field whose value is a secret: `type=password`, or an `autocomplete` token
    /// `one-time-code` or `cc-…` (ADR-010 decision 5).
    pub fn sensitive(&self) -> Option<SensitiveField> {
        if self.kind == "password" {
            return Some(SensitiveField::Password);
        }
        for token in self.autocomplete.split_whitespace() {
            if token == "one-time-code" {
                return Some(SensitiveField::OneTimeCode);
            }
            if token.starts_with("cc-") {
                return Some(SensitiveField::Payment);
            }
        }
        None
    }

    /// Enter in this element submits its form: an `input` in a form that takes text (implicit
    /// submission), not a button, a file chooser or a hidden field.
    fn enter_submits(&self) -> bool {
        self.tag == "input"
            && self.form.is_some()
            && !matches!(
                self.kind.as_str(),
                "button" | "reset" | "file" | "hidden" | "checkbox" | "radio"
            )
    }

    /// The names of the fields in which `self` and `other` differ (`tag`, `type`, `autocomplete`,
    /// `form`, `name`, `href`, `download`): what a log may say of a page that changed, never the
    /// values.
    pub fn differs_in(&self, other: &ElementFacts) -> Vec<&'static str> {
        [
            ("tag", self.tag != other.tag),
            ("type", self.kind != other.kind),
            ("autocomplete", self.autocomplete != other.autocomplete),
            ("form", self.form != other.form),
            ("name", self.name != other.name),
            ("href", self.href != other.href),
            ("download", self.download != other.download),
        ]
        .into_iter()
        .filter_map(|(field, differs)| differs.then_some(field))
        .collect()
    }

    /// How the bar names the element: `button “Place order”`, `password field “Password”`,
    /// `link “Report”`. Never a value.
    pub fn words(&self) -> String {
        let what = match (self.tag.as_str(), self.kind.as_str()) {
            ("a" | "area", _) => "link",
            ("button", _) | ("input", "submit" | "image" | "button" | "reset") => "button",
            ("input", "file") => "file field",
            ("input", "password") => "password field",
            ("input", _) => "field",
            ("textarea", _) => "text box",
            ("select", _) => "list",
            ("", _) => "element",
            (tag, _) => tag,
        };
        if self.name.is_empty() {
            what.to_owned()
        } else {
            format!("{what} \u{201c}{}\u{201d}", self.name)
        }
    }
}

/// What a page-acting call does to its target element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    /// A click (`agent.act` click or double click).
    Click,
    /// The Enter key (`agent.act` press with `Enter`).
    Enter,
    /// Typing a value (`agent.act` fill, `agent.fillForm`).
    Type,
    /// Setting the files of a file input. No agent command does this yet (3e-i: N/A); the row is
    /// here so the first one that does is held.
    SetFiles,
}

/// The kind of secret a sensitive field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveField {
    Password,
    OneTimeCode,
    Payment,
}

/// Why a call is held for the person (ADR-010 decision 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Consequence {
    /// (a) It submits a form: a click or Enter on a submit control, or Enter in a form's field.
    Submit,
    /// (a) A click on an element whose name holds a submit-like word (`SUBMIT_WORDS`).
    Click { name: String },
    /// (b) Typing into a password, one-time code or payment field.
    Sensitive(SensitiveField),
    /// (c) A file chooser, or setting a file input's files.
    Upload,
    /// (d) A click on a link with a `download` attribute.
    Download,
    /// (e) Answering a browser permission prompt (no agent command can yet: N/A in 3e-i).
    Permission,
    /// (f) Opening an address that carries `bytes` (more than `EXFIL_MAX_BYTES`) of query and
    /// fragment to `to`, an origin the session never read.
    Exfiltration { to: WebOrigin, bytes: usize },
}

impl Consequence {
    /// What the person is asked to allow: "submit a form", "click “Place order”", "type into a
    /// password field", "upload a file", "download a file", "answer a permission prompt", "open a
    /// link carrying data to https://b.example".
    pub fn action(&self) -> String {
        match self {
            Consequence::Submit => "submit a form".to_owned(),
            Consequence::Click { name } => format!("click \u{201c}{name}\u{201d}"),
            Consequence::Sensitive(SensitiveField::Password) => {
                "type into a password field".to_owned()
            }
            Consequence::Sensitive(SensitiveField::OneTimeCode) => {
                "type into a one-time code field".to_owned()
            }
            Consequence::Sensitive(SensitiveField::Payment) => {
                "type into a payment field".to_owned()
            }
            Consequence::Upload => "upload a file".to_owned(),
            Consequence::Download => "download a file".to_owned(),
            Consequence::Permission => "answer a permission prompt".to_owned(),
            Consequence::Exfiltration { to, .. } => format!("open a link carrying data to {to}"),
        }
    }
}

/// How strongly the person must confirm (MCP 3e-ii, `crate::high_risk::risk_of`): `Normal` is the
/// bar alone; `High` is the bar, then Touch ID or the Mac's password after **Allow once**.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Normal,
    High(Category),
}

impl Risk {
    /// The higher of the two: `self` when it is already high.
    pub fn or(self, other: Risk) -> Risk {
        match self {
            Risk::High(_) => self,
            Risk::Normal => other,
        }
    }

    /// The bar's line for a high-risk site: "🔒 Banking or payments site: Touch ID or your
    /// password is needed". `None` for a normal one.
    pub fn line(self) -> Option<String> {
        match self {
            Risk::Normal => None,
            Risk::High(c) => Some(format!(
                "\u{1f512} {}: Touch ID or your password is needed",
                c.site_words()
            )),
        }
    }
}

/// One held call as the confirmation bar shows it: what it does, where, to what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmAsk {
    pub consequence: Consequence,
    /// The origin of the page the call acts on (`None` for a tab with no web page yet).
    pub origin: Option<WebOrigin>,
    /// The bar's second line: the element (`ElementFacts::words`), "value •••" for a sensitive
    /// field, the bytes an exfiltration address carries. Never a value, never a raw address.
    pub element: String,
    pub risk: Risk,
}

impl ConfirmAsk {
    /// The held call `consequence` on `origin`, described from `facts` (none for a navigation).
    pub fn new(
        consequence: Consequence,
        origin: Option<WebOrigin>,
        facts: Option<&ElementFacts>,
    ) -> ConfirmAsk {
        let mut parts: Vec<String> = facts.map(ElementFacts::words).into_iter().collect();
        match &consequence {
            Consequence::Sensitive(_) => parts.push(format!("value {SECRET_SHOWN}")),
            Consequence::Exfiltration { bytes, .. } => {
                parts.push(format!("{bytes} bytes of data in the address"));
            }
            _ => {}
        }
        ConfirmAsk {
            consequence,
            origin,
            element: parts.join(" \u{00b7} "),
            risk: Risk::Normal,
        }
    }

    /// "submit a form on https://shop.example": what the call would do, for the declined error.
    pub fn summary(&self) -> String {
        match &self.origin {
            Some(origin) => format!("{} on {origin}", self.consequence.action()),
            None => self.consequence.action(),
        }
    }

    /// "“claude-code” wants to submit a form on https://shop.example": the bar's first line.
    pub fn title(&self, client: &str) -> String {
        format!("\u{201c}{client}\u{201d} wants to {}", self.summary())
    }

    /// The same ask, as strongly confirmed as `risk` says.
    pub fn with_risk(mut self, risk: Risk) -> ConfirmAsk {
        self.risk = risk;
        self
    }

    /// The reason the system's Touch ID sheet shows for a high-risk ask (macOS puts "Emblem is
    /// trying to" before it): "allow “claude-code” to submit a form on https://bank.example".
    pub fn auth_reason(&self, client: &str) -> String {
        format!("allow \u{201c}{client}\u{201d} to {}", self.summary())
    }
}

/// The submit-like word of `SUBMIT_WORDS` that `name` holds as whole words, in any case, if any
/// (the longest one when several do).
pub fn submit_word(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let mut best: Option<&'static str> = None;
    for phrase in SUBMIT_WORDS {
        let wanted: Vec<&str> = phrase.split(' ').collect();
        let found = words.windows(wanted.len()).any(|w| w == wanted.as_slice());
        if found && best.is_none_or(|b| phrase.len() > b.len()) {
            best = Some(phrase);
        }
    }
    best
}

/// (f) Does opening `url` carry data out: more than `EXFIL_MAX_BYTES` of query and fragment to a
/// web origin not in `read`?
pub fn classify_navigation(url: &SiteUrl, read: &BTreeSet<WebOrigin>) -> Option<Consequence> {
    let to = url.web_origin()?;
    let bytes = url.data_bytes();
    (bytes > EXFIL_MAX_BYTES && !read.contains(&to))
        .then_some(Consequence::Exfiltration { to, bytes })
}

/// Is `gesture` on the element `facts` consequential for a session that read `read`? The first
/// rule that applies, in this order: an upload, a sensitive field, a download, exfiltration, a
/// submit, a submit-like name. `None`: the call runs at once.
pub fn classify_element(
    gesture: Gesture,
    facts: &ElementFacts,
    read: &BTreeSet<WebOrigin>,
) -> Option<Consequence> {
    match gesture {
        Gesture::SetFiles => Some(Consequence::Upload),
        Gesture::Type if facts.is_file_input() => Some(Consequence::Upload),
        Gesture::Type => facts.sensitive().map(Consequence::Sensitive),
        Gesture::Enter => {
            (facts.is_submit_control() || facts.enter_submits()).then_some(Consequence::Submit)
        }
        Gesture::Click => {
            if facts.is_file_input() {
                return Some(Consequence::Upload);
            }
            if facts.is_link() {
                if facts.download {
                    return Some(Consequence::Download);
                }
                let target = facts.href.as_deref().and_then(|h| SiteUrl::parse(h).ok());
                if let Some(c) = target.and_then(|url| classify_navigation(&url, read)) {
                    return Some(c);
                }
            }
            if facts.is_submit_control() {
                return Some(Consequence::Submit);
            }
            submit_word(&facts.name).map(|_| Consequence::Click {
                name: facts.name.clone(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(tag: &str, kind: &str) -> ElementFacts {
        ElementFacts {
            tag: tag.to_owned(),
            kind: kind.to_owned(),
            ..ElementFacts::default()
        }
    }

    fn in_form(mut f: ElementFacts) -> ElementFacts {
        f.form = Some("https://shop.example/buy".to_owned());
        f
    }

    fn named(mut f: ElementFacts, name: &str) -> ElementFacts {
        f.name = name.to_owned();
        f
    }

    fn link(href: &str) -> ElementFacts {
        ElementFacts {
            tag: "a".to_owned(),
            href: Some(href.to_owned()),
            ..ElementFacts::default()
        }
    }

    fn origin(s: &str) -> WebOrigin {
        SiteUrl::parse(s).unwrap().web_origin().unwrap()
    }

    fn none() -> BTreeSet<WebOrigin> {
        BTreeSet::new()
    }

    /// The word list as one table: whole words in any case, near-misses do not match.
    #[test]
    fn submit_words_match_whole_words_only() {
        for (name, word) in [
            ("Delete", Some("delete")),
            ("DELETE ACCOUNT", Some("delete")),
            ("Pay", Some("pay")),
            ("Pay now", Some("pay")),
            ("Place order", Some("place order")),
            ("Order", Some("order")),
            ("Buy", Some("buy")),
            ("Checkout", Some("checkout")),
            ("Purchase", Some("purchase")),
            ("Remove item", Some("remove")),
            ("Send", Some("send")),
            ("Confirm", Some("confirm")),
            ("Transfer funds", Some("transfer")),
            ("Subscribe", Some("subscribe")),
            ("Sign up", Some("sign up")),
            ("sign-up", Some("sign up")),
            ("Publish", Some("publish")),
            ("Post", Some("post")),
            ("Unsubscribe", Some("unsubscribe")),
            ("Confirm & pay", Some("confirm")),
            // Near-misses.
            ("Payment history", None),
            ("Paypal", None),
            ("Repay", None),
            ("Ordered list", None),
            ("Postpone", None),
            ("Resend", None),
            ("Signup", None),
            ("Sign in", None),
            ("Deleted items", None),
            ("Sender", None),
            ("Confirmation", None),
            ("", None),
        ] {
            assert_eq!(submit_word(name), word, "{name:?}");
        }
        assert_eq!(SUBMIT_WORDS.len(), 16);
    }

    /// (a) Submits: a submit control in a form, an input submit or image, Enter in a form's field;
    /// a plain button, a reset, a button outside a form are not.
    #[test]
    fn a_submit_control_or_enter_in_a_form_submits() {
        let r = none();
        for (facts, gesture, want) in [
            (in_form(el("button", "")), Gesture::Click, true),
            (in_form(el("button", "submit")), Gesture::Click, true),
            (in_form(el("button", "nonsense")), Gesture::Click, true),
            (in_form(el("button", "button")), Gesture::Click, false),
            (in_form(el("button", "reset")), Gesture::Click, false),
            (el("button", ""), Gesture::Click, false),
            (el("input", "submit"), Gesture::Click, true),
            (in_form(el("input", "image")), Gesture::Click, true),
            (in_form(el("input", "text")), Gesture::Click, false),
            (in_form(el("button", "")), Gesture::Enter, true),
            (in_form(el("input", "text")), Gesture::Enter, true),
            (in_form(el("input", "")), Gesture::Enter, true),
            (in_form(el("input", "password")), Gesture::Enter, true),
            (el("input", "text"), Gesture::Enter, false),
            (in_form(el("textarea", "")), Gesture::Enter, false),
            (in_form(el("input", "checkbox")), Gesture::Enter, false),
            (in_form(el("button", "submit")), Gesture::Type, false),
        ] {
            let got = classify_element(gesture, &facts, &r);
            assert_eq!(
                got == Some(Consequence::Submit),
                want,
                "{facts:?} {gesture:?}: {got:?}"
            );
        }
        // A click on anything named with a submit-like word, in a form or not.
        let delete = named(el("div", ""), "Delete");
        assert_eq!(
            classify_element(Gesture::Click, &delete, &r),
            Some(Consequence::Click {
                name: "Delete".to_owned()
            })
        );
        let history = named(link("https://bank.example/history"), "Payment history");
        assert_eq!(classify_element(Gesture::Click, &history, &r), None);
        // A submit control wins over its name.
        let order = named(in_form(el("button", "")), "Place order");
        assert_eq!(
            classify_element(Gesture::Click, &order, &r),
            Some(Consequence::Submit)
        );
        // Hovering and the like are never asked of the classifier; a typed value into a button
        // named "Pay" is not a click.
        assert_eq!(
            classify_element(Gesture::Type, &named(el("button", ""), "Pay"), &r),
            None
        );
    }

    /// (b) Sensitive fields: password, one-time code, any `cc-` token; typing only.
    #[test]
    fn typing_into_a_secret_field_is_sensitive() {
        let r = none();
        let ac = |a: &str| ElementFacts {
            tag: "input".to_owned(),
            autocomplete: a.to_owned(),
            ..ElementFacts::default()
        };
        for (facts, want) in [
            (el("input", "password"), Some(SensitiveField::Password)),
            (ac("one-time-code"), Some(SensitiveField::OneTimeCode)),
            (ac("cc-number"), Some(SensitiveField::Payment)),
            (ac("cc-csc"), Some(SensitiveField::Payment)),
            (ac("cc-exp-month"), Some(SensitiveField::Payment)),
            (
                ac("section-a billing cc-name"),
                Some(SensitiveField::Payment),
            ),
            (ac("username"), None),
            (ac("current-password"), None),
            (ac("acc-number"), None),
            (el("input", "text"), None),
            (el("input", "email"), None),
        ] {
            assert_eq!(
                classify_element(Gesture::Type, &facts, &r),
                want.map(Consequence::Sensitive),
                "{facts:?}"
            );
        }
        // Clicking a password field is not typing into it.
        assert_eq!(
            classify_element(Gesture::Click, &el("input", "password"), &r),
            None
        );
    }

    /// (c) Uploads: setting files, typing into or clicking a file input. (d) Downloads: a click
    /// on a link with `download`. (e) Permission prompts: words only (no command answers one).
    #[test]
    fn uploads_downloads_and_permission_prompts() {
        let r = none();
        let file = el("input", "file");
        assert_eq!(
            classify_element(Gesture::SetFiles, &el("input", "text"), &r),
            Some(Consequence::Upload)
        );
        for g in [Gesture::Type, Gesture::Click] {
            assert_eq!(
                classify_element(g, &file, &r),
                Some(Consequence::Upload),
                "{g:?}"
            );
        }
        let mut report = link("https://a.example/report.csv");
        assert_eq!(classify_element(Gesture::Click, &report, &r), None);
        report.download = true;
        assert_eq!(
            classify_element(Gesture::Click, &report, &r),
            Some(Consequence::Download)
        );
        // `download` on something that is not a link is nothing.
        let mut span = el("span", "");
        span.download = true;
        assert_eq!(classify_element(Gesture::Click, &span, &r), None);
        assert_eq!(
            Consequence::Permission.action(),
            "answer a permission prompt"
        );
    }

    /// (f) Exfiltration: 256 bytes of query and fragment pass, 257 are held; an origin in `read`
    /// is never held; a link and a navigation count the same.
    #[test]
    fn an_address_carrying_more_than_256_bytes_out_is_held() {
        let at = |n: usize| format!("http://localhost:9000/c?{}", "a".repeat(n));
        let split = |q: usize, f: usize| {
            format!(
                "http://localhost:9000/c?{}#{}",
                "q".repeat(q),
                "f".repeat(f)
            )
        };
        let r = none();
        let nav = |s: &str, read: &BTreeSet<WebOrigin>| {
            classify_navigation(&SiteUrl::parse(s).unwrap(), read)
        };
        assert_eq!(nav(&at(256), &r), None);
        assert_eq!(
            nav(&at(257), &r),
            Some(Consequence::Exfiltration {
                to: origin("http://localhost:9000/"),
                bytes: 257
            })
        );
        assert_eq!(nav(&split(200, 56), &r), None, "the marks are not counted");
        assert!(nav(&split(200, 57), &r).is_some());
        assert_eq!(
            nav(&at(10_000), &r).map(|c| c.action()),
            Some("open a link carrying data to http://localhost:9000".to_owned())
        );
        // The same address to an origin the session read: not held.
        let read = BTreeSet::from([origin("http://localhost:9000/")]);
        assert_eq!(nav(&at(257), &read), None);
        // Another port of a read host is another origin.
        let other_port = BTreeSet::from([origin("http://localhost:9001/")]);
        assert!(nav(&at(257), &other_port).is_some());
        // No web origin, no rule.
        assert_eq!(nav("about:blank", &r), None);
        // A link click is the same rule; a download link is a download first.
        assert!(classify_element(Gesture::Click, &link(&at(257)), &r).is_some());
        assert_eq!(classify_element(Gesture::Click, &link(&at(256)), &r), None);
        assert_eq!(
            classify_element(Gesture::Click, &link(&at(257)), &read),
            None
        );
        let mut both = link(&at(400));
        both.download = true;
        assert_eq!(
            classify_element(Gesture::Click, &both, &r),
            Some(Consequence::Download)
        );
        // A link that is not a web address (`mailto:`) is not parsed into one.
        assert_eq!(
            classify_element(Gesture::Click, &link("mailto:a@b.example"), &r),
            None
        );
    }

    /// A high-risk ask (MCP 3e-ii): the bar's lock line per category, none for a normal one, and
    /// the reason the Touch ID sheet shows.
    #[test]
    fn a_high_risk_ask_says_touch_id_is_needed() {
        let bank = Some(origin("https://www.paypal.com/"));
        let button = named(in_form(el("button", "")), "Send money");
        let ask = ConfirmAsk::new(Consequence::Submit, bank, Some(&button));
        assert_eq!(ask.risk.line(), None);
        let ask = ask.with_risk(Risk::High(Category::Money));
        assert_eq!(
            ask.risk.line().as_deref(),
            Some("\u{1f512} Banking or payments site: Touch ID or your password is needed")
        );
        assert_eq!(
            ask.auth_reason("try-agent"),
            "allow \u{201c}try-agent\u{201d} to submit a form on https://www.paypal.com"
        );
        for (c, words) in [
            (Category::Email, "Email site"),
            (Category::Health, "Health site"),
            (Category::Listed, "Site on your Touch ID list"),
        ] {
            assert_eq!(
                Risk::High(c).line(),
                Some(format!(
                    "\u{1f512} {words}: Touch ID or your password is needed"
                ))
            );
        }
        // The higher of two risks.
        let high = Risk::High(Category::Email);
        assert_eq!(Risk::Normal.or(high), high);
        assert_eq!(high.or(Risk::High(Category::Money)), high);
        assert_eq!(Risk::Normal.or(Risk::Normal), Risk::Normal);
    }

    /// The bar's words: each action, the element line, the byte count, and `•••` for a secret.
    #[test]
    fn the_words_name_the_action_the_element_and_hide_secrets() {
        let shop = Some(origin("https://shop.example/"));
        let order = named(in_form(el("button", "")), "Place order");
        let ask = ConfirmAsk::new(Consequence::Submit, shop.clone(), Some(&order));
        assert_eq!(
            ask.title("claude-code"),
            "\u{201c}claude-code\u{201d} wants to submit a form on https://shop.example"
        );
        assert_eq!(ask.element, "button \u{201c}Place order\u{201d}");
        assert_eq!(ask.summary(), "submit a form on https://shop.example");
        assert_eq!(ask.risk, Risk::Normal);
        let pw = named(el("input", "password"), "Password");
        let ask = ConfirmAsk::new(
            Consequence::Sensitive(SensitiveField::Password),
            shop.clone(),
            Some(&pw),
        );
        assert_eq!(
            ask.element,
            "password field \u{201c}Password\u{201d} \u{00b7} value \u{2022}\u{2022}\u{2022}"
        );
        let exfil = Consequence::Exfiltration {
            to: origin("http://localhost:9000/"),
            bytes: 412,
        };
        let ask = ConfirmAsk::new(exfil.clone(), None, None);
        assert_eq!(ask.element, "412 bytes of data in the address");
        assert_eq!(
            ask.title("a"),
            "\u{201c}a\u{201d} wants to open a link carrying data to http://localhost:9000"
        );
        for (c, words) in [
            (Consequence::Submit, "submit a form"),
            (
                Consequence::Click {
                    name: "Place order".to_owned(),
                },
                "click \u{201c}Place order\u{201d}",
            ),
            (
                Consequence::Sensitive(SensitiveField::Password),
                "type into a password field",
            ),
            (
                Consequence::Sensitive(SensitiveField::OneTimeCode),
                "type into a one-time code field",
            ),
            (
                Consequence::Sensitive(SensitiveField::Payment),
                "type into a payment field",
            ),
            (Consequence::Upload, "upload a file"),
            (Consequence::Download, "download a file"),
            (Consequence::Permission, "answer a permission prompt"),
        ] {
            assert_eq!(c.action(), words);
        }
        for (facts, words) in [
            (
                named(link("https://a.example/"), "Docs"),
                "link \u{201c}Docs\u{201d}",
            ),
            (el("input", "file"), "file field"),
            (
                named(el("input", "email"), "Email"),
                "field \u{201c}Email\u{201d}",
            ),
            (el("textarea", ""), "text box"),
            (el("", ""), "element"),
            (el("div", ""), "div"),
        ] {
            assert_eq!(facts.words(), words);
        }
    }

    #[test]
    fn differences_are_named_by_field_only() {
        let a = named(in_form(el("button", "")), "Place order");
        assert!(a.differs_in(&a.clone()).is_empty());
        let mut b = a.clone();
        b.name = "Place order now".to_owned();
        b.href = Some("https://x.example/".to_owned());
        assert_eq!(a.differs_in(&b), ["name", "href"]);
    }

    /// What the page sent is kept short and plain.
    #[test]
    fn facts_are_tidied() {
        let raw = ElementFacts {
            tag: " BUTTON ".to_owned(),
            kind: "Submit".to_owned(),
            autocomplete: "CC-Number".to_owned(),
            name: format!("  Place\n\t order {}\u{7}", "x".repeat(200)),
            ..ElementFacts::default()
        };
        let t = raw.tidy();
        assert_eq!((t.tag.as_str(), t.kind.as_str()), ("button", "submit"));
        assert_eq!(t.autocomplete, "cc-number");
        assert!(t.name.starts_with("Place order x"), "{}", t.name);
        assert_eq!(t.name.chars().count(), MAX_NAME_CHARS);
        assert!(!t.name.chars().any(char::is_control));
        let json = serde_json::json!({ "tag": "a", "type": "", "href": "https://a.example/", "download": true });
        let f: ElementFacts = serde_json::from_value(json).unwrap();
        assert!(f.download && f.is_link());
    }
}
