//! Page right-click context menu on Windows (G-09, mirrors `emblem-web-wk::context_menu`).
//!
//! Customizes WebView2's native context menu (`ICoreWebView2_11::add_ContextMenuRequested`) before
//! it shows so every item fits Emblem's single-window model and supported capabilities:
//! - Drops Edge-only or unsupported items (`open*InNewWindow`, `open*InNewProfile`,
//!   `open*InPrivateWindow`, `saveAs`, `share`, `cast`, `webCapture`, `webSelect`,
//!   `createQrCode`, `readAloud`, `translate`, `searchWebFor*`, `visualSearch`, `inspectElement`,
//!   `viewSource`, `other`).
//! - Inserts Emblem's own **"Open Link in New Tab"** (and **"Open Image / Video / Audio in New
//!   Tab"** when right-clicking media) via `ICoreWebView2Environment9::CreateContextMenuItem`:
//!   picking one emits `WebEvent::Opened { opener, surface: None, url, gesture: true,
//!   background: true }` so the link opens as a background tab right next to the opener.
//! - Keeps WebView2's native `saveLinkAs` / `saveImageAs` / `saveAudioAs` / `saveVideoAs` items
//!   for adopted tabs, and drops them on pending views that cannot open windows or downloads yet.
//! - Prunes leading, trailing, and consecutive duplicate separators left behind by dropped items.
//!
//! **Emblem draws the menu itself** (WebView2's custom-UI path: `Handled`, a deferral, and
//! `SelectedCommandId`). WebView2's own menu never tells the host which built-in item was picked,
//! and the download gate must know: a Save pick is the person's own download, anything else is
//! not. So the pruned item tree is read into [`Row`]s, shown as a native popup menu
//! (`TrackPopupMenuEx` with `TPM_RETURNCMD`) from the view's container `HWND` after the event
//! returns (`WM_APP_CONTEXT_MENU`), and only a picked Save item pre-authorizes its URL in
//! `TrustTracker` (one-shot, that URL alone), the way the Mac arms `MenuIntent::Download` at the
//! pick (long enough to cover the Save As picker WebView2 shows before `DownloadStarting`). A menu
//! closed with nothing picked authorizes nothing. The pick is then handed back to
//! WebView2 (`SelectedCommandId`), which runs the built-in command or raises `CustomItemSelected`
//! for Emblem's own items. If the menu cannot be read or deferred, WebView2's own menu shows, with
//! no pre-authorization (a Save then asks through the download dialog).

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GA_ROOT, GetAncestor, HMENU, IsWindow,
    MENU_ITEM_FLAGS, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW,
    SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP,
};

use emblem_engine::WebEvent;
use emblem_primitives::{SiteUrl, TabId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SUBMENU,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_AUDIO,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_SELECTED_TEXT,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_VIDEO, COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
    ICoreWebView2, ICoreWebView2_11, ICoreWebView2ContextMenuItem,
    ICoreWebView2ContextMenuItemCollection, ICoreWebView2ContextMenuRequestedEventArgs,
    ICoreWebView2ContextMenuTarget, ICoreWebView2Deferral, ICoreWebView2Environment,
    ICoreWebView2Environment9,
};
use webview2_com::{ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler, take_pwstr};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};

use crate::view::ViewInner;
use crate::{Events, nav, wv};

/// Private UI-thread message posted to a view's container `HWND`: show the host-drawn context
/// menu outside WebView2's `ContextMenuRequested` callback.
pub(crate) const WM_APP_CONTEXT_MENU: u32 = WM_APP + 0x46;

/// Deepest submenu level read into the host-drawn menu (WebView2's own menus nest one level).
const MAX_MENU_DEPTH: usize = 3;

/// Most rows read into the host-drawn menu, all levels together.
const MAX_MENU_ROWS: usize = 256;

/// What element the person right-clicked on inside the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetKind {
    Page,
    Image,
    SelectedText,
    Audio,
    Video,
}

impl TargetKind {
    fn from_wv2(raw: COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND) -> Self {
        match raw {
            COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE => Self::Image,
            COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_SELECTED_TEXT => Self::SelectedText,
            COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_AUDIO => Self::Audio,
            COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_VIDEO => Self::Video,
            _ => Self::Page,
        }
    }
}

/// Sanitized right-click target extracted from `ICoreWebView2ContextMenuTarget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MenuTarget {
    pub(crate) kind: TargetKind,
    pub(crate) link_url: Option<SiteUrl>,
    pub(crate) source_url: Option<SiteUrl>,
}

/// One Emblem custom item to insert at the top of the page context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CustomOpenItem {
    pub(crate) label: &'static str,
    pub(crate) url: SiteUrl,
}

/// Whether WebView2's built-in context menu item `name` (unlocalized COM `Name()`) should be
/// removed before showing the menu. `opens` is `false` for pending views without a tab.
pub(crate) fn should_drop_builtin(name: &str, opens: bool) -> bool {
    match name {
        // Replaced by Emblem's own "Open ... in New Tab" items or unsupported multi-window /
        // Edge profile actions.
        "openLinkInNewWindow"
        | "openLinkInNewTab"
        | "openLinkInNewProfile"
        | "openLinkInPrivateWindow"
        | "openLinkInIncognitoWindow"
        | "openImageInNewWindow"
        | "openImageInNewTab"
        | "openAudioInNewWindow"
        | "openAudioInNewTab"
        | "openVideoInNewWindow"
        | "openVideoInNewTab"
        // Edge-specific or unsupported on Windows (G-02).
        | "saveAs"
        | "share"
        | "cast"
        | "webCapture"
        | "webSelect"
        | "createQrCode"
        | "readAloud"
        | "translate"
        | "searchWebFor"
        | "searchWebForImage"
        | "visualSearch"
        | "inspectElement"
        | "viewSource"
        | "other" => true,
        // Native save-link/media items route through `DownloadStarting`; drop on pending views.
        "saveLinkAs" | "saveImageAs" | "saveAudioAs" | "saveVideoAs" => !opens,
        _ => false,
    }
}

/// Custom Emblem items to prepend to the context menu for `target`.
pub(crate) fn custom_open_items(target: &MenuTarget, opens: bool) -> Vec<CustomOpenItem> {
    if !opens {
        return Vec::new();
    }
    let mut items = Vec::new();
    if let Some(url) = target.link_url.clone() {
        items.push(CustomOpenItem {
            label: "Open Link in New Tab",
            url,
        });
    }
    if let Some(url) = target.source_url.clone() {
        let label = match target.kind {
            TargetKind::Image => Some("Open Image in New Tab"),
            TargetKind::Video => Some("Open Video in New Tab"),
            TargetKind::Audio => Some("Open Audio in New Tab"),
            TargetKind::Page | TargetKind::SelectedText => None,
        };
        if let Some(label) = label {
            items.push(CustomOpenItem { label, url });
        }
    }
    items
}

/// The URL a built-in Save item downloads, so it is pre-authorized only once that item is picked.
/// `None` for every other item.
pub(crate) fn save_pick_url<'a>(name: &str, target: &'a MenuTarget) -> Option<&'a SiteUrl> {
    match name {
        "saveLinkAs" => target.link_url.as_ref(),
        "saveImageAs" | "saveAudioAs" | "saveVideoAs" => target.source_url.as_ref(),
        _ => None,
    }
}

/// One row of the host-drawn menu, read from WebView2's (already pruned) item collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Row {
    Separator,
    Item {
        /// Localized label, with WebView2's `&` access keys (the same convention as Win32 menus).
        label: String,
        /// Shortcut text shown on the right (`"Ctrl+C"`), empty for none.
        shortcut: String,
        /// WebView2's `CommandId`, handed back as `SelectedCommandId` when picked.
        command_id: i32,
        /// Unlocalized `Name` (`"saveLinkAs"`, `"copy"`, ...; empty for Emblem's own items).
        name: String,
        enabled: bool,
        checked: bool,
    },
    Submenu {
        label: String,
        enabled: bool,
        rows: Vec<Row>,
    },
}

/// A command row's text: the label, then its shortcut after a tab (right-aligned by Win32).
pub(crate) fn row_text(label: &str, shortcut: &str) -> String {
    if shortcut.is_empty() {
        label.to_owned()
    } else {
        format!("{label}\t{shortcut}")
    }
}

/// The command rows in menu order (depth first): Win32 menu id `i + 1` is entry `i` (id `0` is
/// `TrackPopupMenuEx`'s "nothing picked"). [`append_rows`] numbers rows in the same order.
pub(crate) fn command_table(rows: &[Row]) -> Vec<(i32, String)> {
    fn walk(rows: &[Row], out: &mut Vec<(i32, String)>) {
        for row in rows {
            match row {
                Row::Separator => {}
                Row::Item {
                    command_id, name, ..
                } => out.push((*command_id, name.clone())),
                Row::Submenu { rows, .. } => walk(rows, out),
            }
        }
    }
    let mut out = Vec::new();
    walk(rows, &mut out);
    out
}

/// The entry `TrackPopupMenuEx` returned (`0` or less: closed with nothing picked).
pub(crate) fn picked(table: &[(i32, String)], returned: i32) -> Option<&(i32, String)> {
    let index = usize::try_from(returned).ok()?.checked_sub(1)?;
    table.get(index)
}

/// A context menu taken over from WebView2 and waiting to be shown on the UI thread. Dropping it
/// without a pick completes the deferral with nothing selected, so WebView2 is never left waiting.
pub(crate) struct PendingMenu {
    args: ICoreWebView2ContextMenuRequestedEventArgs,
    deferral: Option<ICoreWebView2Deferral>,
    rows: Vec<Row>,
    target: MenuTarget,
    /// Where the menu was asked for, relative to the WebView's bounds (the container's client).
    at: POINT,
}

impl PendingMenu {
    fn complete(&mut self, command_id: Option<i32>) {
        let Some(deferral) = self.deferral.take() else {
            return;
        };
        if let Some(id) = command_id {
            // SAFETY: hands the picked command back on the live, deferred event args.
            let _ok = unsafe { self.args.SetSelectedCommandId(id) };
        }
        // SAFETY: completes our own deferral once (taken out of the `Option` above).
        let _ok = unsafe { deferral.Complete() };
    }
}

impl Drop for PendingMenu {
    fn drop(&mut self) {
        self.complete(None);
    }
}

/// Shows the context menu queued on `rc` (from `WM_APP_CONTEXT_MENU`), then pre-authorizes a
/// picked Save item's URL and hands the pick back to WebView2.
pub(crate) fn run_pending(rc: &Rc<RefCell<ViewInner>>) {
    let (pending, hwnd, controller) = {
        let Ok(mut inner) = rc.try_borrow_mut() else {
            return;
        };
        if inner.inactive() {
            // Dropped below: the deferral completes with nothing picked.
            (inner.pending_menu.take(), None, None)
        } else {
            (
                inner.pending_menu.take(),
                Some(inner.hwnd),
                inner.controller.clone(),
            )
        }
    };
    let (Some(mut pending), Some(hwnd)) = (pending, hwnd) else {
        return;
    };
    let table = command_table(&pending.rows);
    let returned = show_menu(hwnd, &pending.rows, pending.at);
    if let Some(controller) = controller {
        // Keyboard focus was lifted to the window for the menu (`show_menu`): give it back.
        // SAFETY: moves focus into the live WebView2 controller on the UI thread.
        let _ok = unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
    }
    let Some((command_id, name)) = picked(&table, returned) else {
        return;
    };
    if let Some(url) = save_pick_url(name, &pending.target)
        && let Ok(mut inner) = rc.try_borrow_mut()
        && inner.tab.is_some()
        && !inner.inactive()
    {
        // The person picked Save: this one URL is theirs to download (one-shot).
        inner.download_trust.expect_save_pick(url, Instant::now());
    }
    pending.complete(Some(*command_id));
}

/// Shows `rows` as a native popup menu at `at` (client coordinates of `hwnd`) and returns the
/// picked Win32 menu id (`0` when closed with nothing picked).
fn show_menu(hwnd: HWND, rows: &[Row], at: POINT) -> i32 {
    let mut pt = at;
    // SAFETY: converts a point in our live container `HWND`'s client area to screen coordinates.
    let _ok = unsafe { ClientToScreen(hwnd, &mut pt) };
    // SAFETY: creates an empty popup menu, destroyed below with its submenus.
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return 0;
    };
    let mut next_id = 1_usize;
    append_rows(menu, rows, &mut next_id);
    // While the page has focus, keyboard focus sits in WebView2's own window (another process),
    // so keys would never reach this thread's menu loop: no arrows, Enter, Esc or access keys.
    // Bring the window forward and give it focus first (`run_pending` hands focus back).
    // SAFETY: `GetAncestor` reads our live container's top-level window on the UI thread.
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    if !root.is_invalid() {
        // SAFETY: our own top-level window on the UI thread; the person just right-clicked in it,
        // so it may take the foreground; focus moves within this thread's window tree.
        unsafe {
            let _fg = SetForegroundWindow(root);
            let _prev = SetFocus(Some(root));
        }
    }
    // SAFETY: runs the modal popup menu on the UI thread for our live container `HWND`;
    // `TPM_RETURNCMD | TPM_NONOTIFY` returns the picked id instead of posting `WM_COMMAND`.
    let returned = unsafe {
        TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        )
    };
    // SAFETY: destroys the menu created above (and the submenus attached to it).
    let _ok = unsafe { DestroyMenu(menu) };
    returned.0
}

/// Appends `rows` to `menu`, numbering command rows from `next_id` in [`command_table`]'s order.
fn append_rows(menu: HMENU, rows: &[Row], next_id: &mut usize) {
    for row in rows {
        match row {
            Row::Separator => {
                // SAFETY: appends a separator to our live popup menu.
                let _ok = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
            }
            Row::Item {
                label,
                shortcut,
                enabled,
                checked,
                ..
            } => {
                let id = *next_id;
                *next_id = next_id.saturating_add(1);
                let text = HSTRING::from(row_text(label, shortcut));
                let flags = item_flags(MF_STRING, *enabled, *checked);
                // SAFETY: appends a command row with a NUL-terminated `HSTRING` label.
                let _ok = unsafe { AppendMenuW(menu, flags, id, PCWSTR::from_raw(text.as_ptr())) };
            }
            Row::Submenu {
                label,
                enabled,
                rows,
            } => {
                // SAFETY: creates a submenu; once appended, `DestroyMenu` on the parent frees it.
                let Ok(sub) = (unsafe { CreatePopupMenu() }) else {
                    continue;
                };
                append_rows(sub, rows, next_id);
                let text = HSTRING::from(label.as_str());
                let flags = item_flags(MF_POPUP, *enabled, false);
                // SAFETY: attaches the live submenu `sub` (its handle is the item id for
                // `MF_POPUP`) with a NUL-terminated label.
                let appended = unsafe {
                    AppendMenuW(
                        menu,
                        flags,
                        sub.0.expose_provenance(),
                        PCWSTR::from_raw(text.as_ptr()),
                    )
                };
                if appended.is_err() {
                    // SAFETY: the submenu was not attached, so it is ours to destroy.
                    let _ok = unsafe { DestroyMenu(sub) };
                }
            }
        }
    }
}

fn item_flags(base: MENU_ITEM_FLAGS, enabled: bool, checked: bool) -> MENU_ITEM_FLAGS {
    let mut flags = base;
    if !enabled {
        flags |= MF_GRAYED;
    }
    if checked {
        flags |= MF_CHECKED;
    }
    flags
}

/// Returns indices (in descending order, ready for `RemoveValueAtIndex`) of redundant separators
/// (leading, trailing, or consecutive) in a menu represented as `is_separator` flags.
pub(crate) fn redundant_separator_indices(is_separator: &[bool]) -> Vec<usize> {
    let mut drop_indices = Vec::new();
    let mut prev_was_kept_item = false;
    let mut last_kept_sep: Option<usize> = None;

    for (idx, &sep) in is_separator.iter().enumerate() {
        if sep {
            if !prev_was_kept_item || last_kept_sep.is_some() {
                drop_indices.push(idx);
            } else {
                last_kept_sep = Some(idx);
            }
        } else {
            prev_was_kept_item = true;
            last_kept_sep = None;
        }
    }
    if let Some(trailing) = last_kept_sep {
        drop_indices.push(trailing);
    }
    drop_indices.sort_unstable_by(|a, b| b.cmp(a));
    drop_indices
}

/// Registers the `ICoreWebView2_11::ContextMenuRequested` handler on `webview`.
pub(crate) fn register(webview: &ICoreWebView2, rc: &Rc<RefCell<ViewInner>>) {
    let Ok(wv11) = webview.cast::<ICoreWebView2_11>() else {
        return;
    };
    let weak = Rc::downgrade(rc);
    let handler = ContextMenuRequestedEventHandler::create(Box::new(move |_sender, args| {
        wv::guard(|| {
            let Some(rc) = weak.upgrade() else { return };
            let Some(args) = args else { return };

            // SAFETY: reads the live menu item collection and click target from event args.
            let Ok(menu_items) = (unsafe { args.MenuItems() }) else {
                return;
            };
            // SAFETY: reads `ICoreWebView2ContextMenuTarget` from live event args.
            let Ok(target_com) = (unsafe { args.ContextMenuTarget() }) else {
                return;
            };
            let target = read_target(&target_com);

            let (tab, env, events, hwnd) = {
                let inner = rc.borrow();
                if inner.inactive() {
                    return;
                }
                (
                    inner.tab,
                    inner.environment.clone(),
                    Rc::clone(&inner.events),
                    inner.hwnd,
                )
            };

            let opens = tab.is_some();
            prune_builtin_items(&menu_items, opens);

            if let (Some(opener), Some(environment)) = (tab, env) {
                insert_custom_items(&menu_items, &environment, &target, opener, &events);
            }

            prune_separators(&menu_items);
            take_over(&rc, &args, &menu_items, target, hwnd);
        });
        Ok(())
    }));
    let mut token = 0_i64;
    // SAFETY: registers guarded `ContextMenuRequested` COM event handler on live `ICoreWebView2_11`.
    let _ok = unsafe { wv11.add_ContextMenuRequested(&handler, &mut token) };
}

/// Takes the menu over from WebView2 (deferral + `Handled`) and queues it for `run_pending` on the
/// UI thread. Leaves WebView2's own menu in place if any step fails.
fn take_over(
    rc: &Rc<RefCell<ViewInner>>,
    args: &ICoreWebView2ContextMenuRequestedEventArgs,
    menu_items: &ICoreWebView2ContextMenuItemCollection,
    target: MenuTarget,
    hwnd: HWND,
) {
    let mut budget = MAX_MENU_ROWS;
    let rows = read_rows(menu_items, 0, &mut budget);
    if command_table(&rows).is_empty() {
        return;
    }
    let mut at = POINT::default();
    // SAFETY: reads where the menu was asked for from live event args.
    if unsafe { args.Location(&mut at) }.is_err() {
        return;
    }
    // SAFETY: defers the live event so the menu can be shown after this callback returns.
    let Ok(deferral) = (unsafe { args.GetDeferral() }) else {
        return;
    };
    let pending = PendingMenu {
        args: args.clone(),
        deferral: Some(deferral),
        rows,
        target,
        at,
    };
    // SAFETY: tells WebView2 that Emblem shows this menu (its own menu is not shown).
    if unsafe { args.SetHandled(true) }.is_err() {
        // `pending` drops here: the deferral completes and WebView2 shows its own menu.
        return;
    }
    let replaced = {
        let Ok(mut inner) = rc.try_borrow_mut() else {
            return;
        };
        inner.pending_menu.replace(pending)
    };
    // An older menu that never got shown: completed with nothing picked, outside the borrow.
    drop(replaced);
    // SAFETY: `IsWindow` checks our container `HWND` on the UI thread; `PostMessageW` queues
    // `WM_APP_CONTEXT_MENU` so the modal menu loop never runs inside WebView2's callback.
    let posted = unsafe {
        IsWindow(Some(hwnd)).as_bool()
            && PostMessageW(Some(hwnd), WM_APP_CONTEXT_MENU, WPARAM(0), LPARAM(0)).is_ok()
    };
    if !posted {
        run_pending(rc);
    }
}

/// Reads WebView2's item tree into [`Row`]s, at most `budget` rows and [`MAX_MENU_DEPTH`] levels.
fn read_rows(
    items: &ICoreWebView2ContextMenuItemCollection,
    depth: usize,
    budget: &mut usize,
) -> Vec<Row> {
    let mut count = 0_u32;
    // SAFETY: reads the item count of a live menu collection.
    if unsafe { items.Count(&mut count) }.is_err() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for idx in 0..count {
        if *budget == 0 {
            break;
        }
        // SAFETY: reads the item at valid index `idx < count`.
        let Ok(item) = (unsafe { items.GetValueAtIndex(idx) }) else {
            continue;
        };
        if let Some(row) = read_row(&item, depth, budget) {
            *budget = budget.saturating_sub(1);
            rows.push(row);
        }
    }
    rows
}

fn read_row(item: &ICoreWebView2ContextMenuItem, depth: usize, budget: &mut usize) -> Option<Row> {
    let mut kind = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND::default();
    // SAFETY: reads the kind of a live menu item.
    unsafe { item.Kind(&mut kind) }.ok()?;
    if kind == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR {
        return Some(Row::Separator);
    }
    let label = read_text(|raw| {
        // SAFETY: reads the localized `Label` (`CoTaskMemAlloc`, freed by `read_text`).
        unsafe { item.Label(raw) }
    });
    let mut enabled = BOOL(0);
    // SAFETY: reads `IsEnabled` of a live menu item.
    let enabled = unsafe { item.IsEnabled(&mut enabled) }.is_ok() && enabled.as_bool();
    if kind == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SUBMENU {
        if depth >= MAX_MENU_DEPTH {
            return None;
        }
        // SAFETY: reads the children of a live submenu item.
        let children = unsafe { item.Children() }.ok()?;
        let rows = read_rows(&children, depth.saturating_add(1), budget);
        return (!command_table(&rows).is_empty()).then_some(Row::Submenu {
            label,
            enabled,
            rows,
        });
    }
    let mut command_id = 0_i32;
    // SAFETY: reads the `CommandId` of a live menu item.
    unsafe { item.CommandId(&mut command_id) }.ok()?;
    let name = read_text(|raw| {
        // SAFETY: reads the unlocalized `Name` (`CoTaskMemAlloc`, freed by `read_text`).
        unsafe { item.Name(raw) }
    });
    let shortcut = read_text(|raw| {
        // SAFETY: reads `ShortcutKeyDescription` (`CoTaskMemAlloc`, freed by `read_text`).
        unsafe { item.ShortcutKeyDescription(raw) }
    });
    let mut checked = BOOL(0);
    // SAFETY: reads `IsChecked` of a live menu item.
    let checked = unsafe { item.IsChecked(&mut checked) }.is_ok() && checked.as_bool();
    Some(Row::Item {
        label,
        shortcut,
        command_id,
        name,
        enabled,
        checked,
    })
}

/// Reads a `CoTaskMemAlloc` string out-parameter, empty when absent.
fn read_text(get: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> String {
    let mut raw = PWSTR::null();
    if get(&mut raw).is_ok() && !raw.is_null() {
        take_pwstr(raw)
    } else {
        String::new()
    }
}

fn read_target(target: &ICoreWebView2ContextMenuTarget) -> MenuTarget {
    let mut raw_kind = COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND::default();
    // SAFETY: reads target kind from live `ICoreWebView2ContextMenuTarget`.
    let _k = unsafe { target.Kind(&mut raw_kind) };
    let kind = TargetKind::from_wv2(raw_kind);

    let mut has_link = BOOL(0);
    // SAFETY: reads `HasLinkUri` from live target.
    let link_url = if unsafe { target.HasLinkUri(&mut has_link) }.is_ok() && has_link.as_bool() {
        let mut raw = PWSTR::null();
        // SAFETY: reads `LinkUri` (`CoTaskMemAlloc`) freed by `take_pwstr`.
        if unsafe { target.LinkUri(&mut raw) }.is_ok() && !raw.is_null() {
            nav::safe_url(&take_pwstr(raw))
        } else {
            None
        }
    } else {
        None
    };

    let mut has_source = BOOL(0);
    // SAFETY: reads `HasSourceUri` from live target.
    let source_url =
        if unsafe { target.HasSourceUri(&mut has_source) }.is_ok() && has_source.as_bool() {
            let mut raw = PWSTR::null();
            // SAFETY: reads `SourceUri` (`CoTaskMemAlloc`) freed by `take_pwstr`.
            if unsafe { target.SourceUri(&mut raw) }.is_ok() && !raw.is_null() {
                nav::safe_url(&take_pwstr(raw))
            } else {
                None
            }
        } else {
            None
        };

    MenuTarget {
        kind,
        link_url,
        source_url,
    }
}

fn prune_builtin_items(items: &ICoreWebView2ContextMenuItemCollection, opens: bool) {
    let mut count = 0_u32;
    // SAFETY: reads item count on live menu collection.
    if unsafe { items.Count(&mut count) }.is_err() {
        return;
    }
    for idx in (0..count).rev() {
        // SAFETY: reads menu item at valid index `idx < count`.
        let Ok(item) = (unsafe { items.GetValueAtIndex(idx) }) else {
            continue;
        };
        let mut raw_name = PWSTR::null();
        // SAFETY: reads unlocalized `Name` (`CoTaskMemAlloc`) freed by `take_pwstr`.
        if unsafe { item.Name(&mut raw_name) }.is_ok() && !raw_name.is_null() {
            let name = take_pwstr(raw_name);
            if should_drop_builtin(&name, opens) {
                // SAFETY: removes item at valid descending index `idx`.
                let _ok = unsafe { items.RemoveValueAtIndex(idx) };
            }
        }
    }
}

fn insert_custom_items(
    items: &ICoreWebView2ContextMenuItemCollection,
    environment: &ICoreWebView2Environment,
    target: &MenuTarget,
    opener: TabId,
    events: &Events,
) {
    let additions = custom_open_items(target, true);
    if additions.is_empty() {
        return;
    }
    let Ok(env9) = environment.cast::<ICoreWebView2Environment9>() else {
        return;
    };
    let mut insert_at = 0_u32;
    for entry in additions {
        let label = HSTRING::from(entry.label);
        // SAFETY: creates a custom command context menu item on live `ICoreWebView2Environment9`.
        let Ok(item) = (unsafe {
            env9.CreateContextMenuItem(
                PCWSTR::from_raw(label.as_ptr()),
                None,
                COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
            )
        }) else {
            continue;
        };
        let ev = Rc::clone(events);
        let url = entry.url;
        let handler = CustomItemSelectedEventHandler::create(Box::new(move |_sender, _args| {
            wv::guard(|| {
                ev(WebEvent::Opened {
                    opener,
                    surface: None,
                    url: Some(url.clone()),
                    gesture: true,
                    background: true,
                });
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: attaches guarded `CustomItemSelected` handler to our live custom menu item.
        if unsafe { item.add_CustomItemSelected(&handler, &mut token) }.is_ok() {
            // SAFETY: inserts custom item at `insert_at` in live menu collection.
            if unsafe { items.InsertValueAtIndex(insert_at, &item) }.is_ok() {
                insert_at = insert_at.saturating_add(1);
            }
        }
    }
    if insert_at > 0 {
        let empty = HSTRING::new();
        // SAFETY: creates a separator item to visually group Emblem's open-in-tab items.
        if let Ok(sep) = unsafe {
            env9.CreateContextMenuItem(
                PCWSTR::from_raw(empty.as_ptr()),
                None,
                COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR,
            )
        } {
            // SAFETY: inserts separator after our newly added items.
            let _ok = unsafe { items.InsertValueAtIndex(insert_at, &sep) };
        }
    }
}

fn prune_separators(items: &ICoreWebView2ContextMenuItemCollection) {
    let mut count = 0_u32;
    // SAFETY: reads count from live menu collection.
    if unsafe { items.Count(&mut count) }.is_err() || count == 0 {
        return;
    }
    let mut flags = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
    for idx in 0..count {
        let mut kind = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND::default();
        // SAFETY: reads menu item at valid index `idx < count`.
        let is_sep = unsafe { items.GetValueAtIndex(idx) }.is_ok_and(|item| {
            // SAFETY: reads item kind from live `ICoreWebView2ContextMenuItem`.
            unsafe { item.Kind(&mut kind) }.is_ok()
                && kind == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR
        });
        flags.push(is_sep);
    }
    for idx in redundant_separator_indices(&flags) {
        if let Ok(pos) = u32::try_from(idx) {
            // SAFETY: `pos` is a valid descending index computed from `0..count`.
            let _ok = unsafe { items.RemoveValueAtIndex(pos) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).expect("valid url")
    }

    #[test]
    fn edge_only_and_new_window_items_are_dropped_while_core_items_stay() {
        for dropped in [
            "openLinkInNewWindow",
            "openLinkInNewTab",
            "openLinkInPrivateWindow",
            "openImageInNewWindow",
            "saveAs",
            "share",
            "webCapture",
            "readAloud",
            "inspectElement",
            "searchWebFor",
        ] {
            assert!(should_drop_builtin(dropped, true), "should drop {dropped}");
            assert!(should_drop_builtin(dropped, false), "should drop {dropped}");
        }

        for kept in [
            "back",
            "forward",
            "reload",
            "print",
            "copyLink",
            "copyLinkLocation",
            "copyImage",
            "copy",
            "paste",
            "selectAll",
        ] {
            assert!(!should_drop_builtin(kept, true), "should keep {kept}");
            assert!(!should_drop_builtin(kept, false), "should keep {kept}");
        }

        // Save-link/image items stay on adopted tabs, drop on pending views.
        for save in ["saveLinkAs", "saveImageAs", "saveAudioAs", "saveVideoAs"] {
            assert!(!should_drop_builtin(save, true), "adopted keeps {save}");
            assert!(should_drop_builtin(save, false), "pending drops {save}");
        }
    }

    #[test]
    fn custom_open_items_cover_links_and_media_only_when_view_can_open() {
        let linked_image = MenuTarget {
            kind: TargetKind::Image,
            link_url: Some(url("https://example.test/post")),
            source_url: Some(url("https://example.test/pic.png")),
        };
        let items = custom_open_items(&linked_image, true);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].label, "Open Link in New Tab");
        assert_eq!(items[0].url.as_str(), "https://example.test/post");
        assert_eq!(items[1].label, "Open Image in New Tab");
        assert_eq!(items[1].url.as_str(), "https://example.test/pic.png");

        // Pending view gets no custom open items.
        assert!(custom_open_items(&linked_image, false).is_empty());

        // Plain page target gets no custom open items.
        let plain = MenuTarget {
            kind: TargetKind::Page,
            link_url: None,
            source_url: Some(url("https://example.test/page")),
        };
        assert!(custom_open_items(&plain, true).is_empty());
    }

    fn item(command_id: i32, name: &str) -> Row {
        Row::Item {
            label: format!("&{name}"),
            shortcut: String::new(),
            command_id,
            name: name.to_owned(),
            enabled: true,
            checked: false,
        }
    }

    #[test]
    fn only_a_picked_save_item_names_a_url_to_trust() {
        let target = MenuTarget {
            kind: TargetKind::Image,
            link_url: Some(url("https://example.com/page")),
            source_url: Some(url("https://cdn.example.com/a.png")),
        };
        assert_eq!(
            save_pick_url("saveLinkAs", &target).map(SiteUrl::as_str),
            Some("https://example.com/page")
        );
        for name in ["saveImageAs", "saveAudioAs", "saveVideoAs"] {
            assert_eq!(
                save_pick_url(name, &target).map(SiteUrl::as_str),
                Some("https://cdn.example.com/a.png")
            );
        }
        // Copy, Back, Emblem's own "Open ... in New Tab" (no name): nothing is trusted.
        for name in ["copyLinkLocation", "copyImage", "back", "reload", ""] {
            assert_eq!(save_pick_url(name, &target), None);
        }
        // Save link on a target without a link: nothing.
        let bare = MenuTarget {
            kind: TargetKind::Page,
            link_url: None,
            source_url: None,
        };
        assert_eq!(save_pick_url("saveLinkAs", &bare), None);
    }

    #[test]
    fn menu_ids_follow_the_rows_depth_first_and_zero_means_nothing_picked() {
        let rows = vec![
            item(900, ""),
            Row::Separator,
            item(50_120, "saveLinkAs"),
            Row::Submenu {
                label: "&Spelling".to_owned(),
                enabled: true,
                rows: vec![item(7, "spellA"), Row::Separator, item(8, "spellB")],
            },
            item(50_150, "copy"),
        ];
        let table = command_table(&rows);
        let names: Vec<&str> = table.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, ["", "saveLinkAs", "spellA", "spellB", "copy"]);
        assert_eq!(picked(&table, 2), Some(&(50_120, "saveLinkAs".to_owned())));
        assert_eq!(picked(&table, 4), Some(&(8, "spellB".to_owned())));
        assert_eq!(picked(&table, 5), Some(&(50_150, "copy".to_owned())));
        // Closed with nothing picked, or an id we never gave out.
        assert_eq!(picked(&table, 0), None);
        assert_eq!(picked(&table, -1), None);
        assert_eq!(picked(&table, 6), None);
    }

    #[test]
    fn row_text_puts_the_shortcut_after_a_tab() {
        assert_eq!(row_text("&Copy", "Ctrl+C"), "&Copy	Ctrl+C");
        assert_eq!(row_text("Save &link as", ""), "Save &link as");
    }

    #[test]
    fn redundant_separator_indices_removes_leading_trailing_and_adjacent() {
        // [sep, item, sep, sep, item, sep] -> remove 5, 3, 0
        let flags = [true, false, true, true, false, true];
        assert_eq!(redundant_separator_indices(&flags), vec![5, 3, 0]);

        // All separators -> remove all in descending order
        assert_eq!(redundant_separator_indices(&[true, true]), vec![1, 0]);

        // Clean menu -> remove nothing
        assert!(redundant_separator_indices(&[false, true, false]).is_empty());
    }
}
