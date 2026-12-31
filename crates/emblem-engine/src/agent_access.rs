//! Agent access to the real profile (ADR-010, `emblem-mcp` Phase 3): the modes an approved agent
//! session can hold and which commands each mode allows.
//!
//! An agent session is approved by the person in Emblem's own UI (ADR-010 decision 3); the app
//! then calls the engine with [`Call::script_for_agent`](crate::Call::script_for_agent), which
//! carries an [`AgentGrant`]. `Engine::execute` checks every such call against [`permits`] before
//! anything else of the command runs, in one place, so no command can forget the check. A test
//! world is untouched (ADR-009). Without a grant, a script call on the real profile behaves as it
//! did before Phase 3 (the person's own script socket opt-in; `agent.*` stays refused).
//!
//! The table is an allow-list: a command that is not in it is refused to every agent session,
//! whatever its mode, so a new command never slips through by default.
//!
//! **Origin grants** (ADR-010 decision 4, MCP 3d-i). An approved session may read and navigate
//! anywhere its mode allows, but a command that changes a page from inside it
//! (`PAGE_ACT_COMMANDS`) needs an `act` grant on the target tab's origin, and developer tools
//! (`PAGE_DEV_COMMANDS`) a `dev` grant (`origin_need`). The browser-level tab commands
//! (`BROWSER_COMMANDS`) need none. The person grants an origin through the prompt that
//! `agent.requestOrigin` asks for; the engine keeps each session's `SessionOrigins` in memory and
//! checks them next to `permits`, in the same place.
//!
//! **Space scope** (ADR-010 decision 4, MCP 3d-ii). Each approved session may use a set of spaces,
//! fixed when the person approves it: the profile's Agent Space (made then if there is none, signed
//! out of everything) and the person's spaces the person turned on in the sheet. The engine keeps
//! it beside the session's origins (`Engine::agent_scope_of`) and drops it with them. A tab of any
//! other space is to the session what a private tab is: not listed, not targetable, not grantable
//! (`cmds::hidden_from_script`, `cmds::target`, `Engine::check_origin`). A session the engine holds
//! no scope for may use no space.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use emblem_blueprint::Settings;
use emblem_domain::Pressure;
use emblem_domain::consequence::DataBudget;
use emblem_domain::high_risk::{Category, site_of};
use emblem_primitives::{Millis, TabId, WebOrigin};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What an approved agent session may do (ADR-010 decision 2), weakest first: each mode allows
/// everything the one before it does.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum AgentMode {
    /// Read-only tools.
    Observe,
    /// `Observe`, plus actions on pages and tabs (origin grants and confirmations: later slices).
    Act,
    /// `Act`, plus debugging: console, request bodies, page-world hooks.
    Dev,
}

impl AgentMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            AgentMode::Observe => "observe",
            AgentMode::Act => "act",
            AgentMode::Dev => "dev",
        }
    }
}

/// The kind of a command an agent may call: the least mode that allows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentClass {
    /// Reads the page or the tabs.
    Read,
    /// Changes a page or the tabs.
    Mutate,
    /// Debugging that can see more of a page than a person would.
    Dev,
}

impl AgentClass {
    /// The least mode that allows this class.
    pub const fn needs(self) -> AgentMode {
        match self {
            AgentClass::Read => AgentMode::Observe,
            AgentClass::Mutate => AgentMode::Act,
            AgentClass::Dev => AgentMode::Dev,
        }
    }
}

/// An approved agent session, as the app hands it to the engine with each call on that
/// connection. Only the app builds one, after the person approved the session in Emblem's own UI;
/// a script never names its own grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentGrant {
    session: u64,
    mode: AgentMode,
}

impl AgentGrant {
    /// The grant of the approved session `session` in `mode`.
    pub const fn approved(session: u64, mode: AgentMode) -> AgentGrant {
        AgentGrant { session, mode }
    }

    pub const fn session(&self) -> u64 {
        self.session
    }

    pub const fn mode(&self) -> AgentMode {
        self.mode
    }
}

/// What the person can see anyway, read through the isolated world (`AgentClass::Read`).
/// `agent.requestOrigin` is here so that any session may ask; what it may be granted is its own
/// check.
const READ_COMMANDS: [&str; 15] = [
    "agent.capabilities",
    "agent.requestSession",
    "agent.requestOrigin",
    "agent.snapshot",
    "agent.findRefs",
    "agent.waitFor",
    "agent.pageInfo",
    "agent.storage",
    "agent.networkRequests",
    "window.probe",
    "page.text",
    "page.screenshot",
    "page.find",
    "page.findEnd",
    "tab.wait",
];

/// Commands that change a page from inside it (`AgentClass::Mutate`): they need an `act` grant on
/// the target tab's origin (ADR-010 decision 4).
pub const PAGE_ACT_COMMANDS: [&str; 3] = ["agent.act", "agent.fillForm", "agent.handleDialog"];

/// Commands that change the browser, not a page (`AgentClass::Mutate`): no origin grant. A
/// session may open, navigate, select and close tabs anywhere it could before.
pub const BROWSER_COMMANDS: [&str; 7] = [
    "tab.new",
    "tab.navigate",
    "tab.close",
    "tab.select",
    "tab.back",
    "tab.forward",
    "tab.reload",
];

/// Debugging (`AgentClass::Dev`): console text, request and response bodies, hooks in the page's
/// own world. They need a `dev` grant on the target tab's origin.
pub const PAGE_DEV_COMMANDS: [&str; 3] = [
    "agent.consoleMessages",
    "agent.networkRequest",
    "agent.enableShim",
];

/// The class of command `id` for an agent session, or `None` when no agent session may call it.
pub fn class_of(id: &str) -> Option<AgentClass> {
    if READ_COMMANDS.contains(&id) {
        Some(AgentClass::Read)
    } else if PAGE_ACT_COMMANDS.contains(&id) || BROWSER_COMMANDS.contains(&id) {
        Some(AgentClass::Mutate)
    } else if PAGE_DEV_COMMANDS.contains(&id) {
        Some(AgentClass::Dev)
    } else {
        None
    }
}

/// The level of an origin grant (ADR-010 decision 4): `act` lets a session change pages of the
/// origin, `dev` also lets it use developer tools on them. A `dev` grant covers `act`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum OriginLevel {
    Act,
    Dev,
}

impl OriginLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            OriginLevel::Act => "act",
            OriginLevel::Dev => "dev",
        }
    }
}

/// The origin grant a call of `id` needs on its target tab's origin: `act` for a command that
/// changes a page from inside it, `dev` for developer tools, `None` for everything else (reads,
/// and the browser-level tab commands).
pub fn origin_need(id: &str) -> Option<OriginLevel> {
    if PAGE_ACT_COMMANDS.contains(&id) {
        Some(OriginLevel::Act)
    } else if PAGE_DEV_COMMANDS.contains(&id) {
        Some(OriginLevel::Dev)
    } else {
        None
    }
}

/// Is `origin` in a `dev` session's `dev` set from the start? `localhost`, `127.0.0.1`, `[::1]`
/// on any port, and any host under `.test`, over http or https (ADR-010 decision 2). Not
/// `localhost.evil.com`, and not `test.example.com`.
pub fn dev_by_default(origin: &WebOrigin) -> bool {
    let host = origin.host();
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
        || host
            .strip_suffix(".test")
            .is_some_and(|name| !name.is_empty() && !name.ends_with('.'))
}

/// The most origins a session's `read` set keeps. It gates nothing in 3d-i (3e's exfiltration
/// rule reads it, and an origin missing from it is the cautious answer there), so a session that
/// visits more sites keeps the first ones rather than growing without bound.
pub const MAX_READ_ORIGINS: usize = 1_024;

/// One approved session's origins (ADR-010 decision 4), held by the engine in memory only: never
/// stored, never sent anywhere, dropped when the session ends.
/// - `read`: every origin the session navigated to or read, recorded as it goes. It gates nothing
///   yet; 3e's exfiltration rule and 3f's audit read it.
/// - `act`: origins the person allowed it to change pages on (the grant prompt).
/// - `dev`: origins the person allowed developer tools on; on a `dev` session `dev_by_default`
///   origins are in it from the start. A `dev` grant covers `act`.
/// - `budget`: the data its navigations, new tabs and link clicks carried out unasked, per site
///   and in all (ADR-011, `emblem_domain::consequence::DataBudget`).
/// - `full`: the person gave the session **Full access** (ADR-015): every origin counts as granted
///   at what its mode allows. `proved`: the high-risk sites it may use, each after Touch ID.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionOrigins {
    read: BTreeSet<WebOrigin>,
    act: BTreeSet<WebOrigin>,
    dev: BTreeSet<WebOrigin>,
    budget: DataBudget,
    full: bool,
    proved: BTreeSet<(String, &'static str)>,
}

impl SessionOrigins {
    /// Does a session in `mode` with these origins hold `level` on `origin`? `dev` needs a `dev`
    /// session; on one, the dev defaults count for both levels.
    pub fn allows(&self, mode: AgentMode, origin: &WebOrigin, level: OriginLevel) -> bool {
        if self.full {
            return match level {
                OriginLevel::Dev => mode == AgentMode::Dev,
                OriginLevel::Act => mode >= AgentMode::Act,
            };
        }
        let dev = mode == AgentMode::Dev && (self.dev.contains(origin) || dev_by_default(origin));
        match level {
            OriginLevel::Dev => dev,
            OriginLevel::Act => dev || self.act.contains(origin),
        }
    }

    /// The person allowed `level` on `origin`.
    pub fn grant(&mut self, origin: WebOrigin, level: OriginLevel) {
        match level {
            OriginLevel::Act => self.act.insert(origin),
            OriginLevel::Dev => self.dev.insert(origin),
        };
    }

    /// The session navigated to or read a page of `origin` (up to `MAX_READ_ORIGINS`).
    pub fn saw(&mut self, origin: WebOrigin) {
        if self.read.len() < MAX_READ_ORIGINS {
            self.read.insert(origin);
        }
    }

    /// The origins the session navigated to or read.
    pub fn read(&self) -> &BTreeSet<WebOrigin> {
        &self.read
    }

    /// The origins the person granted the session from the prompt, `act` or `dev` (ADR-010
    /// decision 4): the only ones the exfiltration budget exempts (ADR-011). Never an origin the
    /// session only read, and never a `dev` session's defaults (`dev_by_default`), which nobody
    /// granted from a prompt.
    pub fn granted(&self) -> BTreeSet<WebOrigin> {
        self.act.union(&self.dev).cloned().collect()
    }

    /// Does the session have Full access (ADR-015)?
    pub fn full(&self) -> bool {
        self.full
    }

    /// The person gave it Full access, or Settings took it away: then it asks as any other session
    /// does, and what was proved counts for nothing.
    pub fn set_full(&mut self, full: bool) {
        self.full = full;
        if !full {
            self.proved.clear();
        }
    }

    /// The person allowed the high-risk site of `origin`, of the kind `category`, with Touch ID
    /// (ADR-015). It covers the site's other hosts of that kind: mail.google.com is not
    /// pay.google.com.
    pub fn prove_site(&mut self, origin: &WebOrigin, category: Category) {
        self.proved.insert(site_key(origin, category));
    }

    /// May the session use the high-risk site of `origin` without another question?
    pub fn proved_site(&self, origin: &WebOrigin, category: Category) -> bool {
        self.proved.contains(&site_key(origin, category))
    }

    /// The session's exfiltration budget (ADR-011).
    pub fn budget(&self) -> &DataBudget {
        &self.budget
    }

    pub fn budget_mut(&mut self) -> &mut DataBudget {
        &mut self.budget
    }
}

/// A high-risk site as `SessionOrigins` keeps it: its registrable domain (or its host, when it has
/// none) and the kind of site it is.
fn site_key(origin: &WebOrigin, category: Category) -> (String, &'static str) {
    (site_of(origin).to_owned(), category.site_words())
}

/// The commands that look into a page or act on it. Under Full access (ADR-015) the first of these on
/// a bank's, an email's or a health site asks the person.
pub fn uses_page(id: &str) -> bool {
    match class_of(id) {
        Some(AgentClass::Read) => !matches!(
            id,
            "agent.capabilities"
                | "agent.requestSession"
                | "agent.requestOrigin"
                | "window.probe"
                | "tab.wait"
        ),
        Some(AgentClass::Mutate) => PAGE_ACT_COMMANDS.contains(&id),
        Some(AgentClass::Dev) => true,
        None => false,
    }
}

/// The most calls an agent session may make in any second (ADR-011 decision 2).
pub const MAX_CALLS_PER_SECOND: usize = 20;

/// The most calls an agent session may make in any minute (ADR-011 decision 2).
pub const MAX_CALLS_PER_MINUTE: usize = 600;

const SECOND_MS: u64 = 1_000;
const MINUTE_MS: u64 = 60_000;

/// One approved session's call rate (ADR-011 decision 2), held by the engine in memory beside its
/// origins: the times of the calls it let through in the last minute, oldest first, at most
/// `MAX_CALLS_PER_MINUTE`. A call refused for its rate is not one of them, so the limit lifts once
/// the window has passed, however hard the session keeps knocking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallRate {
    recent: VecDeque<u64>,
}

impl CallRate {
    /// May the session make a call at `now` (the engine's clock, in ms)? `true` counts it. Past 20
    /// in the last second (`now - 999 ..= now`) or 600 in the last minute, `false`. A clock that
    /// went back forgets what it held (the times no longer say anything about the window).
    pub fn admit(&mut self, now: u64) -> bool {
        if self.recent.back().is_some_and(|&t| t > now) {
            self.recent.clear();
        }
        while self
            .recent
            .front()
            .is_some_and(|&t| now.saturating_sub(t) >= MINUTE_MS)
        {
            self.recent.pop_front();
        }
        let in_second = self
            .recent
            .iter()
            .rev()
            .take_while(|&&t| now.saturating_sub(t) < SECOND_MS)
            .count();
        if in_second >= MAX_CALLS_PER_SECOND || self.recent.len() >= MAX_CALLS_PER_MINUTE {
            return false;
        }
        self.recent.push_back(now);
        true
    }
}

/// Why a call of `id` on `origin` is refused for want of a grant: the sentence names the origin,
/// the level and the command to call.
pub fn missing_grant(id: &str, origin: &WebOrigin, level: OriginLevel) -> String {
    format!(
        "`{id}` on {origin} needs {} {} grant: call agent.requestOrigin",
        if level == OriginLevel::Act { "an" } else { "a" },
        level.as_str()
    )
}

/// On the real profile, does a script call to `id` that carries **no** grant need one?
/// `agent_access` and `script_socket` are the two settings that open the socket there.
/// - `agent.capabilities` and `agent.requestSession` never do: they are how a session starts.
/// - Every other `agent.*` command always does (ADR-010 decision 1).
/// - Any other command does when the socket is open only for agents (`script_socket` off): the
///   person's own script socket (`emblem-bench`) is unchanged when they turned it on themselves.
pub fn needs_session(id: &str, agent_access: bool, script_socket: bool) -> bool {
    match id {
        "agent.capabilities" | "agent.requestSession" => false,
        _ if id.starts_with("agent.") => true,
        _ => agent_access && !script_socket,
    }
}

/// Does `grant` allow command `id`? `Err` says why not, in a sentence for the agent.
pub fn permits(grant: &AgentGrant, id: &str) -> Result<(), String> {
    let Some(class) = class_of(id) else {
        return Err(format!("`{id}` is not available to agent sessions"));
    };
    if grant.mode >= class.needs() {
        Ok(())
    } else {
        Err(format!(
            "`{id}` needs an agent session in {} mode; this one is {}",
            class.needs().as_str(),
            grant.mode.as_str()
        ))
    }
}

/// How long a tab a live session worked in stays awake after the session's last call there: as long
/// as a session may go without a call. An agent thinks between two calls, and a tab that slept
/// meanwhile has lost its page.
pub const AT_WORK_MS: u64 = 30 * MINUTE_MS;

/// The same under a memory warning, and when memory is critical: then only a tab that is being
/// worked in right now.
pub const AT_WORK_WARNING_MS: u64 = 5 * MINUTE_MS;
pub const AT_WORK_CRITICAL_MS: u64 = MINUTE_MS;

/// When a session last worked in a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Worked {
    session: u64,
    /// The session has not ended.
    live: bool,
    at: Millis,
}

/// The tabs agent sessions work in. A session's call is use of the tab, as the person's own is
/// (`Tab::last_used`, which only the person's side sets): the sleeper leaves such a tab alone, also
/// when the person goes to another tab or space. In memory only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentTabs(BTreeMap<TabId, Worked>);

impl AgentTabs {
    /// `session` read or acted on `tab` at `now`.
    pub fn worked(&mut self, session: u64, tab: TabId, now: Millis) {
        self.0.insert(
            tab,
            Worked {
                session,
                live: true,
                at: now,
            },
        );
    }

    /// `session` is over: its tabs count as used until its last call there, and no longer than any
    /// other tab does.
    pub fn ended(&mut self, session: u64) {
        for worked in self.0.values_mut().filter(|w| w.session == session) {
            worked.live = false;
        }
    }

    /// Forgets the tabs that `open` says are gone.
    pub fn keep(&mut self, open: impl Fn(TabId) -> bool) {
        self.0.retain(|tab, _| open(*tab));
    }

    /// Every tab is forgotten (another profile).
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Must `tab` stay awake at `now` for the agent that works in it?
    pub fn keeps_awake(&self, tab: TabId, now: Millis, s: &Settings, pressure: Pressure) -> bool {
        let Some(worked) = self.0.get(&tab) else {
            return false;
        };
        let own = match pressure {
            Pressure::Normal => s.sleep_after_ms,
            Pressure::Warning => s.pressure_warning_ms.min(s.sleep_after_ms),
            Pressure::Critical => 0,
        };
        let within = match pressure {
            _ if !worked.live => own,
            Pressure::Normal => own.max(AT_WORK_MS),
            Pressure::Warning => own.max(AT_WORK_WARNING_MS),
            Pressure::Critical => AT_WORK_CRITICAL_MS,
        };
        // A clock that went back says nothing about how long ago it was.
        now.0
            .checked_sub(worked.at.0)
            .is_none_or(|ago| ago < within)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tab a session works in stays awake between its calls, less long when memory is tight, and
    /// like any other tab once the session is over.
    #[test]
    fn a_tab_an_agent_works_in_stays_awake_between_its_calls() {
        let s = Settings::default();
        let (tab, other) = (TabId(7), TabId(8));
        let mut tabs = AgentTabs::default();
        tabs.worked(3, tab, Millis(1_000));
        let awake = |tabs: &AgentTabs, after: u64, pressure| {
            tabs.keeps_awake(tab, Millis(1_000 + after), &s, pressure)
        };
        for (pressure, within) in [
            (Pressure::Normal, AT_WORK_MS),
            (Pressure::Warning, AT_WORK_WARNING_MS),
            (Pressure::Critical, AT_WORK_CRITICAL_MS),
        ] {
            assert!(awake(&tabs, within - 1, pressure), "{pressure:?}");
            assert!(!awake(&tabs, within, pressure), "{pressure:?}");
        }
        assert!(!tabs.keeps_awake(other, Millis(1_000), &s, Pressure::Normal));
        // Another session's end changes nothing.
        tabs.ended(9);
        assert!(awake(&tabs, s.sleep_after_ms, Pressure::Normal));
        // Its own: the page it left stays as long as one the person left.
        tabs.ended(3);
        assert!(awake(&tabs, s.sleep_after_ms - 1, Pressure::Normal));
        assert!(!awake(&tabs, s.sleep_after_ms, Pressure::Normal));
        assert!(!awake(&tabs, 0, Pressure::Critical));
        // Closed: forgotten.
        tabs.keep(|t| t != tab);
        assert_eq!(tabs, AgentTabs::default());
    }

    /// ADR-015: a proved site covers its other hosts of the same kind, no other kind of site under
    /// the same domain, and no other domain; losing Full access forgets it.
    #[test]
    fn a_proved_site_is_one_domain_and_one_kind() {
        let at = |s: &str| {
            emblem_primitives::SiteUrl::parse(s)
                .unwrap()
                .web_origin()
                .unwrap()
        };
        let mut held = SessionOrigins::default();
        held.set_full(true);
        held.prove_site(&at("https://mail.google.com/"), Category::Email);
        assert!(held.proved_site(&at("https://mail.google.com/u/1"), Category::Email));
        assert!(!held.proved_site(&at("https://pay.google.com/"), Category::Listed));
        assert!(!held.proved_site(&at("https://mail.proton.me/"), Category::Email));
        held.prove_site(&at("https://www.paypal.com/"), Category::Money);
        assert!(held.proved_site(&at("https://checkout.paypal.com/"), Category::Money));
        held.set_full(false);
        assert!(!held.proved_site(&at("https://mail.google.com/"), Category::Email));
    }

    /// ADR-011 decision 2: 20 calls in any second, 600 in any minute; a refused call does not
    /// count; the window slides; a clock that went back starts afresh.
    #[test]
    fn a_session_makes_at_most_20_calls_a_second_and_600_a_minute() {
        let mut r = CallRate::default();
        for _ in 0..20 {
            assert!(r.admit(5_000));
        }
        assert!(!r.admit(5_000), "the 21st in the same millisecond");
        assert!(!r.admit(5_999), "still within the second");
        for _ in 0..1_000 {
            assert!(!r.admit(5_500), "knocking does not extend the window");
        }
        assert!(r.admit(6_000), "a second after the first 20");
        // Spread out: 10 a second for a minute is 600, then the minute is full.
        let mut m = CallRate::default();
        let mut t = 0;
        for _ in 0..600 {
            assert!(m.admit(t), "at {t}");
            t += 100;
        }
        assert_eq!(t, 60_000);
        // The first call (at 0) left the window at 60,000.
        assert!(m.admit(t));
        assert!(!m.admit(t + 50), "600 in the last minute again");
        assert!(m.admit(t + 200), "the call at 100 and 200 left the window");
        // A minute's worth at once is capped by the second first.
        let mut burst = CallRate::default();
        let admitted = (0..600).filter(|_| burst.admit(1_000)).count();
        assert_eq!(admitted, MAX_CALLS_PER_SECOND);
        // The clock went back: what it held says nothing now.
        let mut back = CallRate::default();
        for _ in 0..20 {
            assert!(back.admit(90_000));
        }
        assert!(back.admit(10_000));
    }

    /// ADR-011: only what the person granted is exempt from the budget, never what the session read
    /// and never a dev session's defaults.
    #[test]
    fn only_granted_origins_are_exempt() {
        let o = |s: &str| {
            emblem_primitives::SiteUrl::parse(s)
                .unwrap()
                .web_origin()
                .unwrap()
        };
        let mut s = SessionOrigins::default();
        s.saw(o("https://read.example/"));
        s.grant(o("https://shop.example/"), OriginLevel::Act);
        s.grant(o("http://localhost:4000/"), OriginLevel::Dev);
        assert_eq!(
            s.granted(),
            BTreeSet::from([o("https://shop.example/"), o("http://localhost:4000/")])
        );
        assert!(s.allows(AgentMode::Dev, &o("http://127.0.0.1:9/"), OriginLevel::Dev));
        assert!(!s.granted().contains(&o("http://127.0.0.1:9/")));
        assert_eq!(s.budget(), &DataBudget::default());
    }

    #[test]
    fn modes_are_ordered_and_each_allows_the_one_before() {
        assert!(AgentMode::Observe < AgentMode::Act && AgentMode::Act < AgentMode::Dev);
        let observe = AgentGrant::approved(1, AgentMode::Observe);
        let act = AgentGrant::approved(1, AgentMode::Act);
        let dev = AgentGrant::approved(1, AgentMode::Dev);
        for (id, o, a, d) in [
            ("agent.snapshot", true, true, true),
            ("page.text", true, true, true),
            ("agent.act", false, true, true),
            ("tab.navigate", false, true, true),
            ("agent.networkRequest", false, false, true),
            ("agent.enableShim", false, false, true),
        ] {
            assert_eq!(permits(&observe, id).is_ok(), o, "observe {id}");
            assert_eq!(permits(&act, id).is_ok(), a, "act {id}");
            assert_eq!(permits(&dev, id).is_ok(), d, "dev {id}");
        }
    }

    #[test]
    fn a_command_not_in_the_table_is_refused_to_every_mode() {
        for id in [
            "settings.set",
            "settings.setForTest",
            "vault.list",
            "bookmark.addForTest",
            "history.clearForTest",
            "profile.switch",
            "tab.newPrivate",
            "download.startForTest",
            "no.such",
        ] {
            assert_eq!(class_of(id), None, "{id}");
            let err = permits(&AgentGrant::approved(9, AgentMode::Dev), id).unwrap_err();
            assert!(err.contains("not available to agent sessions"), "{err}");
        }
    }

    #[test]
    fn without_a_grant_only_the_session_start_is_open_on_the_real_profile() {
        for (agent_access, script_socket) in [(true, false), (true, true), (false, true)] {
            assert!(!needs_session(
                "agent.capabilities",
                agent_access,
                script_socket
            ));
            assert!(!needs_session(
                "agent.requestSession",
                agent_access,
                script_socket
            ));
            assert!(needs_session("agent.snapshot", agent_access, script_socket));
            assert!(needs_session("agent.act", agent_access, script_socket));
        }
        // The socket open only for agents: everything else needs a session too.
        assert!(needs_session("tab.new", true, false));
        assert!(needs_session("page.text", true, false));
        // The person's own script socket: as before Phase 3.
        assert!(!needs_session("tab.new", true, true));
        assert!(!needs_session("tab.new", false, true));
    }

    fn origin(s: &str) -> WebOrigin {
        emblem_primitives::SiteUrl::parse(s)
            .unwrap()
            .web_origin()
            .unwrap()
    }

    /// ADR-010 decision 4: every command an agent session may call that changes something (Mutate)
    /// or debugs (Dev) is in exactly one row of the origin table: inside a page (`act`), the
    /// browser (no grant), or developer tools (`dev`). Checked over the whole registry, so a new
    /// Mutate or Dev command can't be left out.
    #[test]
    fn every_mutate_and_dev_command_is_in_exactly_one_origin_row() {
        let registry = crate::Registry::build(crate::cmds::all()).unwrap();
        let mut seen = 0;
        for spec in registry.iter() {
            let id = spec.id();
            let rows = [
                PAGE_ACT_COMMANDS.contains(&id),
                BROWSER_COMMANDS.contains(&id),
                PAGE_DEV_COMMANDS.contains(&id),
            ];
            let in_rows = rows.iter().filter(|r| **r).count();
            match class_of(id) {
                Some(AgentClass::Mutate | AgentClass::Dev) => {
                    assert_eq!(in_rows, 1, "{id}");
                    seen += 1;
                }
                Some(AgentClass::Read) | None => assert_eq!(in_rows, 0, "{id}"),
            }
        }
        assert_eq!(
            seen,
            PAGE_ACT_COMMANDS.len() + BROWSER_COMMANDS.len() + PAGE_DEV_COMMANDS.len(),
            "every row names a registered command"
        );
        // Each row's class: the dev row is Dev, the other two Mutate.
        for id in PAGE_DEV_COMMANDS {
            assert_eq!(class_of(id), Some(AgentClass::Dev), "{id}");
            assert_eq!(origin_need(id), Some(OriginLevel::Dev), "{id}");
        }
        for id in PAGE_ACT_COMMANDS {
            assert_eq!(class_of(id), Some(AgentClass::Mutate), "{id}");
            assert_eq!(origin_need(id), Some(OriginLevel::Act), "{id}");
        }
        for id in BROWSER_COMMANDS {
            assert_eq!(class_of(id), Some(AgentClass::Mutate), "{id}");
            assert_eq!(origin_need(id), None, "{id}");
        }
        // Reads need no grant, and any session may ask for one.
        for id in ["agent.snapshot", "page.text", "agent.requestOrigin"] {
            assert_eq!(class_of(id), Some(AgentClass::Read), "{id}");
            assert_eq!(origin_need(id), None, "{id}");
        }
        // Every origin-gated command names its tab with `id`, which the central gate reads, and so
        // does `agent.requestOrigin`, like every other agent command.
        for id in PAGE_ACT_COMMANDS
            .iter()
            .chain(&PAGE_DEV_COMMANDS)
            .chain(&["agent.requestOrigin"])
        {
            let spec = registry.get(id).unwrap();
            let schema = serde_json::to_value(spec.params_schema()).unwrap();
            let required = schema["required"].as_array().cloned().unwrap_or_default();
            assert!(
                required.contains(&serde_json::json!("id")),
                "{id}: {schema}"
            );
        }
    }

    /// A dev session starts with localhost, 127.0.0.1, [::1] (any port) and `*.test` in its `dev`
    /// set; look-alike hosts are not.
    #[test]
    fn the_dev_defaults_are_local_hosts_and_dot_test() {
        for yes in [
            "http://localhost/",
            "http://localhost:3000/",
            "https://localhost:8443/",
            "http://127.0.0.1:5173/",
            "http://[::1]:8080/",
            "http://app.test/",
            "https://a.b.test:444/",
        ] {
            assert!(dev_by_default(&origin(yes)), "{yes}");
        }
        for no in [
            "http://localhost.evil.com/",
            "https://test.example.com/",
            "http://example.com/",
            "http://127.0.0.2/",
            "http://evil.com/.test",
            "http://testing/",
            "http://my-test/",
        ] {
            assert!(!dev_by_default(&origin(no)), "{no}");
        }
    }

    /// Grants: act covers act only; dev covers both but only in a dev session; the dev defaults
    /// count only in a dev session; one origin never covers another (host, port or scheme).
    #[test]
    fn grants_cover_their_origin_and_level_only() {
        let a = origin("https://a.example/");
        let mut s = SessionOrigins::default();
        assert!(!s.allows(AgentMode::Act, &a, OriginLevel::Act));
        s.grant(a.clone(), OriginLevel::Act);
        assert!(s.allows(AgentMode::Act, &a, OriginLevel::Act));
        assert!(!s.allows(AgentMode::Act, &a, OriginLevel::Dev));
        assert!(!s.allows(AgentMode::Dev, &a, OriginLevel::Dev));
        for other in [
            "https://b.example/",
            "http://a.example/",
            "https://a.example:8443/",
            "https://sub.a.example/",
        ] {
            assert!(
                !s.allows(AgentMode::Act, &origin(other), OriginLevel::Act),
                "{other}"
            );
        }
        let d = origin("https://d.example/");
        s.grant(d.clone(), OriginLevel::Dev);
        assert!(s.allows(AgentMode::Dev, &d, OriginLevel::Dev));
        assert!(
            s.allows(AgentMode::Dev, &d, OriginLevel::Act),
            "dev covers act"
        );
        assert!(
            !s.allows(AgentMode::Act, &d, OriginLevel::Act),
            "only in a dev session"
        );
        let local = origin("http://localhost:3000/");
        let fresh = SessionOrigins::default();
        assert!(fresh.allows(AgentMode::Dev, &local, OriginLevel::Dev));
        assert!(fresh.allows(AgentMode::Dev, &local, OriginLevel::Act));
        assert!(!fresh.allows(AgentMode::Act, &local, OriginLevel::Act));
        assert!(!fresh.allows(AgentMode::Observe, &local, OriginLevel::Act));
        // `read` records and is bounded.
        let mut r = SessionOrigins::default();
        for n in 0..MAX_READ_ORIGINS + 10 {
            r.saw(origin(&format!("https://s{n}.example/")));
        }
        assert_eq!(r.read().len(), MAX_READ_ORIGINS);
        assert!(!r.allows(
            AgentMode::Dev,
            &origin("https://s1.example/"),
            OriginLevel::Act
        ));
        assert_eq!(
            missing_grant("agent.act", &a, OriginLevel::Act),
            "`agent.act` on https://a.example needs an act grant: call agent.requestOrigin"
        );
    }

    #[test]
    fn the_refusal_names_the_mode_needed() {
        let err = permits(&AgentGrant::approved(2, AgentMode::Observe), "agent.act").unwrap_err();
        assert_eq!(
            err,
            "`agent.act` needs an agent session in act mode; this one is observe"
        );
    }
}
