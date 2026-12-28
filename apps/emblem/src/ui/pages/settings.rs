//! The settings page (`emblem://settings`, ⌘,), generated from the blueprint's schema
//! (`Settings::fields()` and `Flags::fields()`, F11, R6): one row per field, under the headings
//! General, Tabs, Privacy, Search, Updates and Advanced, in one scroll, with a search over labels and
//! help.
//!
//! - The **Updates** heading also carries the updater's own lines (`updates_view`, plain functions of
//!   the engine's `UpdateRuntime`): the running version and build, where the updater is ("Up to
//!   date", "Version X is ready" with an Install button, "Downloading…", "Version X will be installed
//!   the next time you open Emblem", or a short failure), a "Check now" button, and, for a build with
//!   no update feed, "Updates are not set up in this build." Nothing in them is a word from the
//!   network but the signed feed's version and notes, shown as plain text. There is no "restart now":
//!   an update is installed the next time the person opens Emblem. The `auto_update` switch is a row
//!   like any other.
//! - Each row has the control its kind needs: a switch (`Bool`), a picker (`Choice`), a stepper
//!   (`Duration`) or a list of sites with a field to add one (`HostSet`). An open picker's options
//!   hold the keyboard, and Esc closes them (`picker_after_key`), as Esc closes every popover.
//! - A field whose feature is not built yet is dimmed, says "Not available yet" and has no
//!   control. A field that is read once at launch says "Takes effect after you restart Emblem";
//!   one with a warning (the script socket) shows it in the warning colour.
//! - A change is `settings.set` at once (`Browser::ui`), which checks it against the same schema.
//!   A value it refuses, or a change that would break a safety rule, shows in the notice bar and
//!   the row keeps what the state has: the page draws only from the state.
//!
//! - **The keyboard** (QA 0.1.0, settings 4). Every switch and every button (a stepper's − and +, a
//!   picker and its options, a site's ×, the updater's buttons) is a GPUI tab stop, in reading order
//!   (the order they are drawn). Tab goes to the next, Shift-Tab to the one before (`key_act`; the
//!   page slot sends the first Tab from the page itself in, `page_slot`), and the search field's Tab
//!   goes on to the first control. Space and Return press the focused control with the very handler
//!   a click runs (`SettingsPage::control`: one `Rc` for both, so the two can never drift), and Esc
//!   gives the keyboard back to the page. A control focused from the keyboard has a ring in the
//!   accent colour (`focus_visible`, so a click draws none); a dimmed control is not a stop.
//!
//! - **Zoomed sites** (#9) closes Privacy: the sites the person zoomed, by name, each with its level
//!   and a × (`zoom.remove`), and **Clear all…**, which asks first (`zoom.clear`). It is drawn as the
//!   other lists of sites are; it is not a setting, so it has no field in the schema, and nothing can
//!   be typed into it: a site gets on it by being zoomed.
//!
//! - **Agent activity** (ADR-010 decision 8, MCP 3f) closes the page, after Advanced: what agent
//!   sessions did with Agent access (the current profile's `agent-activity.jsonl`), newest first,
//!   at most the newest 500 lines, grouped by session (a heading per run of one session's lines),
//!   each line its time, what happened in plain words, and the decision. It shows only while Agent
//!   access is on or the log has lines (`activity_shown`), so a default install never shows it.
//!   **Clear activity…** asks first ("Delete all agent activity?", Cancel or Clear), then deletes
//!   both files (`Browser::clear_agent_activity`). It is drawn with the page's own heading, rule,
//!   text sizes and buttons.
//!
//! Chrome as the history and downloads pages: a column of at most 720 points, a 22 point title,
//! hairline rules. What the page decides (which rows a search keeps, what a row's control shows,
//! where a stepper goes next) is plain functions of the schema and the settings, unit tested here;
//! the view only draws it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use emblem_blueprint::{
    FLAG_PREFIX, FieldKind, FieldMeta, Section, Settings, Status, duration_text,
};
use emblem_domain::InternalPage;
use emblem_domain::update::{UpdateRuntime, UpdateState, UpdateStep};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    Modifiers, MouseButton, MouseUpEvent, Render, Subscription, Window, div, prelude::*, px,
};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::guarded;
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::Theme;

/// What the page says when a search keeps no field.
pub const EMPTY: &str = "No settings match.";

/// What a field that is not built yet says in place of its control.
pub const NOT_YET: &str = "Not available yet";

/// What a field that is read once at launch says.
pub const RESTART: &str = "Takes effect after you restart Emblem";

// ---- which rows a search keeps ----------------------------------------------------------------

/// Does `field` match `query` on macOS (`pc == false`) or Windows (`pc == true`, parity `D-20`)?
/// Every word of the query must be in the label or the OS-adapted help, in either case; an empty
/// query matches every field.
pub fn matches_for(field: &'static FieldMeta, query: &str, pc: bool) -> bool {
    let label = crate::ui::os_copy::field_label(field, pc).to_lowercase();
    let help = crate::ui::os_copy::field_help(field, pc).to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| label.contains(word) || help.contains(word))
}

/// The fields `query` keeps on macOS (`pc == false`) or Windows (`pc == true`), under their
/// headings: the sections in the page's order (`Section::ALL`), the fields in the schema's order,
/// and no heading without a field.
pub fn visible_for(query: &str, pc: bool) -> Vec<(Section, Vec<&'static FieldMeta>)> {
    Section::ALL
        .into_iter()
        .filter_map(|section| {
            let fields: Vec<&'static FieldMeta> = Settings::every_field()
                .filter(|f| f.section == section && matches_for(f, query, pc))
                .collect();
            (!fields.is_empty()).then_some((section, fields))
        })
        .collect()
}

/// The heading of the list of zoomed sites.
pub const ZOOM_TITLE: &str = "Zoomed sites";

/// What the list says of itself.
pub const ZOOM_HELP: &str = "Each of these sites opens at the size you last gave it. Remove a site and it is at 100% again. Sizes from private tabs are not kept.";

/// The button that asks to clear it.
pub const ZOOM_CLEAR: &str = "Clear all\u{2026}";

/// The question before it is cleared.
pub const ZOOM_CONFIRM: &str = "Show every site at 100% again?";

/// Does a search for `query` keep the list of zoomed sites? As `matches_for`: every word in its
/// label or help.
pub fn zoom_shown(query: &str) -> bool {
    let words = format!("{ZOOM_TITLE} {ZOOM_HELP}").to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| words.contains(word))
}

/// The headings the page draws for `query`: `visible_for`'s, and Privacy also when only its list of
/// zoomed sites matches.
pub fn headings_for(query: &str, pc: bool) -> Vec<(Section, Vec<&'static FieldMeta>)> {
    let mut found = visible_for(query, pc);
    Section::ALL
        .into_iter()
        .filter_map(
            |section| match found.iter().position(|(s, _)| *s == section) {
                Some(at) => Some(found.remove(at)),
                None => (section == Section::Privacy && zoom_shown(query))
                    .then(|| (section, Vec::new())),
            },
        )
        .collect()
}

/// The zoomed sites as the page lists them: the name and the level.
pub fn zoomed_sites(zoom: &emblem_domain::Zoom) -> Vec<(String, String)> {
    zoom.sites()
        .map(|(host, level)| {
            (
                host.to_owned(),
                emblem_domain::zoom::percent_text(level.permille),
            )
        })
        .collect()
}

// ---- what a row shows -------------------------------------------------------------------------

/// The control of one row, with what it shows now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// A switch, on or off.
    Switch { on: bool },
    /// A picker: the label of the value now, and the `(value, label)` options.
    Picker {
        current: String,
        value: String,
        options: &'static [(&'static str, &'static str)],
    },
    /// A stepper: the time now as words, and the value each button would set (`None` at its
    /// bound: that button is dim and does nothing).
    Stepper {
        text: String,
        down: Option<u64>,
        up: Option<u64>,
    },
    /// The sites listed now (a field to add one comes with it).
    Hosts { hosts: Vec<String> },
    /// No control: the feature is not built yet.
    NotYet,
    /// No control: the feature exists, but this platform or web engine lacks its capability
    /// (parity `B-03`, `G-13`). Carries the short badge text shown on the right.
    Unavailable(&'static str),
}

/// Capabilities of the running OS and web engine that gate Settings rows (parity `B-03`, `G-13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Availability {
    pub inspector: bool,
    pub passwords: bool,
    pub script_socket: bool,
    pub content_rules: bool,
    pub pc: bool,
}

impl Availability {
    /// Capabilities of the live browser `state` on the current OS.
    pub fn of(state: &emblem_domain::BrowserState) -> Availability {
        Availability {
            inspector: state.has_inspector,
            passwords: state.has_sign_in_forms,
            script_socket: crate::platform::HAS_SCRIPT_SOCKET,
            content_rules: !state.content_rules_missing,
            pc: crate::ui::os_copy::IS_WINDOWS,
        }
    }

    /// The short badge when `key` cannot run on this machine, or `None` when it is supported.
    pub fn unavailable_reason(&self, key: &str) -> Option<&'static str> {
        let supported = match key {
            "flags.web_inspector" => self.inspector,
            "flags.passwords" => self.passwords,
            "script_socket" => self.script_socket,
            "shield" | "shield_paused_hosts" => self.content_rules,
            _ => true,
        };
        if supported {
            None
        } else {
            Some(crate::ui::os_copy::for_pc(self.pc).settings_unavailable)
        }
    }
}

/// A line under a row's help.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// In the warning colour: what turning it on lets happen.
    Warning(&'static str),
    /// Dim: the change is saved now and used after a restart.
    Restart,
}

impl Note {
    pub fn text(self) -> &'static str {
        match self {
            Note::Warning(text) => text,
            Note::Restart => RESTART,
        }
    }
}

/// One field as the page draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub control: Control,
    /// Drawn faint (a feature that is not built yet).
    pub dimmed: bool,
    pub notes: Vec<Note>,
}

/// What pressing the switch of `key`, now `on`, asks: `settings.set {key, value: !on}`. A click and
/// Space or Return both run it (`SettingsPage::control`).
pub fn switch_change(key: &'static str, on: bool) -> (&'static str, Value) {
    (key, json!(!on))
}

/// The value at `key` (`shield`, `flags.bookmarks_bar`) in the serialised settings.
pub fn value_at<'a>(settings: &'a Value, key: &str) -> Option<&'a Value> {
    match key.strip_prefix(FLAG_PREFIX) {
        Some(flag) => settings.get("flags")?.get(flag),
        None => settings.get(key),
    }
}

/// The time a stepper goes to from `current`: the next multiple of `step_ms` above (`up`) or
/// below it, kept inside `min_ms..=max_ms`. A stepper that is at its bound stays there.
pub fn step(current: u64, min_ms: u64, max_ms: u64, step_ms: u64, up: bool) -> u64 {
    let next = if step_ms == 0 {
        current
    } else if up {
        (current / step_ms)
            .saturating_add(1)
            .saturating_mul(step_ms)
    } else if current.is_multiple_of(step_ms) {
        current.saturating_sub(step_ms)
    } else {
        current / step_ms * step_ms
    };
    // Not `clamp`: it panics for a `min` above a `max`, and a bad schema must not crash the page.
    next.max(min_ms).min(max_ms)
}

/// `field` as the page draws it for `avail` (capabilities and OS wording; parity `B-01`, `B-03`,
/// `G-13`).
pub fn row_with(field: &'static FieldMeta, settings: &Value, avail: Availability) -> Row {
    let value = value_at(settings, field.key);
    let not_yet = field.status == Status::NotYet;
    let unavailable = (!not_yet)
        .then(|| avail.unavailable_reason(field.key))
        .flatten();
    let dimmed = not_yet || unavailable.is_some();
    let control = if not_yet {
        Control::NotYet
    } else if let Some(reason) = unavailable {
        Control::Unavailable(reason)
    } else {
        match field.kind {
            FieldKind::Bool => Control::Switch {
                on: value.and_then(Value::as_bool).unwrap_or(false),
            },
            FieldKind::Choice(options) => {
                let chosen = value.and_then(Value::as_str).unwrap_or_default();
                let current = options
                    .iter()
                    .find(|(v, _)| *v == chosen)
                    .map_or(chosen, |(_, label)| *label);
                Control::Picker {
                    current: current.to_owned(),
                    value: chosen.to_owned(),
                    options,
                }
            }
            FieldKind::Duration {
                min_ms,
                max_ms,
                step_ms,
            } => {
                let now = value.and_then(Value::as_u64).unwrap_or(min_ms);
                let toward = |up: bool| {
                    let to = step(now, min_ms, max_ms, step_ms, up);
                    (to != now).then_some(to)
                };
                Control::Stepper {
                    text: duration_text(now),
                    down: toward(false),
                    up: toward(true),
                }
            }
            FieldKind::HostSet => Control::Hosts {
                hosts: hosts_in(settings, field.key),
            },
        }
    };
    let mut notes = Vec::new();
    if !dimmed {
        notes.extend(crate::ui::os_copy::field_warning(field, avail.pc).map(Note::Warning));
        if field.needs_restart {
            notes.push(Note::Restart);
        }
    }
    Row {
        key: field.key,
        label: crate::ui::os_copy::field_label(field, avail.pc),
        help: crate::ui::os_copy::field_help(field, avail.pc),
        control,
        dimmed,
        notes,
    }
}

/// The sites listed at `key` in the serialised settings.
pub fn hosts_in(settings: &Value, key: &str) -> Vec<String> {
    value_at(settings, key)
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The sites of the list `hosts` with `typed` added, as the whole list `settings.set` takes;
/// `None` for text that is blank. The command normalises and checks it.
pub fn with_host(hosts: &[String], typed: &str) -> Option<Vec<String>> {
    let typed = typed.trim();
    (!typed.is_empty()).then(|| {
        let mut list = hosts.to_vec();
        list.push(typed.to_owned());
        list
    })
}

/// The list `hosts` without `host`.
pub fn without_host(hosts: &[String], host: &str) -> Vec<String> {
    hosts.iter().filter(|h| *h != host).cloned().collect()
}

// ---- Agent activity ------------------------------------------------------------------------------

/// The heading of the Agent activity section.
pub const ACTIVITY_TITLE: &str = "Agent activity";

/// What the section says above the lines.
pub const ACTIVITY_HELP: &str =
    "What agents did with Agent access, newest first. It stays on this computer.";

/// What it says with no line yet.
pub const ACTIVITY_EMPTY: &str = "No agent activity yet.";

/// The button that asks to clear it.
pub const ACTIVITY_CLEAR: &str = "Clear activity\u{2026}";

/// The question before anything is deleted.
pub const ACTIVITY_CONFIRM: &str = "Delete all agent activity? This can\u{2019}t be undone.";

/// The words the search finds the section by.
const ACTIVITY_WORDS: &str = "agent activity log clear history audit";

/// Is the Agent activity section drawn? Only while Agent access is on or the log has lines, and
/// for a search, when every word of it is one of the section's words (an empty search keeps it).
pub fn activity_shown(agent_access: bool, has_lines: bool, query: &str) -> bool {
    (agent_access || has_lines)
        && query
            .split_whitespace()
            .all(|word| ACTIVITY_WORDS.contains(&word.to_lowercase()))
}

/// Is `decision` drawn in the warning colour? Everything the person or a gate said no to.
pub fn decision_warns(decision: emblem_domain::agent_activity::Decision) -> bool {
    use emblem_domain::agent_activity::Decision;
    matches!(
        decision,
        Decision::Denied | Decision::Declined | Decision::Stopped | Decision::Refused
    )
}

/// A line's right-hand words: the decision, and the error code when the call failed.
pub fn outcome_words(entry: &emblem_domain::agent_activity::ViewEntry) -> String {
    let mut words = entry
        .decision
        .map(|d| d.word().to_owned())
        .unwrap_or_default();
    if let Some(code) = &entry.error_code {
        if !words.is_empty() {
            words.push_str(" \u{00b7} ");
        }
        words.push_str(code);
    }
    words
}

// ---- the Updates block --------------------------------------------------------------------------

/// What the Updates block says when the build has no feed or no key.
pub const UPDATES_OFF: &str = "Updates are not set up in this build.";

/// What the Updates block shows: plain text and which buttons work. See the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatesView {
    /// The running version and build ("Emblem 0.1.0 (build 1000)").
    pub version_line: String,
    /// Where the updater is.
    pub state_line: String,
    /// A second line: why it failed (a fixed sentence), or the offered version's notes (plain text).
    pub detail: Option<String>,
    /// "Check now" works: updates are on and nothing is in flight.
    pub can_check: bool,
    /// The Install button shows (there is an offer, nothing is in flight, and an update could be
    /// swapped in here).
    pub install: bool,
    /// Why nothing can be installed here, in plain words, when updates are on but the app or the folder
    /// it is in cannot be changed by this user (`UpdateRuntime::apply_here`): it says what to do. Shown always, in
    /// the warning colour, so the person is never told an update "will be installed" that never is.
    pub cannot_apply: Option<String>,
}

/// `rt` as the Updates block shows it on macOS (`pc == false`) or Windows (`pc == true`, `D-20`).
pub fn updates_view_for(rt: &UpdateRuntime, pc: bool) -> UpdatesView {
    let version_line = if rt.running.build == 0 {
        format!("Emblem {} (not an installed app)", rt.running.version)
    } else {
        format!("Emblem {} (build {})", rt.running.version, rt.running.build)
    };
    let mut view = UpdatesView {
        version_line,
        state_line: String::new(),
        detail: None,
        can_check: rt.config.is_some() && !rt.busy,
        install: false,
        cannot_apply: (rt.config.is_some() && !rt.apply_here)
            .then(|| emblem_domain::update::NOT_WRITABLE_SENTENCE.to_owned()),
    };
    if rt.config.is_none() {
        view.state_line = UPDATES_OFF.to_owned();
        return view;
    }
    view.state_line = match &rt.state {
        UpdateState::Idle => "Emblem checks for updates once a day.".to_owned(),
        UpdateState::Checking => "Checking for updates\u{2026}".to_owned(),
        UpdateState::UpToDate => "Up to date".to_owned(),
        UpdateState::NeedsNewerMacOs { min_os } => {
            format!(
                "A newer version needs {} {min_os}.",
                crate::ui::os_copy::for_pc(pc).update_os_name
            )
        }
        UpdateState::Offer(offer) => {
            view.install = !rt.busy && rt.apply_here;
            if !offer.notes.is_empty() {
                view.detail = Some(offer.notes.clone());
            }
            format!("Version {} is ready", offer.version)
        }
        UpdateState::Downloading { .. } => "Downloading\u{2026}".to_owned(),
        UpdateState::Staged { version, .. } => {
            format!("Version {version} will be installed the next time you open Emblem")
        }
        UpdateState::Failed { step, why } => {
            view.detail = Some(why.sentence().to_owned());
            match step {
                UpdateStep::Check => "Couldn't check for updates".to_owned(),
                UpdateStep::Download => "Couldn't download the update".to_owned(),
            }
        }
    };
    view
}

// ---- the view ---------------------------------------------------------------------------------

/// How a button looks, and whether it works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Plain,
    /// The option chosen now.
    Chosen,
    /// Dim, and it does nothing (a stepper at its bound).
    Off,
}

// ---- the keyboard -------------------------------------------------------------------------------

/// What a key does on the settings page (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAct {
    /// Space or Return: the focused control does what a click does.
    Press,
    /// Tab: the next control.
    Next,
    /// Shift-Tab: the control before.
    Back,
    /// Esc: the keyboard goes back to the page.
    Leave,
    /// Not the page's: the key goes on (a shortcut, a letter).
    Pass,
}

/// What `key` (GPUI's name of it) does with `shift` held; `command` is any of ⌘, ⌃, ⌥ or fn held, and
/// a key with one of those is a shortcut, never the page's.
pub fn key_act(key: &str, shift: bool, command: bool) -> KeyAct {
    if command {
        return KeyAct::Pass;
    }
    match (key, shift) {
        ("space" | "enter", false) => KeyAct::Press,
        ("tab", false) => KeyAct::Next,
        ("tab", true) => KeyAct::Back,
        ("escape", _) => KeyAct::Leave,
        _ => KeyAct::Pass,
    }
}

/// `key_act` of a key event.
pub fn key_act_of(event: &KeyDownEvent) -> KeyAct {
    let m: &Modifiers = &event.keystroke.modifiers;
    key_act(
        &event.keystroke.key,
        m.shift,
        m.platform || m.control || m.alt || m.function,
    )
}

/// What a control does when it is pressed, by a click or by Space or Return: one handler for both.
type OnPress = Rc<dyn Fn(&mut SettingsPage, &mut Context<SettingsPage>)>;

/// The width of the focus ring around a control, in points.
const RING: f32 = 2.;

/// The page's view: it keeps the search field, the field that adds a site to each list, and which
/// picker is open. What it draws comes from the browser's state, never from its own copy of a
/// value: a change the command refused leaves the row as it was.
pub struct SettingsPage {
    browser: Entity<Browser>,
    search: Entity<TextInput>,
    /// The field that adds a site to a host set, by the set's key.
    adders: Vec<(&'static str, Entity<TextInput>)>,
    /// The picker whose options are showing.
    open_picker: Option<&'static str>,
    /// The keyboard of the open picker's options (Esc closes them).
    picker_focus: FocusHandle,
    /// A picker was just opened: its options take the keyboard at the next draw.
    focus_picker: bool,
    /// The page slot's focus (the page has the keyboard): where Esc gives it back.
    slot_focus: FocusHandle,
    /// Each control's focus (a tab stop), by its element id: kept across frames, so the control
    /// the keyboard is on stays focused while the page is drawn again.
    stops: RefCell<BTreeMap<(&'static str, usize), FocusHandle>>,
    /// **Clear activity…** was pressed: the section asks before anything is deleted.
    confirming_clear: bool,
    /// **Clear all…** of the zoomed sites was pressed: the row asks first.
    confirming_zoom_clear: bool,
    _subscriptions: Vec<Subscription>,
}

/// What a key does to the pickers: the picker open after it, and whether the key was taken. Esc
/// (with no modifier) closes an open picker; any other key, or Esc with none open, leaves them as
/// they are and goes on.
pub fn picker_after_key(
    open: Option<&'static str>,
    key: &str,
    modified: bool,
) -> (Option<&'static str>, bool) {
    if key == "escape" && !modified && open.is_some() {
        (None, true)
    } else {
        (open, false)
    }
}

impl SettingsPage {
    pub fn new(
        browser: Entity<Browser>,
        slot_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<SettingsPage>,
    ) -> SettingsPage {
        let search = cx
            .new(|cx| TextInput::new(String::new(), false, "Search settings", cx).width(px(360.)));
        let mut subscriptions = vec![
            // A key in the search, or a click in it: the rows it keeps may have changed.
            cx.observe(&search, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &search,
                window,
                |this: &mut SettingsPage, input, e: &InputEvent, window, cx| {
                    crate::platform::sys::trampoline::guard(|| match e {
                        // Escape closes an open picker first, else empties the field.
                        InputEvent::Cancel => {
                            let (open, taken) = picker_after_key(this.open_picker, "escape", false);
                            this.open_picker = open;
                            if taken {
                                cx.notify();
                            } else {
                                input.update(cx, |i, cx| i.clear(cx));
                            }
                        }
                        // Tab goes on to the first control.
                        InputEvent::Next => window.focus_next(cx),
                        InputEvent::Submit => {}
                    });
                },
            ),
            // A setting changed (this page's, or the tab strip's own toggle), or the page was
            // selected: draw again.
            cx.observe(&browser, |this, _, cx| {
                if this.on_screen(cx) {
                    cx.notify();
                }
            }),
        ];
        let mut adders = Vec::new();
        for field in Settings::every_field().filter(|f| f.kind == FieldKind::HostSet) {
            let key = field.key;
            let input = cx.new(|cx| {
                TextInput::new(String::new(), false, "Add a site, such as example.com", cx)
                    .width(px(300.))
            });
            subscriptions.push(cx.subscribe(
                &input,
                move |this, input, e: &InputEvent, cx| match e {
                    InputEvent::Submit => this.add_site(key, &input, cx),
                    InputEvent::Cancel => input.update(cx, |i, cx| i.clear(cx)),
                    InputEvent::Next => {}
                },
            ));
            adders.push((key, input));
        }
        SettingsPage {
            browser,
            search,
            adders,
            open_picker: None,
            picker_focus: cx.focus_handle(),
            focus_picker: false,
            slot_focus,
            stops: RefCell::new(BTreeMap::new()),
            confirming_clear: false,
            confirming_zoom_clear: false,
            _subscriptions: subscriptions,
        }
    }

    /// The focus of the control `id`: the same handle every frame, a tab stop.
    fn stop(&self, id: (&'static str, usize), cx: &mut Context<SettingsPage>) -> FocusHandle {
        let Ok(mut stops) = self.stops.try_borrow_mut() else {
            return cx.focus_handle().tab_stop(true);
        };
        stops
            .entry(id)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// A control: `inner` as it looks, in a focusable ring. A click (the left button's release)
    /// and Space or Return run the same `on` (Tab, Shift-Tab and Esc are the page's). The ring is
    /// drawn in the accent colour while the control has the keyboard from the keyboard
    /// (`focus_visible`); it takes no room of the row's (its negative margin is its width).
    fn control(
        &self,
        id: (&'static str, usize),
        radius: f32,
        theme: Theme,
        cx: &mut Context<SettingsPage>,
        inner: impl IntoElement,
        on: OnPress,
    ) -> AnyElement {
        let stop = self.stop(id, cx).tab_stop(true);
        let click = on.clone();
        div()
            .id(id)
            .track_focus(&stop)
            .flex_none()
            .m(px(-RING))
            .border(px(RING))
            .rounded(px(radius + RING))
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(theme.accent))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(guarded(
                    move |this: &mut SettingsPage,
                          _: &MouseUpEvent,
                          _: &mut Window,
                          cx: &mut Context<SettingsPage>| click(this, cx),
                )),
            )
            .on_key_down(cx.listener(guarded(
                move |this: &mut SettingsPage,
                      e: &KeyDownEvent,
                      _: &mut Window,
                      cx: &mut Context<SettingsPage>| {
                    if key_act_of(e) == KeyAct::Press {
                        cx.stop_propagation();
                        on(this, cx);
                    }
                },
            )))
            .child(inner)
            .into_any_element()
    }

    /// Is the settings page the selected tab? Nothing is drawn again while it is not on screen.
    fn on_screen(&self, cx: &App) -> bool {
        self.browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .and_then(|t| t.url.as_ref())
            .and_then(InternalPage::from_url)
            == Some(InternalPage::Settings)
    }

    /// The settings as JSON, as the rows read them.
    fn settings(&self, cx: &App) -> Value {
        serde_json::to_value(&self.browser.read(cx).state().settings).unwrap_or_default()
    }

    /// `settings.set {key, value}`: the answer when it took, `None` when it was refused (the
    /// notice bar says why).
    fn set(&mut self, key: &str, value: Value, cx: &mut Context<SettingsPage>) -> Option<Value> {
        let params = json!({ "key": key, "value": value });
        with_browser(&self.browser, cx, |b, cx| b.ui("settings.set", params, cx))
    }

    /// Adds what was typed in `input` to the host set `key`; the field empties when it took.
    fn add_site(
        &mut self,
        key: &'static str,
        input: &Entity<TextInput>,
        cx: &mut Context<SettingsPage>,
    ) {
        let typed = input.read(cx).text().to_owned();
        let current = hosts_in(&self.settings(cx), key);
        let Some(list) = with_host(&current, &typed) else {
            return;
        };
        if self.set(key, json!(list), cx).is_some() {
            input.update(cx, |i, cx| i.clear(cx));
        }
    }

    /// A key while a picker's options hold the keyboard: Esc closes them (`picker_after_key`).
    fn picker_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<SettingsPage>,
    ) {
        let m = &e.keystroke.modifiers;
        let modified = m.platform || m.control || m.alt || m.function || m.shift;
        let (open, taken) = picker_after_key(self.open_picker, &e.keystroke.key, modified);
        if taken {
            self.open_picker = open;
            // The options that held the keyboard are not drawn any more: give it back to the page
            // (the slot), where Tab comes in again. Left on them, the keyboard was lost until a
            // click (QA pass C).
            if open.is_none() {
                window.focus(&self.slot_focus, cx);
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// A small bordered button; one that is `Look::Off` is dim and does nothing.
    fn button(
        &self,
        id: (&'static str, usize),
        label: impl Into<gpui::SharedString>,
        theme: Theme,
        look: Look,
        cx: &mut Context<SettingsPage>,
        on: impl Fn(&mut SettingsPage, &mut Context<SettingsPage>) + 'static,
    ) -> AnyElement {
        let button = div()
            .flex_none()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(5.))
            .border_1()
            .border_color(if look == Look::Chosen {
                theme.accent
            } else {
                theme.rule
            })
            .text_size(px(12.))
            .text_color(theme.ink)
            .child(label.into());
        if look != Look::Off {
            let on: OnPress = Rc::new(on);
            self.control(
                id,
                5.,
                theme,
                cx,
                button.hover(|s| s.bg(theme.tab_hover)),
                on,
            )
        } else {
            // Dim, and it does nothing: not a tab stop. It keeps its focus handle, so a stepper the
            // keyboard took to its bound keeps the keyboard and Tab goes on from it.
            let kept = self.stop(id, cx).tab_stop(false);
            button
                .id(id)
                .track_focus(&kept)
                .opacity(0.4)
                .into_any_element()
        }
    }

    /// The on/off switch of a bool field.
    fn switch(
        &self,
        id: usize,
        key: &'static str,
        on: bool,
        theme: Theme,
        cx: &mut Context<SettingsPage>,
    ) -> AnyElement {
        let look = div()
            .relative()
            .flex_none()
            .w(px(36.))
            .h(px(20.))
            .rounded(px(10.))
            .bg(if on { theme.accent } else { theme.tile })
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(px(if on { 18. } else { 2. }))
                    .size(px(16.))
                    .rounded(px(8.))
                    .bg(theme.page),
            );
        let (key, to) = switch_change(key, on);
        self.control(
            ("settings-switch", id),
            10.,
            theme,
            cx,
            look,
            Rc::new(
                move |this: &mut SettingsPage, cx: &mut Context<SettingsPage>| {
                    this.set(key, to.clone(), cx);
                },
            ),
        )
    }

    /// The Updates block (see the module docs): the version, the state, and its buttons.
    fn updates_block(&self, theme: Theme, pc: bool, cx: &mut Context<SettingsPage>) -> AnyElement {
        let view = updates_view_for(&self.browser.read(cx).state().update, pc);
        let words = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme.ink)
                    .child(view.version_line.clone()),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.ink)
                    .child(view.state_line.clone()),
            )
            .children(view.detail.clone().map(|detail| {
                div()
                    .text_size(px(11.))
                    .text_color(theme.ink_dim)
                    .child(detail)
            }))
            .children(
                view.cannot_apply
                    .clone()
                    .map(|why| div().text_size(px(11.)).text_color(theme.warn).child(why)),
            );
        let mut buttons = div().flex().flex_none().items_center().gap(px(8.));
        if view.install {
            buttons = buttons.child(self.button(
                ("settings-update-install", 0),
                "Install",
                theme,
                Look::Chosen,
                cx,
                |this, cx| {
                    with_browser(&this.browser, cx, |b, cx| {
                        b.ui(crate::app::UPDATE_INSTALL, json!({}), cx)
                    });
                },
            ));
        }
        buttons = buttons.child(self.button(
            ("settings-update-check", 0),
            "Check now",
            theme,
            if view.can_check {
                Look::Plain
            } else {
                Look::Off
            },
            cx,
            |this, cx| {
                with_browser(&this.browser, cx, |b, cx| {
                    b.ui(crate::app::UPDATE_CHECK_NOW, json!({}), cx)
                });
            },
        ));
        div()
            .id("settings-updates")
            .flex()
            .items_start()
            .gap(px(12.))
            .py(px(10.))
            .border_b_1()
            .border_color(theme.rule)
            .child(words)
            .child(buttons)
            .into_any_element()
    }

    /// The list of zoomed sites (see the module docs), as a list of sites (`Control::Hosts`) looks:
    /// what it is, with **Clear all…** (or its question) on the right, and the sites under it.
    fn zoom_block(&self, theme: Theme, cx: &mut Context<SettingsPage>) -> AnyElement {
        let sites = zoomed_sites(&self.browser.read(cx).state().zoom);
        let asking = self.confirming_zoom_clear && !sites.is_empty();
        let mut buttons = div().flex().flex_none().items_center().gap(px(8.));
        if asking {
            buttons = buttons
                .child(self.button(
                    ("settings-zoom-cancel", 0),
                    "Cancel",
                    theme,
                    Look::Plain,
                    cx,
                    |this, cx| {
                        this.confirming_zoom_clear = false;
                        cx.notify();
                    },
                ))
                .child(self.button(
                    ("settings-zoom-clear", 0),
                    "Clear",
                    theme,
                    Look::Chosen,
                    cx,
                    |this, cx| {
                        this.confirming_zoom_clear = false;
                        with_browser(&this.browser, cx, |b, cx| b.ui("zoom.clear", json!({}), cx));
                        cx.notify();
                    },
                ));
        } else if !sites.is_empty() {
            buttons = buttons.child(self.button(
                ("settings-zoom-ask", 0),
                ZOOM_CLEAR,
                theme,
                Look::Plain,
                cx,
                |this, cx| {
                    this.confirming_zoom_clear = true;
                    cx.notify();
                },
            ));
        }
        let words = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme.ink)
                    .child(ZOOM_TITLE),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(if asking { theme.warn } else { theme.ink_dim })
                    .child(if asking { ZOOM_CONFIRM } else { ZOOM_HELP }),
            );
        let mut list = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .pt(px(8.));
        if sites.is_empty() {
            list = list.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.ink_dim)
                    .child("No sites"),
            );
        }
        for (at, (host, level)) in sites.into_iter().enumerate() {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .pl(px(8.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(theme.rule)
                    .text_size(px(12.))
                    .text_color(theme.ink)
                    .child(host.clone())
                    .child(div().text_color(theme.ink_dim).child(level))
                    .child(self.button(
                        ("settings-zoom-remove", at),
                        "\u{00d7}",
                        theme,
                        Look::Plain,
                        cx,
                        move |this, cx| {
                            let params = json!({ "host": host });
                            with_browser(&this.browser, cx, |b, cx| {
                                b.ui("zoom.remove", params, cx)
                            });
                        },
                    )),
            );
        }
        div()
            .id("settings-zoom")
            .flex()
            .flex_col()
            .py(px(10.))
            .border_b_1()
            .border_color(theme.rule)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(words)
                    .child(buttons),
            )
            .child(list)
            .into_any_element()
    }

    /// The Agent activity section's body (see the module docs): what it is and **Clear
    /// activity…** (or its question), then the groups of lines.
    fn activity_block(
        &self,
        groups: &[emblem_domain::agent_activity::ViewGroup],
        theme: Theme,
        cx: &mut Context<SettingsPage>,
    ) -> AnyElement {
        let mut buttons = div().flex().flex_none().items_center().gap(px(8.));
        let words = if self.confirming_clear {
            buttons = buttons
                .child(self.button(
                    ("settings-activity-cancel", 0),
                    "Cancel",
                    theme,
                    Look::Plain,
                    cx,
                    |this, cx| {
                        this.confirming_clear = false;
                        cx.notify();
                    },
                ))
                .child(self.button(
                    ("settings-activity-clear", 0),
                    "Clear",
                    theme,
                    Look::Chosen,
                    cx,
                    |this, cx| {
                        this.confirming_clear = false;
                        with_browser(&this.browser, cx, |b, cx| b.clear_agent_activity(cx));
                        cx.notify();
                    },
                ));
            div()
                .text_size(px(12.))
                .text_color(theme.warn)
                .child(ACTIVITY_CONFIRM)
        } else {
            if !groups.is_empty() {
                buttons = buttons.child(self.button(
                    ("settings-activity-ask", 0),
                    ACTIVITY_CLEAR,
                    theme,
                    Look::Plain,
                    cx,
                    |this, cx| {
                        this.confirming_clear = true;
                        cx.notify();
                    },
                ));
            }
            div()
                .text_size(px(12.))
                .text_color(theme.ink_dim)
                .child(ACTIVITY_HELP)
        };
        let mut block = div().id("settings-activity").flex().flex_col().child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .py(px(10.))
                .border_b_1()
                .border_color(theme.rule)
                .child(div().flex_1().min_w_0().child(words))
                .child(buttons),
        );
        if groups.is_empty() {
            return block
                .child(
                    div()
                        .py(px(10.))
                        .text_size(px(12.))
                        .text_color(theme.ink_dim)
                        .child(ACTIVITY_EMPTY),
                )
                .into_any_element();
        }
        let tz = crate::platform::sys::time_zone::utc_offset_min();
        let now = emblem_primitives::Clock::now(&crate::wiring::SystemClock);
        let today = emblem_domain::history::day_of(now, tz);
        for group in groups {
            let day = group
                .entries
                .first()
                .and_then(|e| e.at)
                .map(|at| {
                    crate::ui::pages::history::day_label(
                        emblem_domain::history::day_of(at, tz),
                        today,
                    )
                })
                .unwrap_or_default();
            block = block.child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .pt(px(12.))
                    .pb(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.ink)
                            .child(group.heading()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.ink_dim)
                            .child(day),
                    ),
            );
            for entry in &group.entries {
                let warns = entry.decision.is_some_and(decision_warns);
                block = block.child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(10.))
                        .py(px(3.))
                        .border_b_1()
                        .border_color(theme.rule)
                        .child(
                            div()
                                .flex_none()
                                .w(px(40.))
                                .text_size(px(11.))
                                .text_color(theme.ink_dim)
                                .child(
                                    entry
                                        .at
                                        .map(|at| crate::ui::pages::history::time_label(at.0, tz))
                                        .unwrap_or_default(),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.))
                                .text_color(theme.ink)
                                .child(crate::ui::os_copy::proof_words(
                                    entry.what.clone(),
                                    crate::ui::os_copy::IS_WINDOWS,
                                )),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(if warns { theme.warn } else { theme.ink_dim })
                                .child(outcome_words(entry)),
                        ),
                );
            }
        }
        block.into_any_element()
    }

    /// The row of `row`: its words on the left, its control on the right (a host set's list goes
    /// under the words), and a picker's options under the row while it is open.
    fn row_view(
        &self,
        id: &mut usize,
        row: &Row,
        theme: Theme,
        cx: &mut Context<SettingsPage>,
    ) -> AnyElement {
        let mut next = || {
            *id += 1;
            *id
        };
        let key = row.key;
        let mut words = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme.ink)
                    .child(row.label),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.ink_dim)
                    .child(row.help),
            );
        for note in &row.notes {
            words = words.child(
                div()
                    .text_size(px(11.))
                    .text_color(match note {
                        Note::Warning(_) => theme.warn,
                        Note::Restart => theme.ink_dim,
                    })
                    .child(note.text()),
            );
        }
        let mut top = div().flex().items_start().gap(px(12.)).child(words);
        let mut below: Option<AnyElement> = None;
        match &row.control {
            Control::NotYet => {
                top = top.child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(theme.ink_dim)
                        .child(NOT_YET),
                );
            }
            Control::Unavailable(reason) => {
                top = top.child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(theme.ink_dim)
                        .child(*reason),
                );
            }
            Control::Switch { on } => {
                top = top.child(self.switch(next(), key, *on, theme, cx));
            }
            Control::Picker {
                current,
                value,
                options,
            } => {
                let open = self.open_picker == Some(key);
                top = top.child(self.button(
                    ("settings-pick", next()),
                    format!("{current} \u{25be}"),
                    theme,
                    if open { Look::Chosen } else { Look::Plain },
                    cx,
                    move |this, cx| {
                        this.open_picker = if this.open_picker == Some(key) {
                            None
                        } else {
                            Some(key)
                        };
                        this.focus_picker = this.open_picker.is_some();
                        cx.notify();
                    },
                ));
                if open {
                    let mut choices = div()
                        .id(("settings-options", next()))
                        .track_focus(&self.picker_focus)
                        .on_key_down(cx.listener(guarded(
                            |this: &mut SettingsPage,
                             e: &KeyDownEvent,
                             window: &mut Window,
                             cx: &mut Context<SettingsPage>| {
                                this.picker_key(e, window, cx)
                            },
                        )))
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .pt(px(8.));
                    for (option, label) in options.iter().copied() {
                        choices = choices.child(self.button(
                            ("settings-option", next()),
                            label,
                            theme,
                            if option == value {
                                Look::Chosen
                            } else {
                                Look::Plain
                            },
                            cx,
                            move |this, cx| {
                                this.open_picker = None;
                                this.set(key, json!(option), cx);
                                cx.notify();
                            },
                        ));
                    }
                    below = Some(choices.into_any_element());
                }
            }
            Control::Stepper { text, down, up } => {
                let go = |to: Option<u64>| {
                    move |this: &mut SettingsPage, cx: &mut Context<SettingsPage>| {
                        if let Some(to) = to {
                            this.set(key, json!(to), cx);
                        }
                    }
                };
                top = top.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .child(self.button(
                            ("settings-down", next()),
                            "\u{2212}",
                            theme,
                            if down.is_some() {
                                Look::Plain
                            } else {
                                Look::Off
                            },
                            cx,
                            go(*down),
                        ))
                        .child(
                            div()
                                .min_w(px(110.))
                                .flex()
                                .justify_center()
                                .text_size(px(12.))
                                .text_color(theme.ink)
                                .child(text.clone()),
                        )
                        .child(self.button(
                            ("settings-up", next()),
                            "+",
                            theme,
                            if up.is_some() { Look::Plain } else { Look::Off },
                            cx,
                            go(*up),
                        )),
                );
            }
            Control::Hosts { hosts } => {
                let mut list = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .pt(px(8.));
                if hosts.is_empty() {
                    list = list.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.ink_dim)
                            .child("No sites"),
                    );
                }
                for host in hosts {
                    let (all, gone) = (hosts.clone(), host.clone());
                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .pl(px(8.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(theme.rule)
                            .text_size(px(12.))
                            .text_color(theme.ink)
                            .child(host.clone())
                            .child(self.button(
                                ("settings-remove-site", next()),
                                "\u{00d7}",
                                theme,
                                Look::Plain,
                                cx,
                                move |this, cx| {
                                    this.set(key, json!(without_host(&all, &gone)), cx);
                                },
                            )),
                    );
                }
                if let Some((_, input)) = self.adders.iter().find(|(k, _)| *k == key) {
                    list = list.child(input.clone());
                }
                below = Some(list.into_any_element());
            }
        }
        let mut row_div = div()
            .id(("settings-row", next()))
            .flex()
            .flex_col()
            .py(px(10.))
            .border_b_1()
            .border_color(theme.rule)
            .child(top)
            .children(below);
        if row.dimmed {
            row_div = row_div.opacity(0.5);
        }
        row_div.into_any_element()
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        // A picker opened by a click: its options take the keyboard, so Esc reaches them.
        if std::mem::take(&mut self.focus_picker) && self.open_picker.is_some() {
            window.focus(&self.picker_focus, cx);
        }
        let settings = self.settings(cx);
        let avail = Availability::of(self.browser.read(cx).state());
        let query = self.search.read(cx).text().to_owned();
        let sections = headings_for(&query, avail.pc);
        let activity = self.browser.read(cx).agent_activity();
        let show_activity = activity_shown(
            self.browser.read(cx).state().settings.agent_access,
            !activity.is_empty(),
            &query,
        );
        let mut list = div().flex().flex_col().w_full();
        if sections.is_empty() && !show_activity {
            list = list.child(
                div()
                    .py(px(24.))
                    .text_size(px(13.))
                    .text_color(theme.ink_dim)
                    .child(EMPTY),
            );
        }
        let mut id = 0;
        for (section, fields) in sections {
            list = list.child(
                div()
                    .pt(px(20.))
                    .pb(px(2.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink_dim)
                    .child(section.title()),
            );
            if section == Section::Updates {
                list = list.child(self.updates_block(theme, avail.pc, cx));
            }
            for field in fields {
                list = list.child(self.row_view(
                    &mut id,
                    &row_with(field, &settings, avail),
                    theme,
                    cx,
                ));
            }
            if section == Section::Privacy && zoom_shown(&query) {
                list = list.child(self.zoom_block(theme, cx));
            }
        }
        if show_activity {
            list = list
                .child(
                    div()
                        .pt(px(20.))
                        .pb(px(2.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.ink_dim)
                        .child(ACTIVITY_TITLE),
                )
                .child(self.activity_block(&activity, theme, cx));
        }
        div()
            .id("settings-page")
            // From a control: Tab and Shift-Tab go to the next or the one before, in the order
            // drawn; Esc gives the keyboard back to the page (the slot).
            .on_key_down(cx.listener(guarded(
                |this: &mut SettingsPage,
                 e: &KeyDownEvent,
                 window: &mut Window,
                 cx: &mut Context<SettingsPage>| match key_act_of(e) {
                    KeyAct::Next => {
                        cx.stop_propagation();
                        window.focus_next(cx);
                    }
                    KeyAct::Back => {
                        cx.stop_propagation();
                        window.focus_prev(cx);
                    }
                    KeyAct::Leave => {
                        cx.stop_propagation();
                        window.focus(&this.slot_focus, cx);
                    }
                    KeyAct::Press | KeyAct::Pass => {}
                },
            )))
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(720.))
                    .px(px(24.))
                    .py(px(28.))
                    .child(
                        div()
                            .pb(px(12.))
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.ink)
                            .child("Settings"),
                    )
                    .child(div().pb(px(4.)).child(self.search.clone()))
                    .child(list),
            )
    }
}

#[cfg(test)]
pub fn updates_view(rt: &UpdateRuntime) -> UpdatesView {
    updates_view_for(rt, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(field: &'static FieldMeta, query: &str) -> bool {
        matches_for(field, query, false)
    }

    fn visible(query: &str) -> Vec<(Section, Vec<&'static FieldMeta>)> {
        visible_for(query, false)
    }

    fn row(field: &'static FieldMeta, settings: &Value) -> Row {
        row_with(
            field,
            settings,
            Availability {
                inspector: true,
                passwords: true,
                script_socket: true,
                content_rules: true,
                pc: false,
            },
        )
    }
    use std::collections::BTreeSet;

    /// QA: the tab-position list (any picker's options) did not close with Esc.
    #[test]
    fn esc_closes_an_open_picker_and_nothing_else() {
        assert_eq!(
            picker_after_key(Some("tabs_position"), "escape", false),
            (None, true)
        );
        // Not taken: Esc with nothing open (the search field empties instead), a modified Esc, and
        // any other key.
        assert_eq!(picker_after_key(None, "escape", false), (None, false));
        assert_eq!(
            picker_after_key(Some("tabs_position"), "escape", true),
            (Some("tabs_position"), false)
        );
        for key in ["enter", "space", "down", "a", "tab"] {
            assert_eq!(
                picker_after_key(Some("tabs_position"), key, false),
                (Some("tabs_position"), false),
                "{key}"
            );
        }
    }

    /// The options hold the keyboard and send keys to `picker_key`; the search field's Esc closes
    /// a picker before it empties the field (on top of the behaviour test above).
    #[test]
    fn the_options_take_the_keyboard_for_esc() {
        let source = include_str!("settings.rs");
        let options = &source[source.find("let mut choices = div()").unwrap_or(0)..];
        let options = &options[..options.find(".pt(px(8.))").unwrap_or(0)];
        assert!(
            options.contains(".track_focus(&self.picker_focus)"),
            "{options}"
        );
        assert!(
            options.contains("this.picker_key(e, window, cx)"),
            "{options}"
        );
        let key_fn = &source[source.find("    fn picker_key(").unwrap()..];
        let key_fn = &key_fn[..key_fn.find("\n    }\n").unwrap()];
        assert!(
            key_fn.contains("window.focus(&self.slot_focus, cx);"),
            "closing the picker must hand the keyboard back to the page: {key_fn}"
        );
        assert!(source.contains("window.focus(&self.picker_focus, cx)"));
        assert!(source.contains("this.focus_picker = this.open_picker.is_some();"));
    }

    fn default_json() -> Value {
        serde_json::to_value(Settings::default()).unwrap_or_default()
    }

    fn keys(query: &str) -> Vec<&'static str> {
        visible(query)
            .into_iter()
            .flat_map(|(_, fields)| fields.into_iter().map(|f| f.key))
            .collect()
    }

    fn field(key: &str) -> &'static FieldMeta {
        Settings::field(key).unwrap()
    }

    /// The Agent activity section shows only while Agent access is on or the log has lines, and a
    /// search keeps it for its own words only; refusals are drawn in the warning colour, and a
    /// line's right-hand words are its decision and its error code.
    #[test]
    fn the_agent_activity_section_shows_only_when_it_has_something_to_say() {
        use emblem_domain::agent_activity::{Decision, ViewEntry};
        assert!(!activity_shown(false, false, ""), "a default install");
        assert!(activity_shown(true, false, ""));
        assert!(activity_shown(false, true, ""));
        assert!(activity_shown(true, true, "Agent"));
        assert!(activity_shown(true, true, "activity clear"));
        assert!(!activity_shown(true, true, "zoom"));
        assert!(!activity_shown(true, true, "agent zoom"));
        for (d, warns) in [
            (Decision::Auto, false),
            (Decision::Approved, false),
            (Decision::Denied, true),
            (Decision::Declined, true),
            (Decision::Stopped, true),
            (Decision::Refused, true),
        ] {
            assert_eq!(decision_warns(d), warns, "{d:?}");
        }
        let entry = |decision, error_code: Option<&str>| ViewEntry {
            at: None,
            what: String::new(),
            decision,
            error_code: error_code.map(str::to_owned),
        };
        assert_eq!(outcome_words(&entry(Some(Decision::Auto), None)), "auto");
        assert_eq!(
            outcome_words(&entry(Some(Decision::Refused), Some("unavailable"))),
            "refused \u{00b7} unavailable"
        );
        assert_eq!(outcome_words(&entry(None, None)), "");
        assert!(ACTIVITY_CONFIRM.starts_with("Delete all agent activity?"));
    }

    #[test]
    fn settings_page_search_filters_labels() {
        // No query: every field, once, under the headings in the page's order.
        let all = visible("");
        let order: Vec<Section> = all.iter().map(|(s, _)| *s).collect();
        let mut want: Vec<Section> = Section::ALL.to_vec();
        want.retain(|s| Settings::every_field().any(|f| f.section == *s));
        assert_eq!(order, want);
        let listed = keys("");
        assert_eq!(listed.len(), Settings::every_field().count());
        let unique: BTreeSet<&str> = listed.iter().copied().collect();
        assert_eq!(unique.len(), listed.len(), "a field is listed twice");
        // A word of a label keeps that field, in any case, and drops the others.
        assert_eq!(keys("trackers"), ["shield"]);
        assert_eq!(keys("TRACKERS"), ["shield"]);
        // A word in the label of two fields keeps both, in the schema's order.
        assert_eq!(keys("shield"), ["shield", "shield_paused_hosts"]);
        assert_eq!(keys("  engine  "), ["search_engine"]);
        assert_eq!(keys("Script socket"), ["script_socket"]);
        // A field whose label has none of the words is not listed.
        assert!(!keys("search").contains(&"shield"));
        // Only the headings that still have a field stay.
        let found = visible("engine");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, Section::Search);
        // Nothing matches: no heading, no field.
        assert!(visible("zzzzzz").is_empty());
    }

    /// The zoomed sites (#9) are listed under Privacy, found by their own words, and a search that
    /// finds nothing else still has the heading, in its place.
    #[test]
    fn the_zoomed_sites_are_under_privacy_and_a_search_finds_them() {
        let headings = |query: &str| -> Vec<(Section, usize)> {
            headings_for(query, false)
                .into_iter()
                .map(|(section, fields)| (section, fields.len()))
                .collect()
        };
        let plain: Vec<(Section, usize)> = visible("")
            .into_iter()
            .map(|(section, fields)| (section, fields.len()))
            .collect();
        assert_eq!(headings(""), plain);
        assert!(zoom_shown("") && zoom_shown("ZOOM") && zoom_shown("zoomed private"));
        assert_eq!(headings("zoomed"), [(Section::Privacy, 0)]);
        assert!(!zoom_shown("engine") && !zoom_shown("zoomed engine"));
        assert_eq!(headings("engine"), [(Section::Search, 1)]);
        assert!(headings("zzzzzz").is_empty());
    }

    #[test]
    fn a_search_reads_the_help_and_wants_every_word() {
        // `emblem-bench` is in the help of the script socket, not in its label.
        assert_eq!(keys("emblem-bench"), ["script_socket"]);
        // Words may come from the label and the help together; all of them must be found.
        assert_eq!(
            keys("sleep memory"),
            ["sleep_after_ms", "pressure_warning_ms"]
        );
        assert!(keys("sleep zzzzzz").is_empty());
        // The key is not searched: it is not what the person reads.
        assert!(keys("pressure_warning_ms").is_empty());
        assert!(matches(field("shield"), ""));
        assert!(matches(field("shield"), "   "));
    }

    #[test]
    fn a_row_has_the_control_its_kind_needs() {
        let json = default_json();
        for f in Settings::every_field() {
            let r = row(f, &json);
            assert_eq!((r.key, r.label, r.help), (f.key, f.label, f.help));
            if f.status == Status::NotYet {
                continue;
            }
            let fits = matches!(
                (&r.control, f.kind),
                (Control::Switch { .. }, FieldKind::Bool)
                    | (Control::Picker { .. }, FieldKind::Choice(_))
                    | (Control::Stepper { .. }, FieldKind::Duration { .. })
                    | (Control::Hosts { .. }, FieldKind::HostSet)
            );
            assert!(fits, "{}: {:?}", f.key, r.control);
            assert!(!r.dimmed, "{}", f.key);
        }
    }

    #[test]
    fn a_row_shows_the_value_the_settings_hold() {
        let s = Settings {
            shield: false,
            flags: emblem_blueprint::Flags {
                bookmarks_bar: true,
                ..emblem_blueprint::Flags::default()
            },
            tabs_position: emblem_blueprint::TabsPosition::Top,
            search_engine: emblem_blueprint::SearchEngine::Kagi,
            keep_awake_hosts: ["b.example".to_owned(), "a.example".to_owned()].into(),
            ..Settings::default()
        };
        let json = serde_json::to_value(&s).unwrap_or_default();
        assert_eq!(
            row(field("shield"), &json).control,
            Control::Switch { on: false }
        );
        assert_eq!(
            row(field("flags.bookmarks_bar"), &json).control,
            Control::Switch { on: true }
        );
        let Control::Picker {
            current,
            value,
            options,
        } = row(field("search_engine"), &json).control
        else {
            panic!("a picker");
        };
        assert_eq!((current.as_str(), value.as_str()), ("Kagi", "kagi"));
        assert_eq!(options.len(), 7);
        let Control::Picker { current, .. } = row(field("tabs_position"), &json).control else {
            panic!("a picker");
        };
        assert_eq!(current, "Top");
        assert_eq!(
            row(field("keep_awake_hosts"), &json).control,
            Control::Hosts {
                hosts: vec!["a.example".to_owned(), "b.example".to_owned()]
            }
        );
        let Control::Stepper { text, .. } = row(field("sleep_after_ms"), &json).control else {
            panic!("a stepper");
        };
        assert_eq!(text, "15 minutes");
    }

    #[test]
    fn float_on_leave_is_a_real_switch_that_is_off_and_says_what_it_does() {
        // It works, so it is a switch (not "Not available yet"), in plain words, off in a new profile.
        let json = default_json();
        let f = field("flags.float_on_leave");
        let r = row(f, &json);
        assert!(!r.dimmed);
        assert_eq!(r.control, Control::Switch { on: false });
        assert_eq!(f.label, "Float video when you leave the tab");
        assert_eq!(
            f.help,
            "Keep a playing video in a small floating window when you switch to another tab."
        );
        assert!(r.notes.is_empty());
        // Turned on in the stored settings, the row shows it.
        let mut on = json.clone();
        if let Some(flags) = on.get_mut("flags").and_then(Value::as_object_mut) {
            flags.insert("float_on_leave".to_owned(), Value::Bool(true));
        }
        assert_eq!(row(f, &on).control, Control::Switch { on: true });
    }

    #[test]
    fn not_yet_row_is_dimmed_with_no_control() {
        let json = default_json();
        for key in ["flags.search_suggest", "flags.easylist", "flags.lite_tabs"] {
            let r = row(field(key), &json);
            assert!(r.dimmed, "{key}");
            assert_eq!(r.control, Control::NotYet, "{key}");
        }
        assert_eq!(NOT_YET, "Not available yet");
        // The built ones are not.
        assert!(!row(field("flags.bookmarks_bar"), &json).dimmed);
    }

    #[test]
    fn script_socket_row_says_restart_and_warns() {
        let json = default_json();
        let r = row(field("script_socket"), &json);
        assert_eq!(r.control, Control::Switch { on: false });
        assert_eq!(
            r.notes,
            [
                Note::Warning("Lets programs on this Mac drive Emblem."),
                Note::Restart
            ]
        );
        assert_eq!(
            Note::Restart.text(),
            "Takes effect after you restart Emblem"
        );
        // The sidebar switch is read at launch only: it says so, and nothing else.
        assert_eq!(
            row(field("flags.sidebar_hides"), &json).notes,
            [Note::Restart]
        );
        // Agent access (ADR-010) opens the same socket at launch and says what it lets happen.
        assert_eq!(
            row(field("agent_access"), &json).notes,
            [
                Note::Warning(
                    "Agents you allow can read and act on the sites you are signed in to."
                ),
                Note::Restart
            ]
        );
        // No other row carries a note.
        for f in Settings::every_field().filter(|f| {
            f.key != "script_socket" && f.key != "flags.sidebar_hides" && f.key != "agent_access"
        }) {
            assert!(row(f, &json).notes.is_empty(), "{}", f.key);
        }
    }

    /// QA 0.1.0 (settings 4): Tab and Shift-Tab move between the controls, Space and Return press
    /// the focused one, Esc leaves; a key with ⌘, ⌃, ⌥ or fn is a shortcut and never the page's.
    #[test]
    fn the_keyboard_moves_presses_and_leaves() {
        assert_eq!(key_act("tab", false, false), KeyAct::Next);
        assert_eq!(key_act("tab", true, false), KeyAct::Back);
        assert_eq!(key_act("space", false, false), KeyAct::Press);
        assert_eq!(key_act("enter", false, false), KeyAct::Press);
        assert_eq!(key_act("escape", false, false), KeyAct::Leave);
        assert_eq!(key_act("escape", true, false), KeyAct::Leave);
        for (key, shift) in [
            ("space", true),
            ("enter", true),
            ("a", false),
            ("down", false),
            ("backspace", false),
        ] {
            assert_eq!(key_act(key, shift, false), KeyAct::Pass, "{key} {shift}");
        }
        // ⌃Tab is the recent-tab switcher, ⌘Return and ⌥Space are shortcuts.
        for key in ["tab", "space", "enter", "escape"] {
            assert_eq!(key_act(key, false, true), KeyAct::Pass, "{key}");
            assert_eq!(key_act(key, true, true), KeyAct::Pass, "{key}");
        }
    }

    /// QA 0.1.0 (settings 4): a switch, pressed by a click or by Space or Return (one handler for
    /// both), asks for the other value of its own key.
    #[test]
    fn a_pressed_switch_asks_for_the_other_value() {
        assert_eq!(
            switch_change("flags.bookmarks_bar", false),
            ("flags.bookmarks_bar", json!(true))
        );
        assert_eq!(
            switch_change("flags.bookmarks_bar", true),
            ("flags.bookmarks_bar", json!(false))
        );
    }

    #[test]
    fn stepper_snaps_to_its_step_and_stops_at_the_bounds() {
        const MIN: u64 = 60_000;
        const MAX: u64 = 86_400_000;
        const FIVE: u64 = 300_000;
        // From a multiple of the step: the next one.
        assert_eq!(step(900_000, MIN, MAX, FIVE, true), 1_200_000);
        assert_eq!(step(900_000, MIN, MAX, FIVE, false), 600_000);
        // From a value between two: the one that lies that way.
        assert_eq!(step(960_000, MIN, MAX, FIVE, true), 1_200_000);
        assert_eq!(step(960_000, MIN, MAX, FIVE, false), 900_000);
        // The floor is the minimum, even when it is no multiple of the step.
        assert_eq!(step(300_000, MIN, MAX, FIVE, false), MIN);
        assert_eq!(step(MIN, MIN, MAX, FIVE, true), FIVE);
        assert_eq!(step(MIN, MIN, MAX, FIVE, false), MIN);
        // The ceiling.
        assert_eq!(step(MAX, MIN, MAX, FIVE, true), MAX);
        assert_eq!(step(MAX - 1, MIN, MAX, FIVE, true), MAX);
        // A stored value outside the bounds is brought in, never further out.
        assert_eq!(step(10, MIN, MAX, FIVE, false), MIN);
        assert_eq!(step(10, MIN, MAX, FIVE, true), FIVE);
        assert_eq!(step(MAX + 5, MIN, MAX, FIVE, true), MAX);
        // A step of 0 cannot loop or divide.
        assert_eq!(step(900_000, MIN, MAX, 0, true), 900_000);
    }

    #[test]
    fn a_stepper_has_no_button_at_its_bound() {
        let s = Settings {
            sleep_after_ms: 60_000,
            ..Settings::default()
        };
        let json = serde_json::to_value(&s).unwrap_or_default();
        let Control::Stepper { text, down, up } = row(field("sleep_after_ms"), &json).control
        else {
            panic!("a stepper");
        };
        assert_eq!(text, duration_text(60_000));
        assert_eq!(down, None);
        assert_eq!(up, Some(300_000));
        let json = default_json();
        let Control::Stepper { down, up, .. } = row(field("sleep_after_ms"), &json).control else {
            panic!("a stepper");
        };
        assert_eq!((down, up), (Some(600_000), Some(1_200_000)));
    }

    #[test]
    fn a_site_is_added_and_removed_as_a_whole_list() {
        let hosts = vec!["a.example".to_owned()];
        assert_eq!(
            with_host(&hosts, "  B.example ").as_deref(),
            Some(&["a.example".to_owned(), "B.example".to_owned()][..])
        );
        // The command normalises; the page sends what was typed, trimmed.
        assert_eq!(with_host(&hosts, "   "), None);
        assert_eq!(with_host(&hosts, ""), None);
        assert_eq!(
            with_host(&[], "x.example"),
            Some(vec!["x.example".to_owned()])
        );
        assert_eq!(without_host(&hosts, "a.example"), Vec::<String>::new());
        assert_eq!(without_host(&hosts, "other.example"), hosts);
    }

    #[test]
    fn values_are_read_by_their_path() {
        let json = default_json();
        assert_eq!(value_at(&json, "shield"), Some(&json!(true)));
        assert_eq!(value_at(&json, "flags.bookmarks_bar"), Some(&json!(false)));
        assert_eq!(value_at(&json, "flags"), json.get("flags"));
        assert_eq!(value_at(&json, "flags.nope"), None);
        assert_eq!(value_at(&json, "nope"), None);
    }

    #[test]
    fn the_page_is_the_settings_internal_page() {
        assert_eq!(InternalPage::Settings.title(), "Settings");
        assert!(!EMPTY.is_empty());
    }
    // ---- the Updates block (F15) ---------------------------------------------------------------

    fn runtime(on: bool, state: UpdateState, busy: bool) -> UpdateRuntime {
        use emblem_domain::update::{OsVersion, Running, UpdateConfig};
        let config = on.then(|| {
            let key = emblem_testkit::TestSigner::generate().unwrap();
            UpdateConfig::new(
                "https://updates.emblem.test/appcast.json",
                key.public_key(),
                false,
            )
            .unwrap()
            .unwrap()
        });
        UpdateRuntime {
            running: Running {
                version: "0.1.0".to_owned(),
                build: 1_000,
                os: OsVersion {
                    major: 15,
                    minor: 2,
                    patch: 0,
                },
            },
            config,
            state,
            busy,
            scheduled: false,
            apply_here: true,
        }
    }

    fn offer(notes: &str) -> UpdateState {
        use emblem_domain::update::{Offer, SignedFeed};
        UpdateState::Offer(Box::new(Offer {
            version: "0.1.1".to_owned(),
            build: 1_001,
            url: emblem_primitives::SiteUrl::parse("https://updates.emblem.test/Emblem.zip")
                .unwrap(),
            sha256: "0".repeat(64),
            min_os: "14".to_owned(),
            notes: notes.to_owned(),
            signed: SignedFeed {
                feed: String::new(),
                sig: String::new(),
            },
        }))
    }

    #[test]
    fn a_build_with_no_feed_says_updates_are_not_set_up_and_offers_no_button() {
        let view = updates_view(&runtime(false, UpdateState::Idle, false));
        assert_eq!(view.version_line, "Emblem 0.1.0 (build 1000)");
        assert_eq!(view.state_line, "Updates are not set up in this build.");
        assert_eq!(view.detail, None);
        assert!(!view.can_check && !view.install);
        // An app that is not an installed bundle has no build.
        let mut dev = runtime(false, UpdateState::Idle, false);
        dev.running.build = 0;
        assert_eq!(
            updates_view(&dev).version_line,
            "Emblem 0.1.0 (not an installed app)"
        );
    }

    /// The reviewer's I2: a copy in a folder the person cannot write says so in plain words, always
    /// (not only when something is offered), has no Install button even when a newer version is
    /// offered, and still lets the person check (a newer version is worth knowing about).
    #[test]
    fn a_copy_that_cannot_update_itself_says_so_and_has_no_install_button() {
        let sentence = emblem_domain::update::NOT_WRITABLE_SENTENCE;
        for state in [UpdateState::Idle, UpdateState::UpToDate, offer("Notes.")] {
            let mut rt = runtime(true, state.clone(), false);
            rt.apply_here = false;
            let view = updates_view(&rt);
            assert_eq!(view.cannot_apply.as_deref(), Some(sentence), "{state:?}");
            assert!(
                !view.install,
                "{state:?}: an Install button where nothing can install"
            );
            assert!(view.can_check, "{state:?}: the person can still check");
            // The state line is the state's own (an offer still says the version is ready).
            assert_eq!(
                view.state_line.starts_with("Version 0.1.1 is ready"),
                matches!(state, UpdateState::Offer(_))
            );
        }
        // Where the folder can be written the line is not there, and an offer has its button.
        let ok = updates_view(&runtime(true, offer(""), false));
        assert_eq!(ok.cannot_apply, None);
        assert!(ok.install);
        // A build with no feed says "not set up", not this.
        let mut off = runtime(false, UpdateState::Idle, false);
        off.apply_here = false;
        assert_eq!(updates_view(&off).cannot_apply, None);
    }

    #[test]
    fn the_updates_block_says_where_the_updater_is_in_plain_words() {
        use emblem_domain::update::UpdateFailure;
        // (state, busy) -> (state line, detail, Check now works, Install shows)
        type Row = (
            UpdateState,
            bool,
            &'static str,
            Option<&'static str>,
            bool,
            bool,
        );
        let rows: Vec<Row> = vec![
            (
                UpdateState::Idle,
                false,
                "Emblem checks for updates once a day.",
                None,
                true,
                false,
            ),
            (
                UpdateState::Checking,
                true,
                "Checking for updates\u{2026}",
                None,
                false,
                false,
            ),
            (
                UpdateState::UpToDate,
                false,
                "Up to date",
                None,
                true,
                false,
            ),
            (
                UpdateState::NeedsNewerMacOs {
                    min_os: "16".to_owned(),
                },
                false,
                "A newer version needs macOS 16.",
                None,
                true,
                false,
            ),
            (offer(""), false, "Version 0.1.1 is ready", None, true, true),
            (
                offer("Fixes things.\nMore fixes."),
                false,
                "Version 0.1.1 is ready",
                Some("Fixes things.\nMore fixes."),
                true,
                true,
            ),
            // The offer is still there while something runs, but cannot be installed twice.
            (
                offer(""),
                true,
                "Version 0.1.1 is ready",
                None,
                false,
                false,
            ),
            (
                UpdateState::Downloading {
                    version: "0.1.1".to_owned(),
                    build: 1_001,
                },
                true,
                "Downloading\u{2026}",
                None,
                false,
                false,
            ),
            (
                UpdateState::Staged {
                    version: "0.1.1".to_owned(),
                    build: 1_001,
                },
                false,
                "Version 0.1.1 will be installed the next time you open Emblem",
                None,
                true,
                false,
            ),
            (
                UpdateState::Failed {
                    step: UpdateStep::Check,
                    why: UpdateFailure::Offline,
                },
                false,
                "Couldn't check for updates",
                Some("Couldn't reach the update server."),
                true,
                false,
            ),
            (
                UpdateState::Failed {
                    step: UpdateStep::Download,
                    why: UpdateFailure::BadHash,
                },
                false,
                "Couldn't download the update",
                Some("The download didn't match its checksum and was not installed."),
                true,
                false,
            ),
        ];
        for (state, busy, line, detail, can_check, install) in rows {
            let view = updates_view(&runtime(true, state.clone(), busy));
            assert_eq!(view.state_line, line, "{state:?}");
            assert_eq!(view.detail.as_deref(), detail, "{state:?}");
            assert_eq!(view.can_check, can_check, "{state:?} busy {busy}");
            assert_eq!(view.install, install, "{state:?} busy {busy}");
        }
    }

    #[test]
    fn auto_update_is_a_real_switch_under_updates_and_off_in_a_new_profile() {
        let json = default_json();
        let f = field("flags.auto_update");
        let r = row(f, &json);
        assert!(!r.dimmed);
        assert_eq!(r.control, Control::Switch { on: false });
        assert_eq!(f.section, Section::Updates);
        let mut on = json.clone();
        if let Some(flags) = on.get_mut("flags").and_then(Value::as_object_mut) {
            flags.insert("auto_update".to_owned(), Value::Bool(true));
        }
        assert_eq!(row(f, &on).control, Control::Switch { on: true });
        // The page lists an Updates heading, with the switch, and a search for it finds it there.
        let sections = visible("");
        let updates = sections
            .iter()
            .find(|(s, _)| *s == Section::Updates)
            .expect("an Updates heading");
        assert!(updates.1.iter().any(|f| f.key == "flags.auto_update"));
        assert_eq!(keys("automatically"), ["flags.auto_update"]);
        assert_eq!(Section::Updates.title(), "Updates");
    }

    /// Parity B-03 / G-13 / B-01: capabilities gate rows honestly on Windows so switches whose
    /// backend is missing show "Not available on Windows yet" and no live control, while working
    /// settings stay active with Windows-native copy and search matching.
    #[test]
    fn windows_availability_gates_unsupported_rows_and_adapts_copy() {
        let json = default_json();
        let win = Availability {
            inspector: false,
            passwords: false,
            script_socket: false,
            content_rules: false,
            pc: true,
        };
        let badge = crate::ui::os_copy::OsCopy::WINDOWS.settings_unavailable;
        assert_eq!(badge, "Not available on Windows yet");
        for key in [
            "flags.web_inspector",
            "flags.passwords",
            "script_socket",
            "shield",
            "shield_paused_hosts",
        ] {
            let r = row_with(field(key), &json, win);
            assert!(r.dimmed, "{key} must be dimmed without capability");
            assert_eq!(r.control, Control::Unavailable(badge), "{key}");
            assert!(r.notes.is_empty(), "{key} must suppress notes when dimmed");
        }
        // Working Windows switches stay live with PC copy.
        for key in [
            "flags.bookmarks_bar",
            "flags.float_on_leave",
            "flags.sidebar_hides",
            "flags.spaces",
            "flags.tab_switching",
        ] {
            let r = row_with(field(key), &json, win);
            assert!(!r.dimmed, "{key} must stay live on Windows");
            assert_eq!(r.control, Control::Switch { on: false }, "{key}");
        }
        // Windows search finds adapted shortcut wording ("Ctrl+S", "Ctrl+K", "PC").
        let win_keys = |q: &str| -> Vec<&'static str> {
            visible_for(q, true)
                .into_iter()
                .flat_map(|(_, fields)| fields)
                .map(|f| f.key)
                .collect()
        };
        assert_eq!(win_keys("Ctrl+S"), ["tabs_position", "flags.sidebar_hides"]);
        assert_eq!(win_keys("Ctrl+K"), ["flags.tab_switching"]);
        assert_eq!(win_keys("Credential Manager"), ["flags.passwords"]);
        // Updates OS label adapts to Windows when `pc == true`.
        let needs_os = runtime(
            true,
            UpdateState::NeedsNewerMacOs {
                min_os: "11".to_owned(),
            },
            false,
        );
        assert_eq!(
            updates_view_for(&needs_os, true).state_line,
            "A newer version needs Windows 11."
        );
        assert_eq!(
            updates_view_for(&needs_os, false).state_line,
            "A newer version needs macOS 11."
        );
        // `Availability::of` derives directly from BrowserState capabilities.
        let st = emblem_domain::BrowserState {
            has_inspector: false,
            has_sign_in_forms: false,
            content_rules_missing: true,
            ..emblem_domain::BrowserState::default()
        };
        let live = Availability::of(&st);
        assert!(!live.inspector && !live.passwords && !live.content_rules);
        assert_eq!(live.script_socket, crate::platform::HAS_SCRIPT_SOCKET);
        assert_eq!(live.pc, crate::ui::os_copy::IS_WINDOWS);
    }
}
