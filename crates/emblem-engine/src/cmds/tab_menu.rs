//! The Tabs and Edit menus' own commands, for the window only (`Surfaces::UI`: a script has no
//! clipboard to fill and no reason to copy a tab):
//!
//! - `tab.duplicate {id?}` (⌘D): the same page in a new tab beside it. A private tab is copied as a
//!   private tab on its own data store (`share_store_with`), so a sign-in carries over; the world's
//!   store is never used for it (R4). A blank tab, an internal page and a reading view have no page
//!   of their own to copy (`Unavailable`).
//! - `tab.copyAddress {id?}` (⇧⌘C) and `tab.copyCleanLink {id?}` (⌥⇧⌘C): the tab's address on the
//!   clipboard, without a user name and password, and for the second one without click IDs
//!   (`clean_link`). The command does no I/O: it asks the app to write the clipboard
//!   (`Effect::CopyText`).
//! - `tab.closeOthers {id?}`: every tab but the one named (the selected one by default) and the pinned
//!   ones, which are places kept, not pages open. Each closes as `tab.close` closes it: a normal
//!   tab goes on the closed list, which holds the last `CLOSED_CAP` (20), so ⇧⌘T brings back no more
//!   than that many (the app says so when more were closed); a private tab and a reading view are
//!   gone for good, as with `tab.close` (R4). **Nothing asks first** (`[decided-by-agent]`): Search
//!   asks nothing either, the pages stay in History, and a confirmation is the owner's call. The tab
//!   that stays is selected first.
//! - `tab.copyMarkdownLink {id?}` (P3e): `[label](url)` on the clipboard (`markdown_link`).
//! - `tab.rename {id?, name}` (P3e, UI and SCRIPT): the tab's name (`clean_tab_name`), an empty one
//!   gives the title back; `Event::TabRenamed`, never written for a private tab (R4). A blank tab,
//!   an internal page and a reading view keep no name (`Unavailable`, `web_address`'s words).

use emblem_domain::tabs::{CLOSED_CAP, clean_tab_name, is_hidden_mark};
use emblem_domain::{Event, Life, Persistence, Strip, Tab, strip_click_ids};
use emblem_primitives::{ErrorCode, SiteUrl};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tab::{Opened, close_tab_events, open_tab_sharing};
use super::{MaybeTab, target, wake};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, spec,
};
use emblem_primitives::{DisabledReason, TabId};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<TabDuplicate>(),
        spec::<TabCopyAddress>(),
        spec::<TabCopyCleanLink>(),
        spec::<TabCloseOthers>(),
        spec::<TabCopyMarkdownLink>(),
        spec::<TabRename>(),
    ]
}

/// The address of `tab` as a page of the web: `Unavailable` for a tab that has none (blank) or is
/// not a web page (an internal page, a reading view), with `what` the person tried to do.
fn web_address<'a>(tab: &'a Tab, what: &str) -> Result<&'a SiteUrl, CmdError> {
    match &tab.url {
        Some(url) if !url.is_internal() => Ok(url),
        Some(_) => Err(CmdError::new(
            ErrorCode::Unavailable,
            format!("{what}: this is not a web page"),
        )),
        None => Err(CmdError::new(
            ErrorCode::Unavailable,
            format!("{what}: this tab has no page yet"),
        )),
    }
}

// ---- tab.duplicate ----------------------------------------------------------------------------

/// `tab.duplicate {id?}`: see the module docs. Answers the new tab, which is selected.
pub(crate) struct TabDuplicate;

impl Command for TabDuplicate {
    const ID: &'static str = "tab.duplicate";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = Opened;

    fn examples() -> Vec<Example<MaybeTab>> {
        vec![
            Example::ok(
                MaybeTab { id: None },
                "the selected tab's page, in a new tab",
            ),
            Example::err(
                MaybeTab {
                    id: Some(TabId(99)),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<Opened>, CmdError> {
        let tab = target(ctx, p.id)?;
        let url = web_address(tab, "duplicate")?.clone();
        let strip = &ctx.state().strip;
        // Where `TabOpened` puts it (after the selected tab), and where it belongs (after the tab
        // it copies).
        let lands = strip
            .selected
            .and_then(|s| strip.position(s))
            .map_or(strip.tabs.len(), |i| i + 1);
        let belongs = strip.position(tab.id).map(|i| i + 1);
        let share = tab.private.then_some(tab.id);
        let opened = open_tab_sharing(ctx, Some(url), tab.private, false, share)?;
        if let Some(to) = belongs
            && to != lands
        {
            ctx.emit(Event::TabMoved { id: opened.id, to });
        }
        Ok(Outcome::Ready(opened))
    }
}

// ---- tab.copyAddress, tab.copyCleanLink -------------------------------------------------------

/// Asks the app to copy `text`.
fn copy(ctx: &mut Ctx<'_>, text: String) {
    ctx.effect(Effect::CopyText { text: text.into() });
}

/// `tab.copyAddress {id?}`: see the module docs.
pub(crate) struct TabCopyAddress;

impl Command for TabCopyAddress {
    const ID: &'static str = "tab.copyAddress";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        vec![
            Example::ok(MaybeTab { id: None }, "the selected tab's address, copied"),
            Example::err(
                MaybeTab {
                    id: Some(TabId(99)),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        let tab = target(ctx, p.id)?;
        let text = web_address(tab, "copy the address")?.display_without_credentials();
        copy(ctx, text);
        Ok(Outcome::Ready(()))
    }
}

/// `tab.copyCleanLink {id?}`: see the module docs.
pub(crate) struct TabCopyCleanLink;

impl Command for TabCopyCleanLink {
    const ID: &'static str = "tab.copyCleanLink";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        vec![
            Example::ok(
                MaybeTab { id: None },
                "the selected tab's address without click IDs, copied",
            ),
            Example::err(
                MaybeTab {
                    id: Some(TabId(99)),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        let tab = target(ctx, p.id)?;
        let url = web_address(tab, "copy the clean link")?;
        let text = strip_click_ids(url).display_without_credentials();
        copy(ctx, text);
        Ok(Outcome::Ready(()))
    }
}

// ---- tab.closeOthers --------------------------------------------------------------------------

/// What `tab.closeOthers` answers.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct ClosedOthers {
    /// How many tabs were closed.
    pub closed: usize,
    /// How many of them `tab.reopen` cannot bring back: the private and reading tabs (never on the
    /// reopen list) and the normal ones past the `CLOSED_CAP` it holds.
    pub lost: usize,
}

/// The tabs `tab.closeOthers` closes with `keep` staying: every one but it and the pinned ones.
fn others_to_close(strip: &Strip, keep: TabId) -> Vec<&Tab> {
    strip
        .tabs
        .iter()
        .filter(|t| t.id != keep && !t.pinned)
        .collect()
}

/// `tab.closeOthers {id?}`: see the module docs.
pub(crate) struct TabCloseOthers;

const NO_OTHER_TAB: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "no other tab to close",
};

impl Command for TabCloseOthers {
    const ID: &'static str = "tab.closeOthers";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = ClosedOthers;

    fn available(s: &emblem_domain::BrowserState) -> Result<(), DisabledReason> {
        if s.strip.tabs.len() < 2 {
            Err(NO_OTHER_TAB)
        } else {
            Ok(())
        }
    }

    fn examples() -> Vec<Example<MaybeTab>> {
        vec![
            Example::ok(
                MaybeTab { id: None },
                "close every tab but the selected one",
            ),
            Example::err(
                MaybeTab {
                    id: Some(TabId(99)),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<ClosedOthers>, CmdError> {
        let keep = target(ctx, p.id)?;
        let going = others_to_close(&ctx.state().strip, keep.id);
        if going.is_empty() {
            return Err(CmdError::new(NO_OTHER_TAB.code, NO_OTHER_TAB.message));
        }
        // The tab that stays is selected first, so closing the selected one among the others has
        // no neighbour to pick and wake (it would be a view made for nothing, R1).
        // Not its split-view partner (#28): every other tab closes, the partner too.
        if ctx.state().strip.selected != Some(keep.id) {
            ctx.emit(Event::TabSelected {
                id: keep.id,
                at: ctx.now(),
            });
            wake(ctx, None, keep);
        }
        for tab in &going {
            close_tab_events(ctx, tab);
        }
        let listed = going
            .iter()
            .filter(|t| t.persistence() == Persistence::Always && !t.is_reader())
            .count();
        let lost = going.len() - listed + listed.saturating_sub(CLOSED_CAP);
        Ok(Outcome::Ready(ClosedOthers {
            closed: going.len(),
            lost,
        }))
    }
}

// ---- tab.copyMarkdownLink, tab.rename (P3e) ---------------------------------------------------

/// `[label](url)`, for notes and messages that read Markdown (Search's `markdownLink`): in the label
/// a `\` is escaped first (so the ones added next are not doubled), then `[` and `]`, either of
/// which would end the link's text, and `<`, `>` and the backtick (P3e review F5: the label is
/// usually the page's title, and a `<` opens raw HTML or an autolink, a backtick a code span that
/// eats the link's end; `*` and `_` stay, emphasis cannot cross the link's brackets); a control
/// character (a line break) becomes a space, and a hidden mark (`tabs::is_hidden_mark`: a bidi
/// override that would turn the address around, a zero-width character) is dropped, as in a tab's
/// name. The URL is shown without user name and password (as Copy Address), with `(`, `)` and
/// spaces percent-encoded so a renderer does not end the link early (Search leaves them: ours is
/// stricter).
pub fn markdown_link(label: &str, url: &SiteUrl) -> String {
    let mut text = String::with_capacity(label.len() + 8);
    for c in label.chars() {
        match c {
            '\\' | '[' | ']' | '<' | '>' | '`' => {
                text.push('\\');
                text.push(c);
            }
            c if c.is_control() => text.push(' '),
            c if is_hidden_mark(c) => {}
            c => text.push(c),
        }
    }
    let mut address = String::new();
    for c in url.display_without_credentials().chars() {
        match c {
            '(' => address.push_str("%28"),
            ')' => address.push_str("%29"),
            ' ' => address.push_str("%20"),
            c => address.push(c),
        }
    }
    format!("[{text}]({address})")
}

/// `tab.copyMarkdownLink {id?}`: see the module docs. The label is the tab's (`Tab::label`: its
/// name, else its title, else its host). A blank tab, an internal page and a reading view are
/// `Unavailable`, with Copy Address's words.
pub(crate) struct TabCopyMarkdownLink;

impl Command for TabCopyMarkdownLink {
    const ID: &'static str = "tab.copyMarkdownLink";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        vec![
            Example::ok(
                MaybeTab { id: None },
                "the selected tab as [label](address), copied",
            ),
            Example::err(
                MaybeTab {
                    id: Some(TabId(99)),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        let tab = target(ctx, p.id)?;
        let url = web_address(tab, "copy the Markdown link")?;
        let text = markdown_link(tab.label(), url);
        copy(ctx, text);
        Ok(Outcome::Ready(()))
    }
}

/// `{ id?, name }`: the tab (the selected one when left out) and its new name (`""` gives the
/// title back).
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenameParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
    pub name: String,
}

/// `tab.rename {id?, name}`: see the module docs. The name is cleaned (`clean_tab_name`: control
/// characters and hidden marks out, trimmed, at most 100 characters); nothing left gives the title
/// back (`name: None`). A name the tab already has emits nothing. A blank tab, an internal page
/// and a reading view (whose title says what it reads) are `Unavailable`, with Copy Address's
/// words (`web_address`; P3e review F9: the window says them when Rename Tab… begins on such a
/// tab, and runs this command with the tab's own name to ask). A script on a real world cannot name a
/// private tab (`target`: `NotFound`), and a private tab's `TabRenamed` is `Persistence::Never`
/// (R4): the name lives as long as the tab.
pub(crate) struct TabRename;

impl Command for TabRename {
    const ID: &'static str = "tab.rename";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);
    type Params = RenameParams;
    type Output = ();

    fn examples() -> Vec<Example<RenameParams>> {
        vec![
            Example::ok(
                RenameParams {
                    id: None,
                    name: "Work".to_owned(),
                },
                "the selected tab is called Work",
            ),
            Example::ok(
                RenameParams {
                    id: None,
                    name: String::new(),
                },
                "the selected tab's title back",
            ),
            Example::err(
                RenameParams {
                    id: Some(TabId(99)),
                    name: "Work".to_owned(),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: RenameParams) -> Result<Outcome<()>, CmdError> {
        let tab = target(ctx, p.id)?;
        web_address(tab, "rename")?;
        if tab.life == Life::Internal {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "rename: this is not a web page",
            ));
        }
        let name = clean_tab_name(&p.name);
        if tab.name != name {
            let id = tab.id;
            ctx.emit(Event::TabRenamed { id, name });
        }
        Ok(Outcome::Ready(()))
    }
}
