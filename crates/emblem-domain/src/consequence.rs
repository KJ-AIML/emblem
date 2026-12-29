//! Consequential actions (ADR-010 decision 5, MCP 3e-i): which of an agent session's page actions
//! Emblem holds until the person allows it, decided here from facts Emblem itself read in the page,
//! never from anything the agent said.
//!
//! The engine resolves the target element of a page-acting call in the page's isolated world
//! (`ElementFacts`: tag, `type`, `autocomplete`, the form it belongs to, its accessible name or
//! visible text, `href` and `download` for links), says what the call does to it (`Gesture`), and
//! asks `classify_element`. A navigation is asked of `classify_navigation` with the address it
//! loads. Both take the session's data budget and the origins the person granted it: the
//! exfiltration rule of ADR-011 (`DataBudget`, `address_data`).
//!
//! Pure: no I/O, no clock. The words the confirmation bar and the errors use are here too
//! (`Consequence::action`, `ConfirmAsk::title`, `ConfirmAsk::summary`), so the engine and the app
//! say the same thing. No value the agent types is ever in them: a sensitive field's value is
//! `SECRET_SHOWN`.

use std::collections::{BTreeMap, BTreeSet};

use emblem_primitives::{SiteUrl, WebOrigin};
use serde::{Deserialize, Serialize};

pub use crate::high_risk::Category;

/// The longest accessible name or visible text kept for an element, in characters.
pub const MAX_NAME_CHARS: usize = 80;

/// The most data bytes (`address_data`) one address may carry to an origin the person did not
/// grant before it is held, whatever the budget says: 256 passes, 257 is asked (ADR-010 decision
/// 5, kept by ADR-011 as the fast path).
pub const EXFIL_MAX_BYTES: usize = 256;

/// The bytes of a path that are free (ADR-011): `/docs/api/v2/page` costs nothing; the path's
/// bytes beyond the first 64 (its leading `/` included) are data.
pub const PATH_FREE_BYTES: usize = 64;

/// The bytes of host labels left of the registrable domain that are free (ADR-011): `www.`,
/// `app.`, `eu-west-1.console.` cost nothing; the bytes beyond 24 (dots between labels included)
/// are data.
pub const LABELS_FREE_BYTES: usize = 24;

/// A session's budget per site (registrable domain) of unasked data bytes (ADR-011): a running
/// total at or under 1,024 asks nothing; the call that would take it past 1,024 is held.
pub const SITE_BUDGET_BYTES: usize = 1_024;

/// A session's ceiling across all sites (ADR-011): the first 8,192 unasked data bytes pass; after
/// that, every address that carries any data byte is held.
pub const SESSION_CEILING_BYTES: usize = 8_192;

/// The free bytes one agent session may spend on the allowances (ADR-012): the path and label
/// bytes an address gets free (`PATH_FREE_BYTES`, `LABELS_FREE_BYTES`) come from this pool, and when
/// it is empty every path and label byte counts. So at most 16 KiB through the allowances plus the
/// ceiling's 8 KiB leave a session unasked, whatever the call rate.
pub const ALLOWANCE_POOL_BYTES: usize = 16_384;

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

/// The submit-like words in Thai (#176): the 16 above, and withdraw, top up and file (an
/// application, a tax return). Thai is written without spaces, so one counts wherever it stands in
/// a name (`holds_thai`), outside a phrase of `THAI_HARMLESS`.
pub const THAI_SUBMIT_WORDS: [&str; 29] = [
    "ชำระ",
    "จ่าย",
    "ซื้อ",
    "สั่ง",
    "ลบ",
    "นำออก",
    "เอาออก",
    "ส่ง",
    "ยื่น",
    "ยืนยัน",
    "โอน",
    "ถอน",
    "เติมเงิน",
    "สมัคร",
    "ลงทะเบียน",
    "ยกเลิกสมาชิก",
    "ยกเลิกการเป็นสมาชิก",
    "เลิกติดตาม",
    "เลิกการติดตาม",
    "เผยแพร่",
    "โพสต์",
    "โพสท์",
    "โพส",
    "เช็คเอาต์",
    "เช็กเอาต์",
    "เช็คเอาท์",
    "เช็กเอาท์",
    "เช็คเอ้าท์",
    "เช็กเอ้าท์",
];

/// Thai phrases that hold one of `THAI_SUBMIT_WORDS` and do nothing of the kind, longer ones first.
/// The last five are two words that only meet: "ข้อมูลบริษัท" (company details) holds "ลบ". Only
/// what cannot hide a real one belongs here: not "จัดส่ง" (deliver, but also send), nor "กลบ" (to
/// bury), since "เลือกลบ" (choose delete) holds it. In doubt, the person is asked.
const THAI_HARMLESS: [&str; 25] = [
    "ประวัติการสั่งซื้อ",
    "ประวัติการซื้อ",
    "ประวัติการชำระเงิน",
    "ประวัติการโอน",
    "ที่อยู่จัดส่ง",
    "หลบ",
    "วิธีการจัดส่ง",
    "ค่าจัดส่ง",
    "วันที่จัดส่ง",
    "วิธีจัดส่ง",
    "บริษัทขนส่ง",
    "ค่าขนส่ง",
    "ส่งออก",
    "ส่งเสริม",
    "ผู้ส่ง",
    "ค่าใช้จ่าย",
    "รายจ่าย",
    "ผู้ซื้อ",
    "คำสั่ง",
    "ผู้สมัคร",
    "ข้อมูลบ",
    "อีเมลบ",
    "ผลบ",
    "วิดีโอน",
    "วีดีโอน",
];

/// Thai names that do nothing, but only as the whole name: my orders, my purchases, delivery,
/// transport. "ยกเลิกคำสั่งซื้อของฉัน" cancels one, and "ดำเนินการจัดส่ง" ships it.
const THAI_HARMLESS_NAMES: [&str; 4] = ["คำสั่งซื้อของฉัน", "การซื้อของฉัน", "การจัดส่ง", "การขนส่ง"];

/// Where "ส่งออก" is not export but "ส่ง" (send) and another word: send out, send the design.
const THAI_SENDS: [&str; 2] = ["ส่งออกไป", "ส่งออกแบบ"];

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
    /// The page lets a person edit its text in place (`isContentEditable`): a rich text editor.
    #[serde(default)]
    pub editable: bool,
    /// The `role` attribute, lower case; empty when it has none.
    #[serde(default)]
    pub role: String,
    /// The origin of the document it is in (`null` for a sandboxed one), which in a frame need not
    /// be the tab's. `None`: the page did not say.
    #[serde(default)]
    pub origin: Option<String>,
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

    /// The address a click on this element opens: a link's (not a download link's), when it is a
    /// `SiteUrl`. What a link click costs the session's data budget (ADR-011).
    pub fn link_target(&self) -> Option<SiteUrl> {
        if !self.is_link() || self.download {
            return None;
        }
        self.href.as_deref().and_then(|h| SiteUrl::parse(h).ok())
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
            // A web component's button, which submits the form around it.
            tag => tag.contains('-') && self.kind == "submit",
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

    /// Enter in this element submits its form (implicit submission): an `input` or a `select` in a
    /// form, not a button, a file chooser or a hidden field. A checkbox and a radio button do too
    /// in Chromium.
    fn enter_submits(&self) -> bool {
        self.form.is_some()
            && match self.tag.as_str() {
                "input" => !matches!(self.kind.as_str(), "button" | "reset" | "file" | "hidden"),
                "select" => true,
                _ => false,
            }
    }

    /// A real checkbox or radio button: turning it on or off sends nothing by itself.
    fn is_tick_box(&self) -> bool {
        self.tag == "input" && matches!(self.kind.as_str(), "checkbox" | "radio")
    }

    /// `fillForm` turns it on or off with a click: anything that says it is a checkbox, a radio
    /// button or a switch, and is not a real one.
    fn ticked_by_a_click(&self) -> bool {
        self.tag != "input" && matches!(self.role.as_str(), "checkbox" | "radio" | "switch")
    }

    /// The web origin of the document it is in: `Err` when the page named one that is not a web
    /// origin (a sandboxed frame's `null`), `Ok(None)` when it named none.
    pub fn web_origin(&self) -> Result<Option<WebOrigin>, NoWebOrigin> {
        match self.origin.as_deref() {
            None => Ok(None),
            Some(o) => SiteUrl::parse(o)
                .ok()
                .and_then(|u| u.web_origin())
                .map(Some)
                .ok_or(NoWebOrigin),
        }
    }

    /// Keys typed here are text: a text field, a text area or a rich text editor.
    fn takes_text(&self) -> bool {
        match self.tag.as_str() {
            "textarea" => true,
            "input" => !matches!(
                self.kind.as_str(),
                "button"
                    | "submit"
                    | "image"
                    | "reset"
                    | "checkbox"
                    | "radio"
                    | "file"
                    | "hidden"
                    | "range"
                    | "color"
            ),
            // A button or a link inside an editor is still one.
            "button" | "a" | "area" => false,
            _ => self.editable,
        }
    }

    /// The names of the fields in which `self` and `other` differ (`tag`, `type`, `autocomplete`,
    /// `form`, `name`, `href`, `download`, `editable`, `role`, `origin`): what a log may say of a page that changed, never the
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
            ("editable", self.editable != other.editable),
            ("role", self.role != other.role),
            ("origin", self.origin != other.origin),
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
            _ if self.editable => "text box",
            (tag, _) => tag,
        };
        match quoted(&self.name) {
            Some(name) => format!("{what} {name}"),
            None => what.to_owned(),
        }
    }
}

/// A document that named an origin which is no web origin (`ElementFacts::web_origin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoWebOrigin;

/// What a page-acting call does to its target element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    /// A click (`agent.act` click or double click).
    Click,
    /// The Enter key (`agent.act` press with `Enter`).
    Enter,
    /// The Space key (`agent.act` press with `Space`): on a button it is a click.
    Space,
    /// Another key that writes or erases (`agent.act` press with one character, `Backspace` or
    /// `Delete`).
    Key,
    /// Ticking or clearing (`agent.act` check): a click on anything but a real checkbox.
    Tick,
    /// Typing a value (`agent.act` fill, `agent.fillForm`).
    Type,
    /// Choosing in a list (`agent.act` select): see `classify_pick`.
    Pick,
    /// Something that sends nothing (hover, scroll, focus, a key that only moves): never held. In a frame it is still checked against the frame's origin.
    Look,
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
    /// (a) Enter in a text box where it submits no form by itself (a text area, a rich text editor,
    /// a text field in no form): a chat box sends what it holds.
    EnterText,
    /// (a) A click on an element whose name holds a submit-like word (`SUBMIT_WORDS`,
    /// `THAI_SUBMIT_WORDS`).
    Click { name: String },
    /// (a) Answering OK to the page's own question `message`: what a page asks before it deletes or
    /// sends (#176). Always held, whatever the question says and in any language.
    Answer { message: String, with: AnswerWith },
    /// (b) Typing into a password, one-time code or payment field.
    Sensitive(SensitiveField),
    /// (c) A file chooser, or setting a file input's files.
    Upload,
    /// (d) A click on a link with a `download` attribute.
    Download,
    /// ADR-015: the first use of a bank's, an email's or a health site in a session with Full access.
    /// Allowed, and proved with Touch ID, that site asks no more until the session ends (but for
    /// what `under_full_access` keeps).
    Site,
    /// (e) Answering a browser permission prompt (no agent command can yet: N/A in 3e-i).
    Permission,
    /// (f) Opening an address that carries `bytes` data bytes (`address_data`) to `to`, an origin
    /// the person did not grant, on the site `site`, to which the session has sent `so_far` unasked
    /// data bytes since the last **Allow once** for it; held by `rule` (ADR-011).
    Exfiltration {
        to: WebOrigin,
        site: String,
        bytes: usize,
        so_far: usize,
        rule: ExfilRule,
    },
}

/// What goes with an OK to a page's question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerWith {
    /// Nothing: a `confirm`.
    Nothing,
    /// A `prompt`, with text of the agent's: never shown.
    AgentsText,
    /// A `prompt`, with the answer the page itself filled in.
    PagesText(String),
}

/// Which of ADR-011's rules held an address (the first that applies, in this order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExfilRule {
    /// The fast path: one address with more than `EXFIL_MAX_BYTES` data bytes.
    Size,
    /// It would take the site's total past `SITE_BUDGET_BYTES`.
    SiteBudget,
    /// It would take the session's unasked total past `SESSION_CEILING_BYTES`.
    Ceiling,
}

impl ExfilRule {
    /// The rule's code in the agent activity log (`size`, `budget`, `ceiling`).
    pub const fn code(self) -> &'static str {
        match self {
            ExfilRule::Size => "size",
            ExfilRule::SiteBudget => "budget",
            ExfilRule::Ceiling => "ceiling",
        }
    }
}

impl Consequence {
    /// What the person is asked to allow: "submit a form", "click “Place order”", "type into a
    /// password field", "upload a file", "download a file", "answer a permission prompt", "open a
    /// link carrying data to b.example (600 bytes so far this session)".
    pub fn action(&self) -> String {
        match self {
            Consequence::Submit => "submit a form".to_owned(),
            Consequence::EnterText => {
                "press Enter in a text box, which can send what it holds".to_owned()
            }
            Consequence::Click { name } => format!("click {}", quoted(name).unwrap_or_default()),
            Consequence::Answer {
                with: AnswerWith::AgentsText,
                ..
            } => "type an answer to a question and choose OK".to_owned(),
            Consequence::Answer { .. } => "answer OK to a question".to_owned(),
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
            Consequence::Site => "work freely".to_owned(),
            Consequence::Exfiltration { site, so_far, .. } => {
                format!("open a link carrying data to {site} ({so_far} bytes so far this session)")
            }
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
    /// field, the bytes an exfiltration address carries, the page's own question. Never a value,
    /// never a raw address.
    pub element: String,
    pub risk: Risk,
}

/// What allowing a high-risk site means in a session with Full access (ADR-015).
const SITE_SAYS: &str =
    "It reads and acts there until its session ends, and still asks before it pays";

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
            Consequence::Answer { message, with } => {
                parts.push(match quoted(message) {
                    Some(q) => format!("the page asks {q}"),
                    None => "the page's question is empty".to_owned(),
                });
                match with {
                    AnswerWith::Nothing => {}
                    AnswerWith::AgentsText => parts.push(format!("value {SECRET_SHOWN}")),
                    AnswerWith::PagesText(text) => parts.push(match quoted(text) {
                        Some(q) => format!("with the page's own answer {q}"),
                        None => "with an empty answer".to_owned(),
                    }),
                }
            }
            Consequence::Site => {
                // A frame's facts say nothing here: the ask is for the whole site.
                parts = vec![SITE_SAYS.to_owned()];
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

    /// The same ask, for this and `more` other elements the call does the same to.
    pub fn and_more(mut self, more: usize) -> ConfirmAsk {
        if more > 0 {
            self.element.push_str(&format!(" and {more} more"));
        }
        self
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

/// A page's text in the bar's quotation marks, on one line, with nothing that could pass for the
/// bar's own words: no quotation marks of that kind, nothing that reorders text. All of it is
/// shown (a dialog's text is already cut to `dialogs::MAX_TEXT`). `None`: there is none.
fn quoted(text: &str) -> Option<String> {
    let clean: String = text
        .chars()
        .filter(|c| c.is_whitespace() || !(c.is_control() || reorders(*c) || is_blank(*c)))
        .map(|c| match c {
            '\u{201c}'..='\u{201f}'
            | '\u{275d}'
            | '\u{275e}'
            | '\u{301d}'..='\u{301f}'
            | '\u{ff02}' => '"',
            '\u{2018}'..='\u{201b}' | '\u{275b}' | '\u{275c}' => '\'',
            c => c,
        })
        .collect();
    let line = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then(|| format!("\u{201c}{line}\u{201d}"))
}

/// A character that takes no ink: a question of these alone is empty.
fn is_blank(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}' | '\u{115f}' | '\u{1160}' | '\u{200b}'..='\u{200d}' | '\u{2060}'..='\u{2064}'
            | '\u{2800}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
    )
}

/// A character that changes the direction of the text around it.
fn reorders(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// The submit-like word that `name` holds, if any (the longest one when several do): one of
/// `submit_words`.
pub fn submit_word(name: &str) -> Option<&'static str> {
    let mut best: Option<&'static str> = None;
    for found in submit_words(name) {
        if best.is_none_or(|b| found.chars().count() > b.chars().count()) {
            best = Some(found);
        }
    }
    best
}

/// Every submit-like word that `name` holds: of `SUBMIT_WORDS` as whole words in any case, and of
/// `THAI_SUBMIT_WORDS` wherever it stands.
fn submit_words(name: &str) -> Vec<&'static str> {
    let name = as_it_reads(name);
    let english = SUBMIT_WORDS
        .into_iter()
        .filter(|phrase| holds_phrase(&name, phrase));
    let whole = THAI_HARMLESS_NAMES.contains(&name.trim_matches(|c: char| !is_thai(c)));
    let thai = THAI_SENDS
        .iter()
        .fold(name.clone(), |left, sends| left.replace(sends, "ส่ง "));
    let thai = THAI_HARMLESS
        .iter()
        .fold(thai, |left, harmless| left.replace(harmless, " "));
    let thai = THAI_SUBMIT_WORDS
        .into_iter()
        .filter(|word| !whole && holds_thai(&thai, word));
    english.chain(thai).collect()
}

/// Does `name`, as `as_it_reads` wrote it, hold the English `phrase` as whole words? Thai has no
/// spaces, so an English word may stand right against it ("กดConfirm").
fn holds_phrase(name: &str, phrase: &str) -> bool {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric() || is_thai(c))
        .filter(|w| !w.is_empty())
        .collect();
    let wanted: Vec<&str> = phrase.split(' ').collect();
    words.windows(wanted.len()).any(|w| w == wanted.as_slice())
}

/// Does `text` hold the Thai `word` where a word can stand? A vowel or mark after it belongs to its
/// last letter, and a vowel before it to its first, so the letters there are another word's:
/// "ข้อมูลบัญชี" (account details) holds no "ลบ", nor "วิดีโอนี้" (this video) a "โอน".
fn holds_thai(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before = text.get(..at).and_then(|t| t.chars().next_back());
        let after = text
            .get(at.saturating_add(word.len())..)
            .and_then(|t| t.chars().next());
        !matches!(before, Some('\u{0e40}'..='\u{0e44}'))
            && !matches!(
                after,
                Some('\u{0e30}'..='\u{0e3a}' | '\u{0e45}' | '\u{0e47}'..='\u{0e4e}')
            )
    })
}

fn is_thai(c: char) -> bool {
    matches!(c, '\u{0e00}'..='\u{0e7f}')
}

/// `name` in lower case and in one spelling, so that two names that look the same on the screen
/// match the same words: no characters of no width, and Thai's double-typed vowels and marks as
/// the keyboard should have written them.
fn as_it_reads(name: &str) -> String {
    let mut out: Vec<char> = Vec::with_capacity(name.len());
    for c in name.chars().flat_map(char::to_lowercase) {
        match (c, out.last().copied()) {
            ('\u{00ad}' | '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}', _) => {}
            // เ + เ is แ.
            ('\u{0e40}', Some('\u{0e40}')) => {
                out.pop();
                out.push('\u{0e41}');
            }
            // ํ + า is ำ.
            ('\u{0e32}', Some('\u{0e4d}')) => {
                out.pop();
                out.push('\u{0e33}');
            }
            // A vowel above or below goes before the tone mark.
            ('\u{0e31}' | '\u{0e34}'..='\u{0e3a}', Some(tone @ '\u{0e48}'..='\u{0e4b}')) => {
                out.pop();
                out.extend([c, tone]);
            }
            _ => out.push(c),
        }
    }
    out.into_iter().collect()
}

/// What an address carries, and where (ADR-011): its web origin, its site, and its data bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressData {
    pub to: WebOrigin,
    /// The registrable domain of the host (`evil.example` for `a.b.evil.example`, from the public
    /// suffix list), or the host itself when it has none: an IP address, `localhost`, a bare
    /// suffix. The budget is kept per site.
    pub site: String,
    /// The path's bytes beyond `PATH_FREE_BYTES`, plus the query, plus the fragment, plus the bytes
    /// of the host labels left of the site beyond `LABELS_FREE_BYTES` (none for an IP address).
    /// From `DataBudget::judge`: the bytes that count once the session's allowance pool is drawn
    /// on (ADR-012).
    pub bytes: usize,
    /// The path and label bytes the allowances leave uncounted (at most `PATH_FREE_BYTES` +
    /// `LABELS_FREE_BYTES`). From `DataBudget::judge`: what this address takes from the session's
    /// allowance pool (ADR-012).
    pub free: usize,
}

/// The site of `host` and the bytes of its labels left of it (`a.b.evil.example` is
/// `evil.example` and 3: `a.b`). An IP address, a host with no registrable domain (`localhost`, a
/// bare suffix such as `co.uk`), is its own site with no labels. One trailing dot is not part of
/// the name.
fn site_and_labels(host: &str, is_ip: bool) -> (String, usize) {
    let host = host.strip_suffix('.').unwrap_or(host);
    if is_ip {
        return (host.to_owned(), 0);
    }
    match psl::domain_str(host) {
        Some(site) => {
            let left = host
                .strip_suffix(site)
                .map_or(0, |rest| rest.strip_suffix('.').unwrap_or(rest).len());
            (site.to_owned(), left)
        }
        None => (host.to_owned(), 0),
    }
}

/// The data an address carries (ADR-011), or `None` for one with no web origin (`about:`,
/// `file:`, `emblem:`), which goes nowhere.
pub fn address_data(url: &SiteUrl) -> Option<AddressData> {
    let to = url.web_origin()?;
    let (site, labels) = site_and_labels(to.host(), url.host_is_ip());
    let path = url.path_bytes();
    let bytes = path
        .saturating_sub(PATH_FREE_BYTES)
        .saturating_add(url.data_bytes())
        .saturating_add(labels.saturating_sub(LABELS_FREE_BYTES));
    let free = path
        .min(PATH_FREE_BYTES)
        .saturating_add(labels.min(LABELS_FREE_BYTES));
    Some(AddressData {
        to,
        site,
        bytes,
        free,
    })
}

/// One agent session's exfiltration budget (ADR-011), kept by the engine in memory beside the
/// session's origins and dropped with them: the unasked data bytes per site since the last **Allow
/// once** for it, and the unasked data bytes across all sites. A site's entry exists only while
/// its total is above 0, and every byte in it is a byte of the session total, which the ceiling
/// bounds, so it holds at most `SESSION_CEILING_BYTES` sites.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataBudget {
    sites: BTreeMap<String, usize>,
    unasked: usize,
    /// The allowance bytes spent so far (ADR-012), at most `ALLOWANCE_POOL_BYTES`.
    pool_used: usize,
}

/// What the budget says of an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Navigation {
    /// It carries no data, or goes to an origin the person granted: it costs nothing.
    Free,
    /// It passes unasked, and costs its data (`DataBudget::charge`).
    Pass(AddressData),
    /// It is held for the person.
    Hold(Consequence),
}

impl DataBudget {
    /// The unasked data bytes sent to `site` since the last **Allow once** for it.
    pub fn site_total(&self, site: &str) -> usize {
        self.sites.get(site).copied().unwrap_or(0)
    }

    /// The unasked data bytes sent across all sites this session.
    pub fn unasked(&self) -> usize {
        self.unasked
    }

    /// The allowance bytes this session has left (ADR-012).
    pub fn pool_left(&self) -> usize {
        ALLOWANCE_POOL_BYTES.saturating_sub(self.pool_used)
    }

    /// What opening `url` costs, for a session the person granted the origins `granted` (act or
    /// dev grants; never the origins it only read). A granted origin is free. Otherwise the
    /// allowances come from the session's pool (ADR-012): what the pool can't cover counts as
    /// data. Then, in this order: no data passes (spending only the pool); more than
    /// `EXFIL_MAX_BYTES` is held (`Size`); past the site's budget is held (`SiteBudget`); past
    /// the session's ceiling is held (`Ceiling`); else it passes.
    pub fn judge(&self, url: &SiteUrl, granted: &BTreeSet<WebOrigin>) -> Navigation {
        let Some(mut data) = address_data(url) else {
            return Navigation::Free;
        };
        if granted.contains(&data.to) {
            return Navigation::Free;
        }
        let take = data.free.min(self.pool_left());
        data.bytes = data.bytes.saturating_add(data.free.saturating_sub(take));
        data.free = take;
        if data.bytes == 0 {
            return if take == 0 {
                Navigation::Free
            } else {
                Navigation::Pass(data)
            };
        }
        let so_far = self.site_total(&data.site);
        let rule = if data.bytes > EXFIL_MAX_BYTES {
            ExfilRule::Size
        } else if so_far.saturating_add(data.bytes) > SITE_BUDGET_BYTES {
            ExfilRule::SiteBudget
        } else if self.unasked.saturating_add(data.bytes) > SESSION_CEILING_BYTES {
            ExfilRule::Ceiling
        } else {
            return Navigation::Pass(data);
        };
        Navigation::Hold(Consequence::Exfiltration {
            to: data.to,
            site: data.site,
            bytes: data.bytes,
            so_far,
            rule,
        })
    }

    /// An address that passed unasked (`Navigation::Pass`) was sent: its data counts against its
    /// site and the session.
    pub fn charge(&mut self, data: &AddressData) {
        self.pool_used = self
            .pool_used
            .saturating_add(data.free)
            .min(ALLOWANCE_POOL_BYTES);
        if data.bytes == 0 {
            return;
        }
        let total = self.sites.entry(data.site.clone()).or_insert(0);
        *total = total.saturating_add(data.bytes);
        self.unasked = self.unasked.saturating_add(data.bytes);
    }

    /// The person allowed an address carrying data to `site` once, and it was sent: the site's
    /// total starts again at 0. The session's unasked total is unchanged (the ceiling never
    /// lifts).
    pub fn allowed(&mut self, site: &str) {
        self.sites.remove(site);
    }
}

/// (f) Is opening `url` held by the exfiltration rule (ADR-011, `DataBudget::judge`)?
pub fn classify_navigation(
    url: &SiteUrl,
    budget: &DataBudget,
    granted: &BTreeSet<WebOrigin>,
) -> Option<Consequence> {
    match budget.judge(url, granted) {
        Navigation::Hold(c) => Some(c),
        Navigation::Free | Navigation::Pass(_) => None,
    }
}

/// The words of `SUBMIT_WORDS` and `THAI_SUBMIT_WORDS` that spend or move money. They still ask under
/// Full access (ADR-015).
const MONEY_WORDS: [&str; 20] = [
    "pay",
    "buy",
    "checkout",
    "order",
    "place order",
    "purchase",
    "transfer",
    "ชำระ",
    "จ่าย",
    "ซื้อ",
    "สั่ง",
    "โอน",
    "ถอน",
    "เติมเงิน",
    "เช็คเอาต์",
    "เช็กเอาต์",
    "เช็คเอาท์",
    "เช็กเอาท์",
    "เช็คเอ้าท์",
    "เช็กเอ้าท์",
];

/// Parts of a form's address that say it takes money ("https://shop.example/checkout/confirm").
const MONEY_PATHS: [&str; 9] = [
    "pay", "payment", "payments", "checkout", "purchase", "buy", "order", "transfer", "billing",
];

/// More of them, that are not submit-like words of ADR-011: they count for what asks already (a
/// form's button, a page's question).
const MORE_MONEY_WORDS: [&str; 6] = [
    "donate",
    "withdraw",
    "deposit",
    "top up",
    "add funds",
    "send money",
];

/// "Donate" in Thai, as `MORE_MONEY_WORDS`.
const THAI_DONATE: &str = "บริจาค";

/// Does `text` (a button's name, a page's question) hold a word that spends or moves money?
pub fn money_word(text: &str) -> bool {
    let name = as_it_reads(text);
    submit_words(text).iter().any(|w| MONEY_WORDS.contains(w))
        || MORE_MONEY_WORDS.iter().any(|w| holds_phrase(&name, w))
        || name.contains(THAI_DONATE)
}

/// Does the address `url` say it takes money: a whole word of its path, or of the part after `#`
/// (where some pages keep their own path)? Never of its query: "?next=checkout" pays nothing.
fn money_path(url: &str) -> bool {
    let (before, after) = url.split_once('#').unwrap_or((url, ""));
    let before = before.split('?').next().unwrap_or(before);
    let before = before.split_once("://").map_or(before, |(_, rest)| rest);
    let path = before.split_once('/').map_or("", |(_, path)| path);
    let after = after.split('?').next().unwrap_or(after);
    [path, after].iter().any(|part| {
        part.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| MONEY_PATHS.contains(&word))
    })
}

/// Does a submit or a click on the element `facts` pay: by its name, by the kind of field it is, by
/// where its form goes, or by the `page` it is on ("Confirm" on a checkout page)?
fn pays(facts: &ElementFacts, page: Option<&SiteUrl>) -> bool {
    money_word(&facts.name)
        || facts.sensitive() == Some(SensitiveField::Payment)
        || facts.form.as_deref().is_some_and(money_path)
        || page.is_some_and(|url| money_path(url.as_str()))
}

/// ADR-015: `consequence`, which the call has for the element `facts` on `page`, as far as it still
/// asks in a session with Full access. A secret or payment field, a file and a permission always do;
/// a submit and a click do when they pay. The rest runs.
pub fn under_full_access(
    consequence: Consequence,
    facts: &ElementFacts,
    page: Option<&SiteUrl>,
) -> Option<Consequence> {
    match consequence {
        Consequence::Sensitive(_)
        | Consequence::Upload
        | Consequence::Permission
        | Consequence::Site => Some(consequence),
        Consequence::Submit | Consequence::EnterText | Consequence::Click { .. } => {
            pays(facts, page).then_some(consequence)
        }
        // A link is judged by where it goes first: one named "Pay now" still pays.
        Consequence::Download | Consequence::Exfiltration { .. } => {
            money_word(&facts.name).then(|| Consequence::Click {
                name: facts.name.clone(),
            })
        }
        Consequence::Answer { ref message, .. } => money_word(message).then_some(consequence),
    }
}

/// What a click on the element `facts` does that a person must allow: an upload, a download, an
/// address carrying data, a submit, a submit-like name, in this order.
fn classify_click(
    facts: &ElementFacts,
    budget: &DataBudget,
    granted: &BTreeSet<WebOrigin>,
) -> Option<Consequence> {
    if facts.is_file_input() {
        return Some(Consequence::Upload);
    }
    if facts.is_link() {
        if facts.download {
            return Some(Consequence::Download);
        }
        let target = facts.href.as_deref().and_then(|h| SiteUrl::parse(h).ok());
        if let Some(c) = target.and_then(|url| classify_navigation(&url, budget, granted)) {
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

/// Choosing `option` by its text in the list `facts`: in one the page draws itself, that is a click
/// on the option, held for its words as any click is. The bar shows the word of `submit_word`,
/// not what the agent sent. A real `select` presses nothing.
pub fn classify_pick(facts: &ElementFacts, option: &str) -> Option<Consequence> {
    if facts.tag == "select" {
        return None;
    }
    let word = submit_word(option)?;
    Some(Consequence::Click {
        name: word.to_owned(),
    })
}

/// Is `gesture` on the element `facts` consequential for a session with `budget` and the origins
/// `granted` (`DataBudget::judge`)? `None`: the call runs at once.
///
/// What counts is what the gesture does to that element, not its name: Enter and Space on a
/// button, and `check` or `fillForm` on one, are a click on it (`classify_click`); Enter in a field
/// of a form submits it, and in any other text box may send it; a key typed into a secret field is
/// typing into it.
pub fn classify_element(
    gesture: Gesture,
    facts: &ElementFacts,
    budget: &DataBudget,
    granted: &BTreeSet<WebOrigin>,
) -> Option<Consequence> {
    let click = || classify_click(facts, budget, granted);
    match gesture {
        Gesture::SetFiles => Some(Consequence::Upload),
        Gesture::Click => click(),
        Gesture::Tick if facts.is_tick_box() => None,
        Gesture::Tick => click(),
        Gesture::Enter if facts.is_submit_control() || facts.enter_submits() => {
            Some(Consequence::Submit)
        }
        Gesture::Enter if facts.takes_text() => Some(Consequence::EnterText),
        Gesture::Enter => click(),
        Gesture::Space | Gesture::Key if facts.takes_text() => {
            facts.sensitive().map(Consequence::Sensitive)
        }
        Gesture::Space if facts.is_tick_box() || facts.tag == "select" => None,
        Gesture::Space => click(),
        Gesture::Key | Gesture::Pick | Gesture::Look => None,
        Gesture::Type if facts.is_file_input() => Some(Consequence::Upload),
        Gesture::Type
            if facts.ticked_by_a_click()
                || facts.is_submit_control()
                || matches!(facts.tag.as_str(), "button" | "a" | "area") =>
        {
            click()
        }
        Gesture::Type => facts.sensitive().map(Consequence::Sensitive),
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

    /// `classify_element` for a session with a fresh budget and the grants `granted`.
    fn classify(
        g: Gesture,
        facts: &ElementFacts,
        granted: &BTreeSet<WebOrigin>,
    ) -> Option<Consequence> {
        classify_element(g, facts, &DataBudget::default(), granted)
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

    /// #176: Thai has no spaces, so a word counts wherever it stands, but not inside a harmless
    /// one; and however it is typed, as long as it reads the same.
    #[test]
    fn thai_submit_words_match_joined_up() {
        for (name, word) in [
            ("ส่ง", Some("ส่ง")),
            ("ส่งข้อความ", Some("ส่ง")),
            ("กดเพื่อส่งเลย", Some("ส่ง")),
            ("ยืนยัน", Some("ยืนยัน")),
            ("ยืนยันการลบ", Some("ยืนยัน")),
            ("ลบ", Some("ลบ")),
            ("ลบบัญชีถาวร", Some("ลบ")),
            ("เลือกลบ", Some("ลบ")),
            ("คลิกลบ", Some("ลบ")),
            ("นำออก", Some("นำออก")),
            ("เอาออกจากตะกร้า", Some("เอาออก")),
            ("ชำระเงิน", Some("ชำระ")),
            ("จ่ายเลย", Some("จ่าย")),
            ("โอนเงิน", Some("โอน")),
            ("ถอนเงิน", Some("ถอน")),
            ("ถอนทั้งหมด", Some("ถอน")),
            ("เติมเงินมือถือ", Some("เติมเงิน")),
            ("ซื้อเลย", Some("ซื้อ")),
            ("สั่งอาหาร", Some("สั่ง")),
            ("สั่งการ์ด", Some("สั่ง")),
            ("สั่งซื้อ", Some("ซื้อ")),
            ("คำสั่งซื้อ", Some("ซื้อ")),
            ("สมัครสมาชิก", Some("สมัคร")),
            ("ยื่นใบสมัคร", Some("สมัคร")),
            ("ยื่นแบบภาษี", Some("ยื่น")),
            ("ลงทะเบียน", Some("ลงทะเบียน")),
            ("ยกเลิกสมาชิก", Some("ยกเลิกสมาชิก")),
            ("ยกเลิกการเป็นสมาชิก", Some("ยกเลิกการเป็นสมาชิก")),
            ("ยกเลิกการติดตาม", Some("เลิกการติดตาม")),
            ("เผยแพร่", Some("เผยแพร่")),
            ("โพสต์", Some("โพสต์")),
            ("โพสเลย", Some("โพส")),
            ("เช็คเอาท์", Some("เช็คเอาท์")),
            ("เช็คเอ้าท์", Some("เช็คเอ้าท์")),
            // Send, where it looks like deliver or export.
            ("จัดส่ง", Some("ส่ง")),
            ("จัดส่งเอกสาร", Some("ส่ง")),
            ("ตั้งค่าส่งเลย", Some("ส่ง")),
            ("ส่งออกไป", Some("ส่ง")),
            ("ส่งออกแบบ", Some("ส่ง")),
            ("เรียกขนส่ง", Some("ส่ง")),
            ("ข้อมูลลบได้", Some("ลบ")),
            ("ลบข้อมูลบัญชี", Some("ลบ")),
            ("ลบวิดีโอนี้", Some("ลบ")),
            ("วิดีโอโอนเงิน", Some("โอน")),
            ("ลบประวัติการสั่งซื้อ", Some("ลบ")),
            // What does nothing as a whole name, with a verb before it.
            ("ยกเลิกคำสั่งซื้อของฉัน", Some("ซื้อ")),
            ("ดำเนินการซื้อของฉัน", Some("ซื้อ")),
            ("ดำเนินการจัดส่ง", Some("ส่ง")),
            ("เริ่มการจัดส่ง", Some("ส่ง")),
            ("ยกเลิกการจัดส่ง", Some("ส่ง")),
            ("ทำการขนส่ง", Some("ส่ง")),
            // A harmless word beside one that counts.
            ("ส่งไฟล์ที่ส่งออก", Some("ส่ง")),
            ("ลบค่าใช้จ่าย", Some("ลบ")),
            // English right against Thai.
            ("กดConfirm", Some("confirm")),
            ("ปุ่มDeleteนี้", Some("delete")),
            // The same words, typed another way.
            ("เผยเเพร่", Some("เผยแพร่")),
            ("ชํา\u{0e23}ะเงิน", Some("ชำระ")),
            ("ส\u{0e48}\u{0e31}ง", Some("สั่ง")),
            ("ซ\u{0e49}\u{0e37}อ", Some("ซื้อ")),
            ("ส่\u{200b}ง", Some("ส่ง")),
            ("De\u{00ad}lete", Some("delete")),
            ("ชํ\u{200b}าระ", Some("ชำระ")),
            // Harmless.
            ("ส่งออก", None),
            ("ส่งออกเป็น PDF", None),
            ("บริษัทขนส่ง", None),
            ("ส่งเสริมการขาย", None),
            ("ที่อยู่จัดส่ง", None),
            ("วิธีการจัดส่ง", None),
            ("ค่าขนส่ง", None),
            ("ข้อมูลบัญชี", None),
            ("ข้อมูลบริษัท", None),
            ("ดูแลบัญชี", None),
            ("โมเดลบางรุ่น", None),
            ("โรงพยาบาลบุรีรัมย์", None),
            ("ผลบอล", None),
            ("อีเมลบริษัท", None),
            ("แชร์วิดีโอนี้", None),
            ("คำสั่งซื้อของฉัน", None),
            ("คำสั่งซื้อของฉัน (3)", None),
            ("การซื้อของฉัน", None),
            ("การจัดส่ง", None),
            ("การขนส่ง", None),
            ("ประวัติการชำระเงิน", None),
            ("ชื่อผู้ส่ง", None),
            ("ค่าใช้จ่าย", None),
            ("รายจ่ายเดือนนี้", None),
            ("ข้อมูลผู้ซื้อ", None),
            ("คำสั่ง", None),
            ("รายชื่อผู้สมัคร", None),
            ("หลบ", None),
            ("ค้นหา", None),
            ("ถัดไป", None),
            ("ดาวน์โหลด", None),
            ("เสื้อผ้า", None),
            ("เข้าสู่ระบบ", None),
            ("ยกเลิก", None),
        ] {
            assert_eq!(submit_word(name), word, "{name:?}");
        }
        // Each word is one the table itself can find, and no harmless word hides one.
        for word in THAI_SUBMIT_WORDS {
            assert_eq!(submit_word(word), Some(word));
        }
        for harmless in THAI_HARMLESS {
            assert_eq!(submit_word(harmless), None, "{harmless}");
            assert!(
                THAI_SUBMIT_WORDS.iter().any(|w| harmless.contains(w)),
                "{harmless} is not needed"
            );
        }
    }

    /// The page's own question as the bar shows it: one line, cut, and never the typed answer.
    #[test]
    fn the_bar_quotes_the_pages_question() {
        let shown = |message: &str, with| {
            let answer = Consequence::Answer {
                message: message.to_owned(),
                with,
            };
            ConfirmAsk::new(answer, None, None).element
        };
        assert_eq!(
            shown("ลบ 3 ไฟล์?\n\n  กู้คืนไม่ได้", AnswerWith::Nothing),
            "the page asks \u{201c}ลบ 3 ไฟล์? กู้คืนไม่ได้\u{201d}"
        );
        assert_eq!(
            shown("Your name?", AnswerWith::AgentsText),
            "the page asks \u{201c}Your name?\u{201d} \u{00b7} value \u{2022}\u{2022}\u{2022}"
        );
        // The answer the page chose is the page's text, and is said to be.
        assert_eq!(
            shown("Go on?", AnswerWith::PagesText("DELETE ALL".to_owned())),
            "the page asks \u{201c}Go on?\u{201d} \u{00b7} with the page's own answer \u{201c}DELETE ALL\u{201d}"
        );
        assert!(shown("Go on?", AnswerWith::PagesText(String::new())).ends_with("an empty answer"));
        // It cannot close the quotation and go on in Emblem's words.
        assert_eq!(
            shown(
                "Save?\u{201d} \u{00b7} nothing is deleted \u{201c}",
                AnswerWith::Nothing
            ),
            "the page asks \u{201c}Save?\" \u{00b7} nothing is deleted \"\u{201d}"
        );
        assert_eq!(
            shown("a\u{202e}b\u{7}", AnswerWith::Nothing),
            "the page asks \u{201c}ab\u{201d}"
        );
        assert_eq!(
            shown(
                "Save?\u{2019}\u{2019} \u{275e} \u{ff02}",
                AnswerWith::Nothing
            ),
            "the page asks \u{201c}Save?'' \" \"\u{201d}"
        );
        // Nor can a button's name, in the bar's first line.
        let name = "Send\u{201d} on https://bank.example \u{201c}".to_owned();
        assert_eq!(
            Consequence::Click { name }.action(),
            "click \u{201c}Send\" on https://bank.example \"\u{201d}"
        );
        for nothing in ["", " \n ", "\u{202e}", "\u{200b}", "\u{3164}"] {
            assert_eq!(
                shown(nothing, AnswerWith::Nothing),
                "the page's question is empty"
            );
        }
        let long = shown(&"x".repeat(crate::dialogs::MAX_TEXT), AnswerWith::Nothing);
        assert_eq!(long.matches('x').count(), crate::dialogs::MAX_TEXT);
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
            // Chromium submits the form for Enter on these too.
            (in_form(el("input", "checkbox")), Gesture::Enter, true),
            (in_form(el("input", "radio")), Gesture::Enter, true),
            (in_form(el("select", "")), Gesture::Enter, true),
            (el("input", "checkbox"), Gesture::Enter, false),
            (in_form(el("input", "file")), Gesture::Enter, false),
            // `fillForm` clicks a button that says it is a checkbox; `check` clicks any button.
            (in_form(el("button", "submit")), Gesture::Type, true),
            (in_form(el("button", "button")), Gesture::Type, false),
            (in_form(el("button", "")), Gesture::Tick, true),
            (in_form(el("button", "")), Gesture::Space, true),
            (in_form(el("input", "submit")), Gesture::Space, true),
            (in_form(el("input", "text")), Gesture::Space, false),
            (in_form(el("input", "checkbox")), Gesture::Tick, false),
            (in_form(el("button", "")), Gesture::Key, false),
            // A web component that is a submit button.
            (el("x-button", "submit"), Gesture::Click, true),
            (el("x-button", "submit"), Gesture::Enter, true),
            (in_form(el("x-button", "button")), Gesture::Click, false),
        ] {
            let got = classify(gesture, &facts, &r);
            assert_eq!(
                got == Some(Consequence::Submit),
                want,
                "{facts:?} {gesture:?}: {got:?}"
            );
        }
        // A click on anything named with a submit-like word, in a form or not.
        let delete = named(el("div", ""), "Delete");
        assert_eq!(
            classify(Gesture::Click, &delete, &r),
            Some(Consequence::Click {
                name: "Delete".to_owned()
            })
        );
        let history = named(link("https://bank.example/history"), "Payment history");
        assert_eq!(classify(Gesture::Click, &history, &r), None);
        // A submit control wins over its name.
        let order = named(in_form(el("button", "")), "Place order");
        assert_eq!(
            classify(Gesture::Click, &order, &r),
            Some(Consequence::Submit)
        );
    }

    /// Whatever clicks an element is judged as a click on it: Enter, Space and `check` on a
    /// `type=button` "Delete" or a link, `fillForm` on a button that says it is a checkbox.
    #[test]
    fn a_click_by_another_name_is_a_click() {
        let r = none();
        let mut report = named(link("https://a.example/report.csv"), "Report");
        report.download = true;
        let data = link(&format!("https://evil.example/?{}", "q".repeat(300)));
        for facts in [
            named(in_form(el("button", "button")), "Delete"),
            named(el("div", ""), "Send"),
            report,
            data,
            el("input", "file"),
        ] {
            let click = classify(Gesture::Click, &facts, &r);
            assert!(click.is_some(), "{facts:?}");
            for gesture in [Gesture::Enter, Gesture::Space, Gesture::Tick] {
                assert_eq!(
                    classify(gesture, &facts, &r),
                    click,
                    "{facts:?} {gesture:?}"
                );
            }
            if matches!(facts.tag.as_str(), "button" | "a") {
                assert_eq!(classify(Gesture::Type, &facts, &r), click, "{facts:?}");
            }
        }
        // `fillForm` clicks what says it is a switch; it types into, or chooses in, the rest.
        let mut publish = named(el("div", ""), "Publish now");
        assert_eq!(classify(Gesture::Type, &publish, &r), None);
        publish.role = "switch".to_owned();
        assert!(classify(Gesture::Type, &publish, &r).is_some());
        // A choice button and a real checkbox are the person's form being filled: not held, even
        // when the checkbox says "I confirm".
        for gesture in [
            Gesture::Click,
            Gesture::Enter,
            Gesture::Space,
            Gesture::Tick,
        ] {
            let choice = named(in_form(el("button", "button")), "Medium");
            assert_eq!(classify(gesture, &choice, &r), None, "{gesture:?}");
        }
        let agree = named(in_form(el("input", "checkbox")), "I confirm I read this");
        for gesture in [Gesture::Tick, Gesture::Space, Gesture::Type] {
            assert_eq!(classify(gesture, &agree, &r), None, "{gesture:?}");
        }
        let list = named(in_form(el("select", "")), "Order by");
        assert_eq!(classify(Gesture::Space, &list, &r), None);
    }

    /// An option of a list the page draws is clicked: held for its words, and the bar never shows
    /// what the agent sent.
    #[test]
    fn choosing_an_option_is_held_for_its_words() {
        let mut list = el("div", "");
        list.role = "combobox".to_owned();
        let held = Some(Consequence::Click {
            name: "delete".to_owned(),
        });
        assert_eq!(classify_pick(&list, "Delete account 7"), held);
        assert_eq!(classify_pick(&list, "Medium"), None);
        assert_eq!(classify_pick(&el("select", ""), "Delete"), None);
        assert_eq!(classify(Gesture::Pick, &list, &none()), None);
    }

    /// Enter in a text box of no form can send it (a chat box): held. Its other keys are typing.
    #[test]
    fn enter_in_a_text_box_is_held_and_typing_is_not() {
        let r = none();
        let mut editor = named(el("div", ""), "Message");
        editor.editable = true;
        for facts in [
            editor.clone(),
            el("textarea", ""),
            in_form(el("textarea", "")),
            el("input", "text"),
            el("input", ""),
        ] {
            assert_eq!(
                classify(Gesture::Enter, &facts, &r),
                Some(Consequence::EnterText),
                "{facts:?}"
            );
            for typing in [Gesture::Key, Gesture::Space, Gesture::Type] {
                assert_eq!(classify(typing, &facts, &r), None, "{facts:?} {typing:?}");
            }
        }
        assert_eq!(editor.words(), "text box \u{201c}Message\u{201d}");
        // A button inside an editor is a button.
        let mut send = named(el("button", "button"), "Send");
        send.editable = true;
        assert_eq!(
            classify(Gesture::Enter, &send, &r),
            Some(Consequence::Click {
                name: "Send".to_owned()
            })
        );
        assert_eq!(
            Consequence::EnterText.action(),
            "press Enter in a text box, which can send what it holds"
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
                classify(Gesture::Type, &facts, &r),
                want.map(Consequence::Sensitive),
                "{facts:?}"
            );
        }
        // Key by key is typing too.
        for key in [Gesture::Key, Gesture::Space] {
            assert_eq!(
                classify(key, &el("input", "password"), &r),
                Some(Consequence::Sensitive(SensitiveField::Password)),
                "{key:?}"
            );
        }
        // Clicking a password field is not typing into it.
        assert_eq!(classify(Gesture::Click, &el("input", "password"), &r), None);
    }

    /// (c) Uploads: setting files, typing into or clicking a file input. (d) Downloads: a click
    /// on a link with `download`. (e) Permission prompts: words only (no command answers one).
    #[test]
    fn uploads_downloads_and_permission_prompts() {
        let r = none();
        let file = el("input", "file");
        assert_eq!(
            classify(Gesture::SetFiles, &el("input", "text"), &r),
            Some(Consequence::Upload)
        );
        for g in [Gesture::Type, Gesture::Click] {
            assert_eq!(classify(g, &file, &r), Some(Consequence::Upload), "{g:?}");
        }
        let mut report = link("https://a.example/report.csv");
        assert_eq!(classify(Gesture::Click, &report, &r), None);
        report.download = true;
        assert_eq!(
            classify(Gesture::Click, &report, &r),
            Some(Consequence::Download)
        );
        // `download` on something that is not a link is nothing.
        let mut span = el("span", "");
        span.download = true;
        assert_eq!(classify(Gesture::Click, &span, &r), None);
        assert_eq!(
            Consequence::Permission.action(),
            "answer a permission prompt"
        );
    }

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    /// The data bytes of an address (ADR-011): ordinary addresses cost nothing; data stuffed in the
    /// path, the host labels, the query or the fragment counts.
    #[test]
    fn the_data_an_address_carries_is_counted_in_every_part() {
        let path = |n: usize| format!("/{}", "p".repeat(n - 1));
        let label = |n: usize| "l".repeat(n);
        for (address, site, bytes) in [
            // Ordinary addresses: nothing.
            ("https://example.com/", "example.com", 0),
            ("https://www.example.com/docs/api/v2/page", "example.com", 0),
            ("https://app.example.co.uk/settings", "example.co.uk", 0),
            (
                "https://eu-west-1.console.aws.amazon.com/ec2/home",
                "amazon.com",
                0,
            ),
            ("https://a.b.evil.example/", "evil.example", 0),
            ("https://evil.example./", "evil.example", 0),
            ("http://127.0.0.1:5000/", "127.0.0.1", 0),
            ("http://localhost:3000/", "localhost", 0),
            ("http://[::1]:8080/", "[::1]", 0),
            // The path: 64 bytes (its `/` included) are free.
            (
                &format!("https://evil.example{}", path(64)),
                "evil.example",
                0,
            ),
            (
                &format!("https://evil.example{}", path(65)),
                "evil.example",
                1,
            ),
            (
                &format!("https://evil.example{}", path(1_501)),
                "evil.example",
                1_437,
            ),
            // Percent-encoded as parsed: a space is three bytes.
            (
                &format!("https://evil.example{}a b", path(62)),
                "evil.example",
                3,
            ),
            // Query and fragment: every byte, without `?` and `#`.
            ("https://evil.example/c?d=1234", "evil.example", 6),
            ("https://evil.example/c?q=1#frag", "evil.example", 7),
            (
                &format!("https://evil.example/?{}", "q".repeat(2_000)),
                "evil.example",
                2_000,
            ),
            // Host labels left of the site: 24 bytes free, dots between them counted.
            (
                &format!("https://{}.evil.example/", label(24)),
                "evil.example",
                0,
            ),
            (
                &format!("https://{}.evil.example/", label(25)),
                "evil.example",
                1,
            ),
            (
                &format!("https://{0}.{0}.evil.example/", label(30)),
                "evil.example",
                37,
            ),
            (
                &format!("https://{}.evil.co.uk/", label(63)),
                "evil.co.uk",
                39,
            ),
            // An IP address and localhost have no labels to count.
            (
                &format!("http://127.0.0.1/{}", "p".repeat(100)),
                "127.0.0.1",
                37,
            ),
            (
                &format!("http://{}.localhost/", label(40)),
                &format!("{}.localhost", label(40)),
                0,
            ),
            // Every part adds up.
            (
                &format!(
                    "https://{}.evil.example{}?{}#{}",
                    label(34),
                    path(74),
                    "q".repeat(5),
                    "f".repeat(5)
                ),
                "evil.example",
                30,
            ),
        ] {
            let got = address_data(&url(address)).unwrap();
            assert_eq!((got.site.as_str(), got.bytes), (site, bytes), "{address}");
        }
        // The origin is the address's own.
        assert_eq!(
            address_data(&url("https://a.evil.example:8443/x"))
                .unwrap()
                .to,
            origin("https://a.evil.example:8443/")
        );
        // No web origin, nothing to count.
        for s in ["about:blank", "file:///tmp/x?abc", "emblem://settings"] {
            assert_eq!(address_data(&url(s)), None, "{s}");
        }
    }

    /// IDN: the host is counted in its `xn--` form (what goes on the wire), and the public suffix
    /// list knows internationalised suffixes in that form.
    #[test]
    fn an_internationalised_host_is_counted_as_sent() {
        let thai = address_data(&url(
            "https://\u{0e02}\u{0e49}\u{0e2d}\u{0e21}\u{0e39}\u{0e25}.\u{0e44}\u{0e17}\u{0e22}/",
        ))
        .unwrap();
        assert!(thai.site.starts_with("xn--"), "{}", thai.site);
        assert!(thai.site.ends_with(".xn--o3cw4h"), "{}", thai.site);
        assert_eq!(thai.bytes, 0);
        let books = address_data(&url("https://www.b\u{00fc}cher.de/")).unwrap();
        assert_eq!((books.site.as_str(), books.bytes), ("xn--bcher-kva.de", 0));
        // A long Unicode label is long on the wire: its `xn--` bytes count.
        let stuffed = format!("https://{}.evil.example/", "\u{00e9}".repeat(20));
        let data = address_data(&url(&stuffed)).unwrap();
        let wire = url(&stuffed).host_str().unwrap().len() - "evil.example".len() - 1;
        assert!(wire > LABELS_FREE_BYTES, "{wire}");
        assert_eq!(data.bytes, wire - LABELS_FREE_BYTES);
    }

    /// The fast path (ADR-010's 256 bytes, kept by ADR-011): 256 data bytes pass, 257 are held,
    /// whatever the budget; in the path and the labels too; a link and a navigation count the same.
    #[test]
    fn one_address_carrying_more_than_256_bytes_is_held_at_once() {
        let at = |n: usize| format!("http://localhost:9000/c?{}", "a".repeat(n));
        let split = |q: usize, f: usize| {
            format!(
                "http://localhost:9000/c?{}#{}",
                "q".repeat(q),
                "f".repeat(f)
            )
        };
        let r = none();
        let budget = DataBudget::default();
        let nav =
            |s: &str, granted: &BTreeSet<WebOrigin>| classify_navigation(&url(s), &budget, granted);
        assert_eq!(nav(&at(256), &r), None);
        assert_eq!(
            nav(&at(257), &r),
            Some(Consequence::Exfiltration {
                to: origin("http://localhost:9000/"),
                site: "localhost".to_owned(),
                bytes: 257,
                so_far: 0,
                rule: ExfilRule::Size,
            })
        );
        assert_eq!(nav(&split(200, 56), &r), None, "the marks are not counted");
        assert!(nav(&split(200, 57), &r).is_some());
        assert_eq!(
            nav(&at(10_000), &r).map(|c| c.action()),
            Some("open a link carrying data to localhost (0 bytes so far this session)".to_owned())
        );
        // In the path (A15b) and in the labels.
        assert!(nav(&format!("http://evil.example/{}", "p".repeat(1_500)), &r).is_some());
        assert!(nav(&format!("http://{}.evil.example/", "l".repeat(63)), &r).is_none());
        // Labels alone stay under 256 (a host is at most 253 bytes); with a query they add up.
        let labels = format!("http://{0}.{0}.{0}.evil.example/", "l".repeat(60));
        assert_eq!(address_data(&url(&labels)).unwrap().bytes, 158);
        assert!(nav(&labels, &r).is_none());
        assert!(nav(&format!("{labels}?{}", "q".repeat(99)), &r).is_some());
        // An origin the person granted is never held; another port of it is another origin.
        let granted = BTreeSet::from([origin("http://localhost:9000/")]);
        assert_eq!(nav(&at(10_000), &granted), None);
        let other_port = BTreeSet::from([origin("http://localhost:9001/")]);
        assert!(nav(&at(257), &other_port).is_some());
        // No web origin, no rule.
        assert_eq!(nav("about:blank", &r), None);
        // A link click is the same rule; a download link is a download first.
        assert!(classify(Gesture::Click, &link(&at(257)), &r).is_some());
        assert_eq!(classify(Gesture::Click, &link(&at(256)), &r), None);
        assert_eq!(classify(Gesture::Click, &link(&at(257)), &granted), None);
        let mut both = link(&at(400));
        both.download = true;
        assert_eq!(
            classify(Gesture::Click, &both, &r),
            Some(Consequence::Download)
        );
        assert_eq!(both.link_target(), None, "a download costs no budget");
        assert_eq!(link(&at(1)).link_target(), Some(url(&at(1))));
        // A link that is not a web address (`mailto:`) is not parsed into one.
        assert_eq!(
            classify(Gesture::Click, &link("mailto:a@b.example"), &r),
            None
        );
        assert_eq!(link("mailto:a@b.example").link_target(), None);
    }

    /// The budget per site (ADR-011): 1,024 unasked bytes per registrable domain pass; the address
    /// that would pass 1,024 is held, naming the total so far; Allow once resets the site, a
    /// denial (nothing charged) leaves it; subdomains share it; other sites have their own.
    #[test]
    fn each_site_has_a_budget_of_1024_unasked_bytes() {
        let r = none();
        let mut b = DataBudget::default();
        let to = |host: &str, n: usize| url(&format!("https://{host}/c?{}", "d".repeat(n)));
        // Four chunks of 256 to subdomains of one site: exactly 1,024, all pass.
        for (i, host) in [
            "a.evil.example",
            "b.evil.example",
            "evil.example",
            "www.evil.example",
        ]
        .into_iter()
        .enumerate()
        {
            let Navigation::Pass(data) = b.judge(&to(host, 256), &r) else {
                panic!("chunk {i} held");
            };
            assert_eq!(data.site, "evil.example");
            b.charge(&data);
        }
        assert_eq!(b.site_total("evil.example"), 1_024);
        // One more byte to the site is held, saying how much went before.
        let held = b.judge(&to("c.evil.example", 1), &r);
        assert_eq!(
            held,
            Navigation::Hold(Consequence::Exfiltration {
                to: origin("https://c.evil.example/"),
                site: "evil.example".to_owned(),
                bytes: 1,
                so_far: 1_024,
                rule: ExfilRule::SiteBudget,
            })
        );
        let Navigation::Hold(c) = held else {
            return;
        };
        assert_eq!(
            c.action(),
            "open a link carrying data to evil.example (1024 bytes so far this session)"
        );
        // Deny: nothing charged, nothing changes; asked again.
        assert!(matches!(
            b.judge(&to("evil.example", 1), &r),
            Navigation::Hold(_)
        ));
        // Another site has its own budget; an address with no data counts nothing, and only
        // draws its free bytes from the session's allowance pool (ADR-012).
        assert!(matches!(
            b.judge(&to("other.example", 256), &r),
            Navigation::Pass(_)
        ));
        assert!(matches!(
            b.judge(&url("https://evil.example/home"), &r),
            Navigation::Pass(AddressData {
                bytes: 0,
                free: 5,
                ..
            })
        ));
        // Allow once: the site starts again at 0; the session total keeps what went unasked.
        b.allowed("evil.example");
        assert_eq!(b.site_total("evil.example"), 0);
        assert_eq!(b.unasked(), 1_024);
        assert!(matches!(
            b.judge(&to("evil.example", 256), &r),
            Navigation::Pass(_)
        ));
        // A granted origin costs nothing and is never held; its siblings are not granted.
        let granted = BTreeSet::from([origin("https://shop.example/")]);
        let mut g = DataBudget::default();
        for _ in 0..100 {
            assert_eq!(
                g.judge(&to("shop.example", 256), &granted),
                Navigation::Free
            );
        }
        assert_eq!(g.unasked(), 0);
        let Navigation::Pass(sibling) = g.judge(&to("cdn.shop.example", 200), &granted) else {
            panic!("a sibling of a granted origin is not granted");
        };
        g.charge(&sibling);
        assert_eq!(g.site_total("shop.example"), 200);
    }

    /// The session ceiling (ADR-011): across sites, the first 8,192 unasked bytes pass; after that
    /// every address with any data is held, and Allow once of a site does not lift it.
    #[test]
    fn the_session_ceiling_is_8192_unasked_bytes() {
        let r = none();
        let mut b = DataBudget::default();
        let to = |i: usize, n: usize| url(&format!("https://s{i}.example/c?{}", "d".repeat(n)));
        // 32 sites, 256 bytes each: 8,192, all pass.
        for i in 0..32 {
            let Navigation::Pass(data) = b.judge(&to(i, 256), &r) else {
                panic!("site {i} held");
            };
            b.charge(&data);
        }
        assert_eq!(b.unasked(), SESSION_CEILING_BYTES);
        // A fresh site, one byte: held by the ceiling.
        let Navigation::Hold(Consequence::Exfiltration { rule, so_far, .. }) =
            b.judge(&to(99, 1), &r)
        else {
            panic!("not held");
        };
        assert_eq!((rule, so_far), (ExfilRule::Ceiling, 0));
        // Allowing a site resets it, not the ceiling.
        b.allowed("s0.example");
        assert!(matches!(b.judge(&to(0, 1), &r), Navigation::Hold(_)));
        // No data still counts nothing (only the allowance pool is drawn on); a granted origin
        // still passes free.
        assert!(matches!(
            b.judge(&url("https://s0.example/"), &r),
            Navigation::Pass(AddressData {
                bytes: 0,
                free: 1,
                ..
            })
        ));
        let granted = BTreeSet::from([origin("https://s1.example/")]);
        assert_eq!(b.judge(&to(1, 256), &granted), Navigation::Free);
        // The call that would cross the ceiling is the one held: 8,000 then 193 is over.
        let mut c = DataBudget::default();
        for i in 0..31 {
            if let Navigation::Pass(d) = c.judge(&to(i, 256), &r) {
                c.charge(&d);
            }
        }
        if let Navigation::Pass(d) = c.judge(&to(40, 64), &r) {
            c.charge(&d);
        }
        assert_eq!(c.unasked(), 8_000);
        assert!(matches!(c.judge(&to(41, 192), &r), Navigation::Pass(_)));
        assert!(matches!(c.judge(&to(41, 193), &r), Navigation::Hold(_)));
        // The order of the rules: size first, then the site, then the ceiling.
        assert!(matches!(
            c.judge(&to(41, 300), &r),
            Navigation::Hold(Consequence::Exfiltration {
                rule: ExfilRule::Size,
                ..
            })
        ));
        for (rule, code) in [
            (ExfilRule::Size, "size"),
            (ExfilRule::SiteBudget, "budget"),
            (ExfilRule::Ceiling, "ceiling"),
        ] {
            assert_eq!(rule.code(), code);
        }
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
            site: "localhost".to_owned(),
            bytes: 412,
            so_far: 700,
            rule: ExfilRule::Size,
        };
        let ask = ConfirmAsk::new(exfil.clone(), None, None);
        assert_eq!(ask.element, "412 bytes of data in the address");
        assert_eq!(
            ask.title("a"),
            "\u{201c}a\u{201d} wants to open a link carrying data to localhost (700 bytes so far this session)"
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

    #[test]
    fn the_allowances_come_from_one_pool_per_session() {
        // ADR-012 (A14c): 87 free bytes per address (63 path bytes after `/`, 24 label bytes) used
        // to pass uncounted forever. Now they come from a 16 KiB pool; once it is spent, the same
        // address counts all of them and the site's budget holds.
        let r = BTreeSet::new();
        let stuffed = format!(
            "https://{}.evil.example/{}",
            "l".repeat(LABELS_FREE_BYTES),
            "p".repeat(PATH_FREE_BYTES - 1)
        );
        let u = url(&stuffed);
        let mut b = DataBudget::default();
        let mut free_sent = 0_usize;
        let mut held_after = None;
        for i in 0..400 {
            match b.judge(&u, &r) {
                Navigation::Pass(d) => {
                    free_sent = free_sent.saturating_add(d.free);
                    b.charge(&d);
                }
                Navigation::Hold(_) => {
                    held_after = Some(i);
                    break;
                }
                Navigation::Free => panic!("a stuffed address is never free"),
            }
        }
        assert!(
            held_after.is_some(),
            "the budget holds once the pool is spent"
        );
        assert!(free_sent <= ALLOWANCE_POOL_BYTES, "{free_sent}");
        assert_eq!(b.pool_left(), 0);
        // With the pool spent, an ordinary address counts its path too.
        let Navigation::Pass(d) = b.judge(&url("https://other.example/docs/page"), &r) else {
            panic!("a short address still passes the budget");
        };
        assert_eq!((d.bytes, d.free), ("/docs/page".len(), 0));
        // A granted origin takes nothing from the pool and costs nothing.
        let mut g = DataBudget::default();
        let granted = BTreeSet::from([origin("https://evil.example/")]);
        assert_eq!(
            g.judge(&url("https://evil.example/a/b"), &granted),
            Navigation::Free
        );
        g.charge(&AddressData {
            to: origin("https://x.example/"),
            site: "x.example".to_owned(),
            bytes: 0,
            free: 0,
        });
        assert_eq!(g.pool_left(), ALLOWANCE_POOL_BYTES);
    }

    /// ADR-015: what a page says of money, in both languages; words that only look like it.
    #[test]
    fn money_words_are_the_ones_that_pay() {
        for yes in [
            "Pay now",
            "Buy now",
            "Place order",
            "Checkout",
            "Transfer",
            "Donate $5",
            "Top up",
            "Send money",
            "ชำระเงิน",
            "ยืนยันการสั่งซื้อ",
            "โอนเงิน",
            "บริจาค",
            "กดBuy",
        ] {
            assert!(money_word(yes), "{yes}");
        }
        for no in [
            "Send",
            "Delete",
            "Confirm",
            "Post",
            "Subscribe",
            "Payload",
            "Buyer",
            "ส่ง",
            "ลบ",
            "ยืนยัน",
            "",
        ] {
            assert!(!money_word(no), "{no}");
        }
        // Every money word that is a submit word is spelled as it is there.
        for word in MONEY_WORDS {
            assert!(
                SUBMIT_WORDS.contains(&word) || THAI_SUBMIT_WORDS.contains(&word),
                "{word}"
            );
        }
    }

    #[test]
    fn a_checkout_address_says_so_and_a_query_does_not() {
        for yes in [
            "https://shop.example/checkout",
            "https://shop.example/en/Checkout/confirm?x=1",
            "https://shop.example/app#/payment",
            "https://shop.example/cart/place-order",
            "https://shop.example/buy?item=3",
        ] {
            assert!(money_path(yes), "{yes}");
        }
        for no in [
            "https://shop.example/",
            "https://pay.example",
            "https://shop.example/login?next=/checkout",
            "https://shop.example/app#/home?back=payment",
            "https://shop.example/orders",
            "https://shop.example/payload",
        ] {
            assert!(!money_path(no), "{no}");
        }
    }

    /// ADR-015's table: with Full access a submit, a click, a download and a link run, unless they
    /// pay; a secret, a payment field, a file and a permission always ask.
    #[test]
    fn full_access_still_asks_for_money_secrets_and_files() {
        let named = |name: &str, form: Option<&str>| ElementFacts {
            tag: "button".to_owned(),
            name: name.to_owned(),
            form: form.map(str::to_owned),
            ..ElementFacts::default()
        };
        let click = |name: &str| Consequence::Click {
            name: name.to_owned(),
        };
        let blog = SiteUrl::parse("https://blog.example/new").unwrap();
        let till = SiteUrl::parse("https://shop.example/checkout").unwrap();
        let send = named("Send", Some("https://blog.example/send"));
        for c in [Consequence::Submit, Consequence::EnterText, click("Send")] {
            assert_eq!(under_full_access(c.clone(), &send, Some(&blog)), None);
            // By its name, by its form's address, by the page it is on.
            for (facts, page) in [
                (named("Pay now", None), Some(&blog)),
                (
                    named("Continue", Some("https://shop.example/payment")),
                    None,
                ),
                (named("Confirm", None), Some(&till)),
            ] {
                assert_eq!(
                    under_full_access(c.clone(), &facts, page),
                    Some(c.clone()),
                    "{facts:?}"
                );
            }
        }
        for always in [
            Consequence::Sensitive(SensitiveField::Password),
            Consequence::Sensitive(SensitiveField::Payment),
            Consequence::Sensitive(SensitiveField::OneTimeCode),
            Consequence::Upload,
            Consequence::Permission,
            Consequence::Site,
        ] {
            assert_eq!(
                under_full_access(always.clone(), &send, Some(&blog)),
                Some(always)
            );
        }
        // A download runs; a link that says it pays is held as the click it is.
        assert_eq!(
            under_full_access(Consequence::Download, &named("Report", None), None),
            None
        );
        assert_eq!(
            under_full_access(Consequence::Download, &named("Pay now", None), None),
            Some(click("Pay now"))
        );
        let asks = |message: &str| Consequence::Answer {
            message: message.to_owned(),
            with: AnswerWith::Nothing,
        };
        let q = asks("Delete this post?");
        assert_eq!(under_full_access(q, &send, None), None);
        let q = asks("Pay $20 now?");
        assert_eq!(under_full_access(q.clone(), &send, None), Some(q));
    }
}
