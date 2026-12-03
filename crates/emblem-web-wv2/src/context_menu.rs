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
//!   for adopted tabs (pre-authorizing the target URL in `TrustTracker` so the download goes
//!   straight into Emblem's downloads list via `DownloadStarting`), and drops them on pending
//!   views that cannot open windows or downloads yet.
//! - Prunes leading, trailing, and consecutive duplicate separators left behind by dropped items.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use emblem_engine::WebEvent;
use emblem_primitives::{SiteUrl, TabId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_AUDIO, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_SELECTED_TEXT,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_VIDEO, ICoreWebView2, ICoreWebView2_11,
    ICoreWebView2ContextMenuItemCollection, ICoreWebView2ContextMenuTarget,
    ICoreWebView2Environment, ICoreWebView2Environment9,
};
use webview2_com::{ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler, take_pwstr};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};

use crate::view::ViewInner;
use crate::{Events, nav, wv};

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

            let (tab, env, events) = {
                let mut inner = rc.borrow_mut();
                if inner.inactive() {
                    return;
                }
                let tab = inner.tab;
                if tab.is_some() {
                    // Pre-authorize native `saveLinkAs` / `saveImageAs` / `saveMediaAs` targets
                    // for their exact URL only so unrelated drive-by scripts never become trusted.
                    let now = Instant::now();
                    if let Some(url) = target.link_url.as_ref() {
                        inner.download_trust.expect_url_only(url, now);
                    }
                    if let Some(url) = target.source_url.as_ref() {
                        inner.download_trust.expect_url_only(url, now);
                    }
                }
                (tab, inner.environment.clone(), Rc::clone(&inner.events))
            };

            let opens = tab.is_some();
            prune_builtin_items(&menu_items, opens);

            if let (Some(opener), Some(environment)) = (tab, env) {
                insert_custom_items(&menu_items, &environment, &target, opener, &events);
            }

            prune_separators(&menu_items);
        });
        Ok(())
    }));
    let mut token = 0_i64;
    // SAFETY: registers guarded `ContextMenuRequested` COM event handler on live `ICoreWebView2_11`.
    let _ok = unsafe { wv11.add_ContextMenuRequested(&handler, &mut token) };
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
