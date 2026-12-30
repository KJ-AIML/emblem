//! The page tools of the File and View menus (P3e), for the window only unless said:
//!
//! - `page.print {id?}` (⌘P): `Effect::Print`, a print sheet on the window.
//! - `page.exportPdf {id?, path?}` and `page.savePage {id?, path?}` (Export as PDF…, Save Page
//!   As…): without `path` the app asks where (`Effect::ChooseSavePath`, `suggested_file_name`);
//!   with `path` the web engine writes (`Effect::SavePage`), `Pending` until `WebEvent::PageSaved`.
//! - `page.share {id?}` (Share…): `Effect::Share`, the share picker with the address.
//! - `page.inspect {id?, panel}` (⌥⌘I, ⌥⌘J, ⌥⌘C; flag `web_inspector` and the web engine's
//!   inspector): `Effect::Inspect`. Never for a private tab or a reading view.
//! - `tab.stop {id?}` (⌘., UI and SCRIPT): `Effect::StopLoading`.
//! - `tab.stopSound {id?}` (⇧⌘M): `Effect::PauseMedia`.
//! - `tab.mute {id?, muted?}` (#6, UI and SCRIPT): `Event::TabMuted`, `Effect::SetMuted`. The page
//!   plays on and is not heard. Unlike the others it needs no web view: a sleeping tab is muted
//!   without waking it.
//!
//! **What a page tool acts on.** A web page in a tab that has its web view: a blank tab, an
//! internal page and a reading view answer `Unavailable` (the words of `tab_menu`: "this tab has
//! no page yet", "this is not a web page"), and so does a tab whose view sleeps. A private tab may
//! be printed, saved and shared (the person chose to; Safari does the same) but never inspected
//! (R4: the inspector would read and keep the page). Every page tool is for the window only
//! (`Surfaces::UI`), but `tab.stop` and `tab.mute`: a script has no printer, no panel and no share picker, and
//! must never choose a path to write.
//!
//! **Paths.** `page.exportPdf` and `page.savePage` with a `path` take only an absolute path of at
//! most `MAX_PATH_BYTES` bytes, with no NUL, ending in the kind's extension (`check_save_path`).
//! The web engine then writes it atomically and refuses a link, a folder or a missing folder there
//! (`Effect::SavePage`). The reply waits as `Wait::Eval(tab)` (as a screenshot does: a closed or
//! crashed tab fails it, and so does a tab whose view goes: a sleep) with a `SAVE_BACKSTOP_MS`
//! timer, and is answered by `WebEvent::PageSaved`: `{"bytes": n}`, or `WebEngine` with the reason.
//! The web engine gives WebKit `SAVE_TIMEOUT_MS` to make the file and answers a reason after it;
//! once it has answered (or the view is gone) it never writes the file (P3e F1, PT-3).

use emblem_domain::{BrowserState, Event, Tab};
use emblem_primitives::{DisabledReason, ErrorCode, SiteUrl, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tab::require_view;
use super::{MaybeTab, target};
use crate::effects::{InspectPanel, SaveKind};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, Wait,
    spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<PagePrint>(),
        spec::<PageExportPdf>(),
        spec::<PageSavePage>(),
        spec::<PageShare>(),
        spec::<PageInspect>(),
        spec::<TabStop>(),
        spec::<TabStopSound>(),
        spec::<TabMute>(),
    ]
}

/// How long the web engine gives WebKit to make a saved page's file: after it, the web engine
/// answers `PageSaved` with a reason and the file is never written, even if WebKit hands it over
/// later (P3e F1, PT-3: never "Couldn't export page" and then the file anyway).
pub const SAVE_TIMEOUT_MS: u64 = 30_000;

/// How long a save waits for `PageSaved` before the engine answers `Timeout` itself: the web
/// engine's own `SAVE_TIMEOUT_MS` and then some, a backstop for a web engine that never answers.
pub const SAVE_BACKSTOP_MS: u64 = SAVE_TIMEOUT_MS + 5_000;

/// The longest path a save may be given, in bytes (`check_save_path`): macOS's `PATH_MAX`.
pub const MAX_PATH_BYTES: usize = 1_024;

/// The most characters of a suggested file name before its extension (`suggested_file_name`).
pub const MAX_NAME_CHARS: usize = 120;

/// The file name a save of the page offers (`Effect::ChooseSavePath`), Search's rule: the trimmed
/// title, else the host, else "Page", with `/` and `:` made `-` (and control characters left out),
/// at most `MAX_NAME_CHARS` characters (cut between two characters, never inside one), then the
/// kind's extension unless the name already ends with it (in any case). A name that would be only
/// dots and spaces before the extension (a title of `.pdf`, `...`) is "Page", so the suggestion
/// always passes `check_save_path`.
pub fn suggested_file_name(title: &str, host: Option<&str>, kind: SaveKind) -> String {
    let title = title.trim();
    let host = host.map(str::trim).filter(|h| !h.is_empty());
    let raw = if title.is_empty() {
        host.unwrap_or("Page")
    } else {
        title
    };
    let stem: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c == '/' || c == ':' { '-' } else { c })
        .take(MAX_NAME_CHARS)
        .collect();
    let stem = match stem.trim() {
        "" => "Page",
        trimmed => trimmed,
    };
    let ext = kind.extension();
    let dot_ext = format!(".{ext}");
    let has_ext = stem.to_lowercase().ends_with(&dot_ext);
    // What is left before the extension: only dots and spaces (or nothing, a title of `.pdf`) would
    // be a hidden file or a bare extension, which `check_save_path` refuses: "Page" then.
    let before = if has_ext {
        stem.get(..stem.len() - dot_ext.len()).unwrap_or_default()
    } else {
        stem
    };
    if before.chars().all(|c| c == '.' || c.is_whitespace()) {
        format!("Page.{ext}")
    } else if has_ext {
        stem.to_owned()
    } else {
        format!("{stem}.{ext}")
    }
}

/// Is `path` absolute: Unix (`/...`), Windows drive-rooted (`[A-Za-z]:\...`), or UNC /
/// extended-length (`\\server\share\...`, `\\?\C:\...`)? Pure; the same on every OS.
fn is_absolute_save_path(path: &str) -> bool {
    if path.starts_with('/') {
        return true;
    }
    if let Some(rest) = path.strip_prefix("\\\\") {
        let mut parts = rest.split('\\');
        return parts.next().is_some_and(|s| !s.is_empty())
            && parts.next().is_some_and(|s| !s.is_empty())
            && parts.next().is_some();
    }
    matches!(
        path.as_bytes(),
        [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..]
    )
}

/// `path` if a save may be asked to write there: absolute, at most `MAX_PATH_BYTES` bytes, no
/// NUL, and a file name that ends in the kind's extension (in any case) after at least one
/// character. Anything else is `BadParams`; what is at the path (a link, a folder, nothing) is the
/// web engine's to check when it writes.
fn check_save_path(path: &str, kind: SaveKind) -> Result<&str, CmdError> {
    let ext = format!(".{}", kind.extension());
    if path.contains('\0') {
        return Err(CmdError::bad_params("path must not contain a NUL"));
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(CmdError::bad_params(format!(
            "path must be at most {MAX_PATH_BYTES} bytes"
        )));
    }
    if !is_absolute_save_path(path) {
        return Err(CmdError::bad_params("path must be absolute"));
    }
    let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
    if file.len() <= ext.len() || !file.to_lowercase().ends_with(&ext) {
        return Err(CmdError::bad_params(format!(
            "path must name a file ending in {ext}"
        )));
    }
    Ok(path)
}

/// The address of `tab` as a page of the web (`tab_menu`'s words): `Unavailable` for a tab that
/// has none (blank) or is not a web page (an internal page, a reading view), with `what` the
/// person tried to do.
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

/// `tab` if it shows a web page in a web view now (`web_address`, then `require_view`).
fn web_page<'a>(tab: &'a Tab, what: &str) -> Result<&'a Tab, CmdError> {
    web_address(tab, what)?;
    require_view(tab)
}

/// `{ id?, path? }`: the tab (the selected one when left out) and, once the person chose it, where
/// to write the file (absolute, the kind's extension).
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SaveParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// What a save answers once the file is written: its size.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub(crate) struct Saved {
    /// The bytes written.
    pub bytes: u64,
}

/// `{ id?, panel }`: the tab and the part of the inspector to open.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InspectParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
    pub panel: InspectPanel,
}

/// The two examples every page tool on `MaybeTab` has: the selected tab, and one that is not
/// there.
fn tab_examples(ok: &'static str) -> Vec<Example<MaybeTab>> {
    vec![
        Example::ok(MaybeTab { id: None }, ok),
        Example::err(
            MaybeTab {
                id: Some(TabId(99)),
            },
            ErrorCode::NotFound,
            "no such tab",
        ),
    ]
}

// ---- page.print -------------------------------------------------------------------------------

/// `page.print {id?}`: see the module docs.
pub(crate) struct PagePrint;

impl Command for PagePrint {
    const ID: &'static str = "page.print";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        tab_examples("print the selected tab's page (a sheet on the window)")
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        let tab = web_page(target(ctx, p.id)?, "print")?;
        ctx.effect(Effect::Print { tab: tab.id });
        Ok(Outcome::Ready(()))
    }
}

// ---- page.exportPdf, page.savePage ------------------------------------------------------------

/// `page.exportPdf` and `page.savePage`: without `path`, the app asks where
/// (`Effect::ChooseSavePath`) and the answer is `null` at once; with one, the web engine writes
/// (`Effect::SavePage`) and the answer is `{"bytes": n}` later (see the module docs).
fn save(
    ctx: &mut Ctx<'_>,
    p: SaveParams,
    kind: SaveKind,
) -> Result<Outcome<Option<Saved>>, CmdError> {
    let path = match p.path.as_deref() {
        Some(path) => Some(check_save_path(path, kind)?.to_owned()),
        None => None,
    };
    let what = match kind {
        SaveKind::Pdf => "export as PDF",
        SaveKind::WebArchive => "save the page",
    };
    let tab = web_page(target(ctx, p.id)?, what)?;
    let Some(path) = path else {
        let host = tab.url.as_ref().and_then(SiteUrl::host_str);
        ctx.effect(Effect::ChooseSavePath {
            tab: tab.id,
            kind,
            name: suggested_file_name(&tab.title, host, kind),
        });
        return Ok(Outcome::Ready(None));
    };
    let reply = ctx.pending(Wait::Eval(tab.id));
    ctx.effect(Effect::SavePage {
        tab: tab.id,
        kind,
        path,
        reply,
    });
    ctx.effect(Effect::Timer {
        after_ms: SAVE_BACKSTOP_MS,
        reply,
    });
    Ok(Outcome::Pending(reply))
}

/// The examples of a save of `kind`: ask where, write to a path, and a path refused.
fn save_examples(
    ask: &'static str,
    path: &str,
    wrong: &str,
    wrong_note: &'static str,
) -> Vec<Example<SaveParams>> {
    vec![
        Example::ok(SaveParams::default(), ask),
        Example::ok(
            SaveParams {
                id: None,
                path: Some(path.to_owned()),
            },
            "write it there (answers {\"bytes\": n} when written)",
        ),
        Example::err(
            SaveParams {
                id: None,
                path: Some(wrong.to_owned()),
            },
            ErrorCode::BadParams,
            wrong_note,
        ),
    ]
}

/// `page.exportPdf {id?, path?}`: see the module docs.
pub(crate) struct PageExportPdf;

impl Command for PageExportPdf {
    const ID: &'static str = "page.exportPdf";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = SaveParams;
    type Output = Option<Saved>;

    fn examples() -> Vec<Example<SaveParams>> {
        save_examples(
            "ask where to save the selected page as a PDF",
            "/Users/me/Downloads/Page.pdf",
            "Page.pdf",
            "a path must be absolute",
        )
    }

    fn run(ctx: &mut Ctx<'_>, p: SaveParams) -> Result<Outcome<Option<Saved>>, CmdError> {
        save(ctx, p, SaveKind::Pdf)
    }
}

/// `page.savePage {id?, path?}`: see the module docs.
pub(crate) struct PageSavePage;

impl Command for PageSavePage {
    const ID: &'static str = "page.savePage";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = SaveParams;
    type Output = Option<Saved>;

    fn examples() -> Vec<Example<SaveParams>> {
        save_examples(
            "ask where to save the selected page as a web archive",
            "/Users/me/Downloads/Page.webarchive",
            "/Users/me/Downloads/Page.pdf",
            "a web archive ends in .webarchive",
        )
    }

    fn run(ctx: &mut Ctx<'_>, p: SaveParams) -> Result<Outcome<Option<Saved>>, CmdError> {
        save(ctx, p, SaveKind::WebArchive)
    }
}

// ---- page.share -------------------------------------------------------------------------------

/// `page.share {id?}`: see the module docs. The address goes without a user name and password
/// (as Copy Address); a sleeping tab's address is known, so it needs no view.
pub(crate) struct PageShare;

impl Command for PageShare {
    const ID: &'static str = "page.share";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        tab_examples("the share picker for the selected tab's address")
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        let url = web_address(target(ctx, p.id)?, "share")?;
        let url = if url.has_credentials() {
            SiteUrl::parse(&url.display_without_credentials()).map_err(|_| {
                CmdError::new(
                    ErrorCode::Unavailable,
                    "share: this address cannot be shared",
                )
            })?
        } else {
            url.clone()
        };
        ctx.effect(Effect::Share { url });
        Ok(Outcome::Ready(()))
    }
}

// ---- page.inspect -----------------------------------------------------------------------------

/// The inspector is off: the flag (R6) or the web engine.
const NO_INSPECTOR: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "the Web Inspector is off (Settings > Advanced) or not available",
};

/// `page.inspect {id?, panel}`: see the module docs.
pub(crate) struct PageInspect;

impl Command for PageInspect {
    const ID: &'static str = "page.inspect";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = InspectParams;
    type Output = ();

    /// Only with the flag `web_inspector` on and an inspector in the web engine
    /// (`BrowserState::has_inspector`, from `Capabilities::inspector`).
    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        if s.settings.flags.web_inspector && s.has_inspector {
            Ok(())
        } else {
            Err(NO_INSPECTOR)
        }
    }

    fn examples() -> Vec<Example<InspectParams>> {
        vec![Example::err(
            InspectParams {
                id: None,
                panel: InspectPanel::Inspector,
            },
            ErrorCode::Unavailable,
            "the flag is off (it is by default)",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: InspectParams) -> Result<Outcome<()>, CmdError> {
        let tab = web_page(target(ctx, p.id)?, "inspect")?;
        if tab.private {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "inspect: the Web Inspector is not for a private tab",
            ));
        }
        ctx.effect(Effect::Inspect {
            tab: tab.id,
            panel: p.panel,
        });
        Ok(Outcome::Ready(()))
    }
}

// ---- tab.stop, tab.stopSound ------------------------------------------------------------------

/// `tab.stop {id?}`: see the module docs. A tab that is not loading (or has no view) answers `null`
/// and nothing is sent; one that is gets `Effect::StopLoading`, and the web engine's
/// `LoadFinished` ends its load (so `tab.wait` answers).
pub(crate) struct TabStop;

impl Command for TabStop {
    const ID: &'static str = "tab.stop";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        tab_examples("stop the selected tab's load (nothing when it is not loading)")
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        let tab = target(ctx, p.id)?;
        if tab.loading && tab.life.has_view() {
            ctx.effect(Effect::StopLoading { tab: tab.id });
        }
        Ok(Outcome::Ready(()))
    }
}

/// `tab.stopSound {id?}`: see the module docs. A pause, not a mute: the page may play again.
pub(crate) struct TabStopSound;

impl Command for TabStopSound {
    const ID: &'static str = "tab.stopSound";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        tab_examples("pause every sound and video of the selected tab's page")
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        let tab = web_page(target(ctx, p.id)?, "stop the sound")?;
        ctx.effect(Effect::PauseMedia { tab: tab.id });
        Ok(Outcome::Ready(()))
    }
}

// ---- tab.mute (#6) ----------------------------------------------------------------------------

/// What `tab.mute` says when the web engine cannot mute.
pub const CANNOT_MUTE: &str = "this system's web engine cannot mute a tab";

/// `{ id?, muted? }`: the tab (the selected one when left out), and whether it is muted (the
/// opposite of now when left out).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MuteParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
}

/// What `tab.mute` answers.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct Muted {
    /// Is the tab muted now?
    pub muted: bool,
}

/// `tab.mute {id?, muted?}`: see the module docs. The mute is the tab's (`Tab::muted`): it stays
/// through navigations, sleep and a relaunch. A tab the window shows aside (the Agent Space's, or
/// the first space's beside it) is muted where it is.
pub(crate) struct TabMute;

impl Command for TabMute {
    const ID: &'static str = "tab.mute";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);
    type Params = MuteParams;
    type Output = Muted;

    fn examples() -> Vec<Example<MuteParams>> {
        vec![
            Example::ok(
                MuteParams::default(),
                "mute the selected tab, or let it be heard again",
            ),
            Example::err(
                MuteParams {
                    id: Some(TabId(99)),
                    muted: Some(true),
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: MuteParams) -> Result<Outcome<Muted>, CmdError> {
        let tab = match super::aside_tab(ctx, p.id) {
            Some((_, tab)) => tab,
            None => target(ctx, p.id)?,
        };
        web_address(tab, "mute")?;
        if !ctx.caps().mute {
            return Err(CmdError::new(ErrorCode::Unavailable, CANNOT_MUTE));
        }
        let (id, muted) = (tab.id, p.muted.unwrap_or(!tab.muted));
        if muted != tab.muted {
            ctx.emit(Event::TabMuted { id, muted });
            if tab.life.has_view() {
                ctx.effect(Effect::SetMuted { tab: id, muted });
            }
        }
        Ok(Outcome::Ready(Muted { muted }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PDF: SaveKind = SaveKind::Pdf;

    #[test]
    fn the_name_is_the_title_else_the_host_else_page() {
        assert_eq!(
            suggested_file_name("  A Day Out \n", None, PDF),
            "A Day Out.pdf"
        );
        assert_eq!(
            suggested_file_name("   ", Some("news.example"), PDF),
            "news.example.pdf"
        );
        assert_eq!(suggested_file_name("", None, PDF), "Page.pdf");
        assert_eq!(suggested_file_name("", Some("  "), PDF), "Page.pdf");
        assert_eq!(
            suggested_file_name("Notes", None, SaveKind::WebArchive),
            "Notes.webarchive"
        );
    }

    #[test]
    fn slashes_and_colons_become_hyphens_and_controls_go() {
        assert_eq!(
            suggested_file_name("a/b: c\u{7}d", None, PDF),
            "a-b- cd.pdf"
        );
        assert_eq!(
            suggested_file_name("\u{1}\u{2}", Some("h.example"), PDF),
            "Page.pdf"
        );
    }

    #[test]
    fn the_extension_is_added_once_in_any_case() {
        assert_eq!(suggested_file_name("report.pdf", None, PDF), "report.pdf");
        assert_eq!(suggested_file_name("report.PDF", None, PDF), "report.PDF");
        assert_eq!(
            suggested_file_name("report.pdf", None, SaveKind::WebArchive),
            "report.pdf.webarchive"
        );
    }

    /// P3e F1 (PT-5): a title of `.pdf` (any case), or only dots and spaces, still gives a name
    /// the path check takes.
    #[test]
    fn a_title_of_only_the_extension_or_dots_is_page() {
        let web = SaveKind::WebArchive;
        for (title, kind, want) in [
            (".pdf", PDF, "Page.pdf"),
            (" .PDF ", PDF, "Page.pdf"),
            ("...", PDF, "Page.pdf"),
            (". . .", PDF, "Page.pdf"),
            ("..pdf", PDF, "Page.pdf"),
            (". .pdf", PDF, "Page.pdf"),
            (".webarchive", web, "Page.webarchive"),
            (".", web, "Page.webarchive"),
        ] {
            let name = suggested_file_name(title, None, kind);
            assert_eq!(name, want, "{title:?}");
            let path = format!("/Users/me/Downloads/{name}");
            assert!(
                check_save_path(&path, kind).is_ok(),
                "{title:?} gave {name:?}"
            );
        }
        // A real name with dots in it is kept.
        assert_eq!(suggested_file_name("a.pdf", None, PDF), "a.pdf");
        assert_eq!(suggested_file_name(".a", None, PDF), ".a.pdf");
    }

    #[test]
    fn a_long_title_is_cut_at_120_characters_never_inside_one() {
        // 200 three-byte characters: cut to 120 characters, so 360 bytes, all whole.
        let title = "ก".repeat(200);
        let name = suggested_file_name(&title, None, PDF);
        let stem = name.strip_suffix(".pdf").unwrap_or_default();
        assert_eq!(stem.chars().count(), MAX_NAME_CHARS);
        assert!(stem.chars().all(|c| c == 'ก'));
        // An emoji made of two scalars past the cut keeps no half of a byte sequence.
        let title = format!("{}👍🏽", "a".repeat(119));
        let name = suggested_file_name(&title, None, PDF);
        assert_eq!(name, format!("{}👍.pdf", "a".repeat(119)));
        // Exactly 120 is kept whole.
        let title = "b".repeat(120);
        assert_eq!(
            suggested_file_name(&title, None, PDF),
            format!("{title}.pdf")
        );
    }

    #[test]
    fn paths_are_absolute_short_without_nul_and_with_the_extension() {
        assert!(check_save_path("/Users/me/Downloads/a.pdf", PDF).is_ok());
        assert!(check_save_path("/Users/me/Downloads/a.PDF", PDF).is_ok());
        for bad in [
            "a.pdf",
            "./a.pdf",
            "~/a.pdf",
            "/Users/me/a\0.pdf",
            "/Users/me/a.txt",
            "/Users/me/a.pdf/",
            "/Users/me/.pdf",
            "/Users/me/a.webarchive",
            "",
        ] {
            assert!(check_save_path(bad, PDF).is_err(), "{bad:?}");
        }
        assert!(check_save_path("/a.webarchive", SaveKind::WebArchive).is_ok());
        assert!(check_save_path("/a.pdf", SaveKind::WebArchive).is_err());
        // 1,024 bytes is allowed, 1,025 is not.
        let at = |n: usize| format!("/{}.pdf", "x".repeat(n - 5));
        assert_eq!(at(1_024).len(), 1_024);
        assert!(check_save_path(&at(1_024), PDF).is_ok());
        assert!(check_save_path(&at(1_025), PDF).is_err());
    }
}
