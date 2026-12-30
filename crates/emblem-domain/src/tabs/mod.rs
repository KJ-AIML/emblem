//! Tabs: what one tab is (`Tab`, `Life`, `Hold`), how the row of them is ordered and selected
//! (`strip`), and which of them keep a live web view (`lifecycle`, R1).

pub mod find_open;
pub mod lifecycle;
pub mod recent;
pub mod split;
pub mod strip;

use emblem_primitives::{Millis, ReplyId, SiteUrl, SurfaceId, TabId};
use serde::{Deserialize, Serialize};

use crate::Persistence;
use crate::dialogs::Dialog;
use crate::internal::InternalPage;
use crate::popups::BlockedPopup;

pub use find_open::find_open;
pub use lifecycle::{Pressure, Transition, on_select, tick};
pub use recent::recent_ring;
pub use split::{OnScreen, PAIR_EVEN, PAIR_MAX, PAIR_MIN, SplitAxis, TabPair};
pub use strip::{CLOSED_CAP, ClosedTab, Strip};

/// Who opened a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabOrigin {
    /// The person did.
    User,
    /// A script through `emblem-bench`.
    Bench,
}

/// Where a tab is in its life. Every tab is in exactly one state (R1), and only `Active` and
/// `Background` have a web view. A tab whose URL is one of the four internal pages
/// (`emblem://history`, `bookmarks`, `downloads`, `settings`) is `Internal`, and only it: a reader
/// (`emblem://reader?tab=N`) is a web view's tab (`Tab::is_reader`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Life {
    /// Restored and never opened: a URL and a title, no web view. Also a blank tab (no URL: ⌘T),
    /// which gets its view with its first navigation (`Tab::is_blank`).
    Record,
    /// On screen, with a web view: the selected tab of the strip on screen, and, in split view
    /// (#28, with the `split_view` flag on), its partner. At most two tabs (`BrowserState::on_screen`
    /// says which).
    Active,
    /// Off screen, with a web view that the web engine throttles.
    Background,
    /// Asleep: a snapshot and the engine's session state, no web view.
    Sleeping,
    /// The page's process died. `auto_reloaded` is true once the one automatic reload (R5) has
    /// been spent.
    Crashed { auto_reloaded: bool },
    /// An internal page the window draws (`emblem://history`, ...: `InternalPage::is_drawn`). It
    /// never has a web view: the lifecycle never wakes it or puts it to sleep, selected or not.
    Internal,
}

impl Life {
    /// Does a tab in this state have a web view?
    pub fn has_view(self) -> bool {
        matches!(self, Life::Active | Life::Background)
    }

    /// The life of a tab at `url` that has no web view and is not asleep or crashed: a new,
    /// restored or reopened tab. `Internal` for an internal page the window draws, `Record` for
    /// anything else, a reader (`emblem://reader?tab=N`) included: it is a web view's tab.
    pub fn dormant(url: Option<&SiteUrl>) -> Life {
        match url {
            Some(u) if u.is_internal() => match InternalPage::from_url(u) {
                Some(InternalPage::Reader { .. }) => Life::Record,
                // The four pages, and an `emblem:` URL that is no page at all (the window says
                // "Page Not Found"): drawn, never a web view.
                _ => Life::Internal,
            },
            _ => Life::Record,
        }
    }
}

/// Reasons to keep a tab awake that the page or the person set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hold {
    /// The page is playing audio (or in a call).
    pub audio: bool,
    /// The sound stopped: `audio` goes when the timer of this reply fires, unless it plays again
    /// first (a gap between two songs).
    pub quiet: Option<ReplyId>,
    /// The page uses the camera or the microphone, or may (a web engine that cannot say when a
    /// capture ends holds a page that was let use them until it loads another).
    pub capture: bool,
    /// What the page captures at this moment, as the web engine itself says (`WebEvent::InUse`):
    /// what the window shows. All `false` with `capture` on: the web engine cannot say (Windows).
    pub in_use: InUse,
    /// The page has form text that was not sent.
    pub form_dirty: bool,
    /// The page left the screen and was asked what it holds (`Effect::AskLiveWork`), and this
    /// question is not answered yet. Nobody knows, so it counts as held.
    pub asking: Option<ReplyId>,
    /// The person asked to keep this tab awake.
    pub keep_awake: bool,
}

/// What a page captures now (#80).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(default)]
pub struct InUse {
    pub camera: bool,
    pub microphone: bool,
    /// The screen or a window, which the person picked in the system's own picker.
    pub screen: bool,
}

impl InUse {
    pub fn any(self) -> bool {
        self.camera || self.microphone || self.screen
    }
}

impl Hold {
    /// Is any hold set?
    pub fn any(self) -> bool {
        self.audio || self.capture || self.form_dirty || self.asking.is_some() || self.keep_awake
    }

    /// What is left when the page itself is gone (another document, no view): what the person
    /// asked for, and nothing of what the page did.
    pub fn without_page(self) -> Hold {
        Hold {
            keep_awake: self.keep_awake,
            ..Hold::default()
        }
    }
}

/// Why a page could not be loaded (`Event::TabLoadFailed`). A closed set: the web engine maps its
/// own error codes to one of these, so no word of the engine's or the page's text ever reaches the
/// person; the window words each one in a fixed sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum LoadFailure {
    /// No server has that name (the name does not resolve).
    NotFound,
    /// The server refused the connection, or could not be connected to.
    Refused,
    /// The server did not answer in time.
    TimedOut,
    /// This computer is not connected to the internet.
    Offline,
    /// Any other reason the page could not be loaded.
    Other,
}

/// The last load of a tab failed before it became a page: the tab still shows the page it had.
/// Runtime only (see `Tab::failed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadFailed {
    /// The address that could not be loaded, when the web engine could read it. The window shows
    /// its host only.
    pub url: Option<SiteUrl>,
    pub why: LoadFailure,
    /// Which failure of this run it is (`BrowserState::load_failures`): the window says each one
    /// once, and tells two failures of the same address apart.
    pub serial: u64,
}

/// One tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub id: TabId,
    /// `None` for a new tab that has not loaded anything.
    pub url: Option<SiteUrl>,
    pub title: String,
    /// The name the person gave the tab (Rename Tab, P3e), shown instead of its title
    /// (`Tab::label`); `None` shows the title. Always cleaned (`clean_tab_name`). Kept in the
    /// session like the title; a duplicated tab starts without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The person muted the tab (`tab.mute`, #6): its page plays on and is not heard. The tab's, not
    /// the page's: it stays through navigations and sleep, and every view made for the tab gets it.
    /// Kept in the session like the name; a duplicated tab starts without it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
    pub pinned: bool,
    pub origin: TabOrigin,
    /// A private tab keeps nothing on disk (R4).
    pub private: bool,
    pub life: Life,
    /// The web view's surface; `Some` only while `life.has_view()`.
    pub surface: Option<SurfaceId>,
    /// When the tab was last on screen (see `Strip::touch`), or the engine last started a load in it
    /// (`Event::TabLoadBegan`); the sleep timer counts from here.
    pub last_used: Millis,
    pub hold: Hold,
    /// R5: the one automatic reload after a crash on screen has been spent on this view. Set by
    /// `Event::TabCrashReloaded`, cleared when the tab gets a new view (`Event::TabLife` with a
    /// surface: a person selected it, or it is new). Runtime only: the session does not keep it,
    /// and a restored, new or reopened tab starts with it clear.
    #[serde(default)]
    pub reload_spent: bool,
    /// The page is loading: a navigation, reload, history move or restore was accepted by the web
    /// engine, or the page navigated itself (`WebEvent::Committed`), and `LoadFinished` has not
    /// come yet. `tab.wait` answers at once for a tab that has a view and is not loading, so a
    /// load that ended before the call is not missed. Only a tab with a view is loading. Runtime
    /// only, like `reload_spent`: set and cleared by `Event::TabLoading` (and cleared by a
    /// `TabLife` without a view); the session does not keep it, and a new, restored or reopened
    /// tab starts with it clear.
    #[serde(default)]
    pub loading: bool,
    /// When the engine started the load in flight (`Event::TabLoadBegan`), until the page commits
    /// (`Event::Visited`) or the load ends. A clear of the history after it wins over that load's
    /// visit (`BrowserState::cleared_at`). Runtime only, like `loading`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_began: Option<Millis>,
    /// The pop-ups this tab's pages tried to open without a gesture (inv #9), oldest first, at
    /// most `popups::BLOCKED_CAP`. Runtime only: never in the session, cleared when the tab
    /// navigates (`Event::TabNavigated`) and when it is closed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked: Vec<BlockedPopup>,
    /// The tab whose page opened this one (a pop-up, a ⌘-click, a blocked pop-up opened from
    /// the list); `None` for a tab the person or a script opened. Only such a tab may be closed
    /// by its own page (`window.close()`, `WebEvent::CloseRequested`). Runtime only: the session
    /// does not keep it, and a reopened tab is the person's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opener: Option<TabId>,
    /// The dialogs waiting on this tab, oldest first, at most `dialogs::DIALOG_CAP` (`dialogs`).
    /// Only the selected tab's first one is shown. Runtime only: never in the session; cleared
    /// when the tab navigates, loses its view or is closed (the web engine answers what a page
    /// waits on then).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dialogs: Vec<Dialog>,
    /// How many times the tab was given a page (`Event::TabNavigated`: the person's navigation
    /// and each commit of the page itself). A reply that waits on the tab's page (reading mode)
    /// remembers it, and is stale when it has moved. Runtime only, like `loading`: the session
    /// does not keep it, and a new, restored or reopened tab starts at 0.
    #[serde(default)]
    pub navs: u32,
    /// The tab's page floats a video in a small window of its own (picture in picture, started by
    /// ⇧⌘P or by `float_on_leave`; `Event::PipChanged`). The sleeper never puts such a tab to
    /// sleep (R1: that would destroy its view, and the floating video with it). The flag is the
    /// engine's belief, kept from what Emblem started and what the page reports; **the web engine's
    /// own view of it is asked before the sleeper runs** (`WebEngine::pip_active`), so a page that
    /// swallows or forges the leave event, a video floated with the page's own controls, or a late
    /// answer cannot leave it wrong where it matters. Cleared when the floating window closes, when
    /// the page COMMITS another page (not when a navigation is only asked for, and not by a
    /// same-document one) and when the view goes (sleep, crash). Runtime only (R4 holds trivially):
    /// the session does not keep it, and a new, restored or reopened tab starts with it clear.
    #[serde(default)]
    pub pip: bool,
    /// The tab's last load failed before it became a page (`Event::TabLoadFailed`): a wrong
    /// address, a server that is down, no network. The window says so while the tab is selected.
    /// Cleared when the tab is given a page or starts another load (`TabNavigated`,
    /// `TabLoadBegan`) and when its view goes. Runtime only: never in the session, and a new,
    /// restored or reopened tab starts with it clear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<LoadFailed>,
}

impl Tab {
    /// A blank user tab with no web view (`Life::Record`), last used at `last_used`. The fields
    /// are public: set the rest on the value.
    pub fn new(id: TabId, last_used: Millis) -> Tab {
        Tab {
            id,
            url: None,
            title: String::new(),
            name: None,
            muted: false,
            pinned: false,
            origin: TabOrigin::User,
            private: false,
            life: Life::Record,
            surface: None,
            last_used,
            hold: Hold::default(),
            reload_spent: false,
            loading: false,
            load_began: None,
            blocked: Vec::new(),
            opener: None,
            dialogs: Vec::new(),
            navs: 0,
            pip: false,
            failed: None,
        }
    }

    /// Is this a blank tab: no address, and no web view because it has never had a page to show
    /// (`Life::Record`)? The window draws its new-tab page, and the engine makes it a view with
    /// its first navigation (`tab.navigate`, `field.submit`), not before (P6: ⌘T costs no web
    /// view). A pop-up a script wrote (`window.open('')` and `document.write`) has no address
    /// either, but it has the view its page made (`Active` or `Background`, and `opener` set), so it
    /// is not blank; nor is a crashed or sleeping tab, or an internal page.
    pub fn is_blank(&self) -> bool {
        self.life == Life::Record && self.url.is_none()
    }

    /// The tab a reader tab reads: the `N` of `emblem://reader?tab=N`; `None` for any other tab.
    pub fn reader_source(&self) -> Option<TabId> {
        match self.url.as_ref().and_then(InternalPage::from_url) {
            Some(InternalPage::Reader { tab }) => Some(tab),
            _ => None,
        }
    }

    /// Is this a reader tab (`emblem://reader?tab=N`)? It shows the reading page of tab `N` in a
    /// web view: it has a view, is put to sleep and woken like any tab, and keeps its page in
    /// `BrowserState::readers`. It is never `Life::Internal`.
    pub fn is_reader(&self) -> bool {
        self.reader_source().is_some()
    }

    /// Does the tab's page play sound at this moment, muted or not? Not in the gap after it stopped,
    /// which only keeps the tab awake (`Hold::quiet`).
    pub fn plays_sound(&self) -> bool {
        self.hold.audio && self.hold.quiet.is_none()
    }

    /// `Never` for a private tab and for a bench tab (R4), else `Always`.
    pub fn persistence(&self) -> Persistence {
        if self.private || self.origin == TabOrigin::Bench {
            Persistence::Never
        } else {
            Persistence::Always
        }
    }

    /// The URL's host, if the tab has a URL with one.
    pub fn host(&self) -> Option<&str> {
        self.url.as_ref().and_then(SiteUrl::host_str)
    }

    /// What the window calls the tab: the name the person gave it, else the page's title, else
    /// the host, else `""` (a blank tab: the window says "New Tab").
    pub fn label(&self) -> &str {
        if let Some(name) = self.name.as_deref() {
            return name;
        }
        if !self.title.trim().is_empty() {
            return &self.title;
        }
        self.host().unwrap_or("")
    }
}

/// The most characters a tab's name keeps (`clean_tab_name`).
pub const TAB_NAME_MAX: usize = 100;

/// Whether `c` is a character that draws nothing of its own or changes how the text around it is
/// laid out, so a name or a link's text must not carry it (P3e review F3): the format characters
/// (Unicode category Cf: the bidi embeddings, overrides and isolates U+202A-202E and U+2066-2069,
/// the direction marks U+200E/F and U+061C, the zero-width space, joiners and word joiner
/// U+200B-200D and U+2060, the byte-order mark U+FEFF, the soft hyphen, the invisible operators,
/// the tag characters and the rest of Cf) and the line and paragraph separators U+2028/2029 (Zl,
/// Zp). The control characters (Cc) are not in it: each caller says what becomes of them. The
/// table is Cf, Zl and Zp of Unicode 16. It is the one table of hidden characters: a space's
/// or profile's name and a menu row's title (`spaces::shown_text`, `spaces::clean_name`) use it too.
pub fn is_hidden_mark(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// A tab's name as typed, made fit to keep: control characters and hidden marks (`is_hidden_mark`)
/// removed, trimmed, at most `TAB_NAME_MAX` characters. `None` when nothing is left: an empty name
/// gives the title back.
pub fn clean_tab_name(raw: &str) -> Option<String> {
    let kept: String = raw
        .chars()
        .filter(|c| !c.is_control() && !is_hidden_mark(*c))
        .collect();
    let trimmed = kept.trim();
    if trimmed.is_empty() {
        return None;
    }
    let capped: String = trimmed.chars().take(TAB_NAME_MAX).collect();
    Some(capped.trim_end().to_owned())
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;

    /// A user tab with the given id, life and `last_used` (in ms).
    pub fn tab(id: u64, life: Life, last_used: u64) -> Tab {
        let mut t = Tab::new(TabId(id), Millis(last_used));
        t.life = life;
        t.surface = life.has_view().then_some(SurfaceId(id));
        t
    }

    pub fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    /// A strip of the given tabs, in order, with `selected` selected and no other change.
    pub fn strip(tabs: Vec<Tab>, selected: Option<u64>) -> Strip {
        Strip {
            tabs,
            selected: selected.map(TabId),
            closed: Vec::new(),
            splits: Vec::new(),
        }
    }

    /// The ids of the strip's tabs, in order.
    pub fn ids(strip: &Strip) -> Vec<u64> {
        strip.tabs.iter().map(|t| t.id.0).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn clean_tab_name_trims_drops_control_characters_and_caps_at_100() {
        assert_eq!(clean_tab_name("  Work  "), Some("Work".to_owned()));
        assert_eq!(clean_tab_name("a\u{7}b\tc\nd"), Some("abcd".to_owned()));
        assert_eq!(clean_tab_name(""), None);
        assert_eq!(clean_tab_name(" \t\n "), None);
        assert_eq!(clean_tab_name("\u{1b}"), None);
        let long = "é".repeat(150);
        let kept = clean_tab_name(&long).unwrap();
        assert_eq!(kept.chars().count(), TAB_NAME_MAX);
        assert_eq!(
            clean_tab_name(&"x".repeat(100)).unwrap().chars().count(),
            100
        );
        // Cut at 100, then the space the cut left at the end goes too.
        let spaced = format!("{} tail", "y".repeat(99));
        assert_eq!(clean_tab_name(&spaced), Some("y".repeat(99)));
    }

    /// P3e review F3: the characters that draw nothing or turn the text around them (bidi
    /// overrides and isolates, direction marks, zero-width and joiner characters, the line and
    /// paragraph separators, the other format characters) are dropped like the control ones; a
    /// name made only of them is no name.
    #[test]
    fn clean_tab_name_drops_bidi_zero_width_and_format_characters() {
        let hidden = [
            '\u{202A}',
            '\u{202B}',
            '\u{202C}',
            '\u{202D}',
            '\u{202E}',
            '\u{2066}',
            '\u{2067}',
            '\u{2068}',
            '\u{2069}',
            '\u{200E}',
            '\u{200F}',
            '\u{061C}',
            '\u{200B}',
            '\u{200C}',
            '\u{200D}',
            '\u{2060}',
            '\u{FEFF}',
            '\u{2028}',
            '\u{2029}',
            '\u{00AD}',
            '\u{2061}',
            '\u{206F}',
            '\u{FFF9}',
            '\u{E0001}',
            '\u{E0041}',
            '\u{1D173}',
        ];
        for c in hidden {
            assert!(is_hidden_mark(c), "{:04X}", u32::from(c));
            assert_eq!(clean_tab_name(&c.to_string()), None, "{:04X}", u32::from(c));
            assert_eq!(
                clean_tab_name(&format!("a{c}b")),
                Some("ab".to_owned()),
                "{:04X}",
                u32::from(c)
            );
        }
        let all: String = hidden.iter().collect();
        assert_eq!(clean_tab_name(&format!(" {all} ")), None);
        // Trimmed after the drop: a zero-width space at the edge leaves no space behind it.
        assert_eq!(
            clean_tab_name("\u{200B} Work \u{FEFF}"),
            Some("Work".to_owned())
        );
        // What draws stays: letters, marks, emoji with their variation selector, Thai.
        for kept in ["é", "e\u{301}", "\u{2764}\u{FE0F}", "งาน", "a b"] {
            assert_eq!(clean_tab_name(kept).as_deref(), Some(kept));
        }
        for c in ['a', ' ', '\u{301}', '\u{FE0F}', 'ง', '\u{A0}'] {
            assert!(!is_hidden_mark(c), "{:04X}", u32::from(c));
        }
    }

    #[test]
    fn label_is_the_name_then_the_title_then_the_host() {
        let mut t = tab(1, Life::Record, 0);
        assert_eq!(t.label(), "");
        t.url = Some(url("https://www.example.com/a"));
        assert_eq!(t.label(), "www.example.com");
        t.title = "  ".to_owned();
        assert_eq!(t.label(), "www.example.com", "a blank title is no title");
        t.title = "Example".to_owned();
        assert_eq!(t.label(), "Example");
        t.name = Some("Mine".to_owned());
        assert_eq!(t.label(), "Mine");
    }

    #[test]
    fn a_blank_tab_is_a_record_with_no_address_and_nothing_else_is() {
        // What `Tab::new` makes, and what a restored or reopened blank tab is.
        assert!(tab(1, Life::Record, 0).is_blank());
        let mut private = tab(2, Life::Record, 0);
        private.private = true;
        assert!(private.is_blank(), "a private blank tab is blank too");
        // An address makes it a page's tab, with or without a view.
        let mut page = tab(3, Life::Record, 0);
        page.url = Some(url("https://a.example/"));
        assert!(!page.is_blank());
        // A pop-up written by script (`window.open('')`): no address but the page's own view.
        let mut popup = tab(4, Life::Active, 0);
        popup.opener = Some(TabId(1));
        assert!(!popup.is_blank());
        let mut off_screen = tab(5, Life::Background, 0);
        off_screen.opener = Some(TabId(1));
        assert!(!off_screen.is_blank());
        // A crashed or sleeping tab, and an internal page, are not blank.
        assert!(
            !tab(
                6,
                Life::Crashed {
                    auto_reloaded: false
                },
                0
            )
            .is_blank()
        );
        assert!(!tab(7, Life::Sleeping, 0).is_blank());
        assert!(!tab(8, Life::Internal, 0).is_blank());
    }

    #[test]
    fn private_and_bench_tabs_never_persist() {
        let user = tab(1, Life::Record, 0);
        assert_eq!(user.persistence(), Persistence::Always);

        let mut private = tab(2, Life::Record, 0);
        private.private = true;
        assert_eq!(private.persistence(), Persistence::Never);

        let mut bench = tab(3, Life::Record, 0);
        bench.origin = TabOrigin::Bench;
        assert_eq!(bench.persistence(), Persistence::Never);

        // Both at once, and whatever the life or the hold.
        let mut both = tab(4, Life::Sleeping, 0);
        both.private = true;
        both.origin = TabOrigin::Bench;
        both.pinned = true;
        both.hold.keep_awake = true;
        assert_eq!(both.persistence(), Persistence::Never);
    }

    #[test]
    fn a_tab_round_trips_through_json() {
        let mut t = tab(
            7,
            Life::Crashed {
                auto_reloaded: true,
            },
            1234,
        );
        t.url = Some(url("https://example.com/a?b=1"));
        t.title = "Example".to_owned();
        t.pinned = true;
        t.hold.audio = true;
        t.reload_spent = true;
        t.loading = true;
        let json = serde_json::to_string(&t).unwrap();
        let back: Tab = serde_json::from_str(&json).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn a_tab_with_a_bad_scheme_does_not_load() {
        let mut v = serde_json::to_value(tab(1, Life::Record, 0)).unwrap();
        v["url"] = serde_json::Value::String("javascript:alert(1)".to_owned());
        assert!(serde_json::from_value::<Tab>(v).is_err());
    }

    #[test]
    fn life_names_on_the_wire() {
        let names: Vec<String> = [
            Life::Record,
            Life::Active,
            Life::Background,
            Life::Sleeping,
            Life::Crashed {
                auto_reloaded: false,
            },
            Life::Internal,
        ]
        .iter()
        .map(|l| serde_json::to_string(l).unwrap())
        .collect();
        assert_eq!(
            names,
            [
                r#""record""#,
                r#""active""#,
                r#""background""#,
                r#""sleeping""#,
                r#"{"crashed":{"auto_reloaded":false}}"#,
                r#""internal""#,
            ]
        );
    }

    #[test]
    fn a_tab_without_a_view_rests_as_a_record_or_an_internal_page() {
        assert_eq!(Life::dormant(None), Life::Record);
        assert_eq!(
            Life::dormant(Some(&url("https://example.com/"))),
            Life::Record
        );
        assert_eq!(
            Life::dormant(Some(&url("emblem://settings"))),
            Life::Internal
        );
    }

    #[test]
    fn a_reader_is_a_web_view_tab_and_never_an_internal_page() {
        // `emblem://reader?tab=N` is a tab that shows the reading page of tab N in a web view: it
        // rests as a record (no kept page to restore), never as `Internal`.
        let reader = url("emblem://reader?tab=3");
        assert_eq!(Life::dormant(Some(&reader)), Life::Record);
        let mut t = tab(4, Life::Active, 0);
        assert!(!t.is_reader());
        t.url = Some(reader);
        assert!(t.is_reader());
        // The four drawn pages are not readers, and a reader without its tab is no page at all.
        for u in [
            "emblem://history",
            "emblem://settings",
            "https://a.example/",
        ] {
            t.url = Some(url(u));
            assert!(!t.is_reader(), "{u}");
        }
        t.url = None;
        assert!(!t.is_reader());
    }

    #[test]
    fn navs_counts_the_pages_a_tab_has_been_given() {
        let mut t = tab(1, Life::Active, 0);
        assert_eq!(t.navs, 0);
        t.navs = 5;
        let back: Tab = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back, t);
        // A tab from before the field existed reads as 0.
        let mut v = serde_json::to_value(tab(1, Life::Record, 0)).unwrap();
        v.as_object_mut().unwrap().remove("navs");
        assert_eq!(serde_json::from_value::<Tab>(v).unwrap().navs, 0);
    }

    #[test]
    fn only_active_and_background_have_a_view() {
        assert!(Life::Active.has_view());
        assert!(Life::Background.has_view());
        assert!(!Life::Record.has_view());
        assert!(!Life::Internal.has_view());
        assert!(!Life::Sleeping.has_view());
        assert!(
            !Life::Crashed {
                auto_reloaded: false
            }
            .has_view()
        );
    }

    #[test]
    fn hold_any_sees_each_flag() {
        assert!(!Hold::default().any());
        for hold in [
            Hold {
                audio: true,
                ..Hold::default()
            },
            Hold {
                capture: true,
                ..Hold::default()
            },
            Hold {
                form_dirty: true,
                ..Hold::default()
            },
            Hold {
                asking: Some(ReplyId(3)),
                ..Hold::default()
            },
            Hold {
                keep_awake: true,
                ..Hold::default()
            },
        ] {
            assert!(hold.any());
        }
        // The timer of a sound that stopped holds nothing by itself: `audio` does until it fires.
        assert!(
            !Hold {
                quiet: Some(ReplyId(3)),
                ..Hold::default()
            }
            .any()
        );
    }

    #[test]
    fn host_is_the_urls_host() {
        let mut t = tab(1, Life::Record, 0);
        assert_eq!(t.host(), None);
        t.url = Some(url("https://Meet.Example/room"));
        assert_eq!(t.host(), Some("meet.example"));
        t.url = Some(url("about:blank"));
        assert_eq!(t.host(), None);
    }
}
