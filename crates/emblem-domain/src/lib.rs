//! `emblem-domain` (L2): the browser's rules as pure data and functions: tabs (lifecycle, order,
//! drop) < session < address (interpret, rank) < shield (lists to IR) < curtain < history <
//! bookmarks < downloads < vault (offers) < reader < crx < spaces.
//!
//! So far: the tab strip and the lifecycle state machine (`tabs`, R1), the events that change
//! the state (`events`), the state they change (`state`), the session document that brings the
//! tabs back after a restart (`session`), the browsing `history` and the address field's rules
//! (`address`: interpret what was typed, rank the suggestions), Shield (`shield`: the ad and
//! tracker list and its WebKit content-blocker JSON), `clean_link` (click IDs out of a URL),
//! `site_identity` (what the tab row shows of a site), `user_agent` (the application name) and
//! `icons` (site icons: their key, which link to fetch, which bytes to keep) and `popups` (pages
//! that open tabs: the gesture window, the blocked list, links for other apps) and `dialogs`
//! (dialogs held per tab, sign-ins, certificate warnings), `downloads`, and `bookmarks` (the tree
//! of folders and links, the Bar behind the bookmarks bar, the Netscape file other browsers read),
//! and `find` (the words of a find-on-page search: the query, its step, the page's answer),
//! `reader` (reading mode: the article of a page's HTML, and the page that shows it), and `curtain`
//! (hide anything: the selector grammar, the rules per site, the sheet and the stored row), and
//! `spaces` and `profiles` (named sets of tabs, and separate sign-ins, history and bookmarks), and
//! `vault` (P4: which saved sign-ins a page is offered, when to offer a save, the CSV import).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, purity).
//! Pure crate: no IO, no wall clock, no threads, no tokio, no redb, no gpui, no objc2.

pub mod address;
pub mod agent_activity;
pub mod bookmarks;
pub mod browser_windows;
pub mod clean_link;
pub mod consequence;
pub mod curtain;
pub mod dialogs;
pub mod downloads;
pub mod events;
pub mod find;
pub mod high_risk;
pub mod history;
pub mod icons;
pub mod internal;
mod persistence;
pub mod popups;
pub mod profiles;
pub mod reader;
pub mod session;
pub mod shield;
pub mod site_identity;
pub mod spaces;
pub mod state;
pub mod tabs;
pub mod update;
pub mod user_agent;
pub mod vault;
pub mod zoom;

pub use address::{
    Intent, MAX_PAGE_NAME_CHARS, Search, Suggestion, interpret, rank, search, site_completion,
    with_site_first,
};
pub use bookmarks::{BookmarkError, BookmarkTree};
pub use browser_windows::{BackWindow, WindowFrame, WindowView, Windows};
pub use clean_link::strip_click_ids;
pub use dialogs::{Capture, Device, Dialog, DialogAnswer, DialogKind, Secret};
pub use downloads::{DownloadEntry, DownloadState, Downloads};
pub use events::Event;
pub use find::{FindError, FindQuery, FindStatus, FindStep};
pub use history::History;
pub use icons::{IconKey, IconLink, Png};
pub use internal::InternalPage;
pub use persistence::Persistence;
pub use popups::{BlockedPopup, ExternalUrl};
pub use profiles::{Profile, ProfileParts, Profiles, home_spaces};
pub use reader::{Article, Block, ReaderPage, ReaderTheme, Readers};
pub use session::{
    RestoredSpaces, SessionDoc, SessionError, SessionPair, SessionSpace, SessionTab, SessionWindow,
};
pub use shield::{Rule, RuleSet};
pub use site_identity::Identity;
pub use spaces::{Space, Spaces};
pub use state::{AgentAside, BrowserState};
pub use tabs::{
    ClosedTab, Hold, InUse, Life, LoadFailed, LoadFailure, Pressure, Strip, Tab, TabOrigin,
    Transition, clean_tab_name,
};
pub use vault::VaultState;
pub use zoom::Zoom;
