//! The page's context menu (WebKit's own `NSMenu`), adjusted before it shows.
//!
//! Emblem has one window (several windows are planned for 0.2), and WebKit's menu offers items
//! that do not fit it, or that do nothing without private API:
//! - **"Open Link / Image / Video in New Window"** would be a pop-up to WebKit's `createWebView…`
//!   with no gesture the page saw (a native menu item is no DOM event), so it was listed as
//!   blocked. It is shown as "Open … in New Tab" and, when picked, arms the delegate's
//!   `MenuChoice` (`MenuIntent::OpenTab`) before WebKit's own action runs: the window WebKit then
//!   asks for becomes a background tab, the person's own (`gesture::window_plan`).
//! - **"Download Linked File / Image / Video"** goes, in WebKit, to a download that only the
//!   private navigation-delegate method `_webView:contextMenuDidCreateDownload:` receives; without
//!   it nothing happens. When picked, it arms `MenuIntent::Download` and runs WebKit's action of
//!   the matching "Open … in New Window" item of the same menu (it names the same link, image or
//!   video): the `createWebView…` that follows carries the address, which the delegate downloads
//!   with the public `startDownloadUsingRequest:completionHandler:` into the usual downloads
//!   (`download`), as the person's own. With no matching item in the menu it is dropped: a control
//!   that does nothing is worse than none.
//! - **A reading view, or a view with no tab yet** opens no window and downloads nothing: those
//!   items are dropped there.
//! - Everything else (Back, Forward, Reload, Open Link, Copy Link, Copy Image, Look Up, ...) is
//!   left as WebKit made it.
//!
//! Public API only: `-[NSView willOpenMenu:withEvent:]` overridden in a `WKWebView` subclass
//! (`PageView`), `NSMenuItem`'s `identifier`, `title`, `target` and `action`, and
//! `-[NSApplication sendAction:to:from:]` to run the item's own action (whatever WebKit set; no
//! selector of WebKit's is named here). The identifiers are the string values WebKit gives its
//! items (`WKMenuItemIdentifier…`); an item whose identifier is unknown (a WebKit that renamed
//! one) is left alone, so the worst case is WebKit's old behaviour, never a broken item.

#![allow(unsafe_code)]

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSEvent, NSMenu, NSMenuItem, NSResponder, NSUserInterfaceItemIdentification, NSView,
};
use objc2_foundation::{NSRect, NSString};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};

use crate::delegates::Delegate;
use crate::gesture::MenuIntent;
use crate::wk;

/// WebKit's identifiers of the items this module changes.
pub(crate) const OPEN_LINK_IN_NEW_WINDOW: &str = "WKMenuItemIdentifierOpenLinkInNewWindow";
pub(crate) const OPEN_IMAGE_IN_NEW_WINDOW: &str = "WKMenuItemIdentifierOpenImageInNewWindow";
pub(crate) const OPEN_MEDIA_IN_NEW_WINDOW: &str = "WKMenuItemIdentifierOpenMediaInNewWindow";
pub(crate) const DOWNLOAD_LINKED_FILE: &str = "WKMenuItemIdentifierDownloadLinkedFile";
pub(crate) const DOWNLOAD_IMAGE: &str = "WKMenuItemIdentifierDownloadImage";
pub(crate) const DOWNLOAD_MEDIA: &str = "WKMenuItemIdentifierDownloadMedia";

/// What to do with one item of the menu (`plan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ItemPlan {
    /// Leave it as WebKit made it.
    Keep,
    /// Take it out of the menu.
    Drop,
    /// When picked: arm `intent`, then run the WebKit action of item `via` (an index into the
    /// menu's items: itself, or the "Open … in New Window" item that names the same address).
    /// `title`: its new title, if it changes.
    Retarget {
        intent: MenuIntent,
        via: usize,
        title: Option<String>,
    },
}

/// The "Open … in New Window" item that names the same address as a download item.
fn opener_of(download: &str) -> Option<&'static str> {
    match download {
        DOWNLOAD_LINKED_FILE => Some(OPEN_LINK_IN_NEW_WINDOW),
        DOWNLOAD_IMAGE => Some(OPEN_IMAGE_IN_NEW_WINDOW),
        DOWNLOAD_MEDIA => Some(OPEN_MEDIA_IN_NEW_WINDOW),
        _ => None,
    }
}

/// "Open Link in New Window" → "Open Link in New Tab" ("Open Video in New Window" → "… New
/// Tab"). A title without "New Window" (another language) gets a fixed English one.
fn tab_title(id: &str, title: &str) -> String {
    if title.contains("New Window") {
        return title.replace("New Window", "New Tab");
    }
    match id {
        OPEN_IMAGE_IN_NEW_WINDOW => "Open Image in New Tab",
        OPEN_MEDIA_IN_NEW_WINDOW => "Open in New Tab",
        _ => "Open Link in New Tab",
    }
    .to_owned()
}

/// What to do with each of a menu's `items` (identifier, title), in order. `opens` is false for
/// a view that may open no window (a reading view, a pending view): its new-window and download
/// items are dropped.
pub(crate) fn plan(items: &[(Option<&str>, &str)], opens: bool) -> Vec<ItemPlan> {
    let index_of = |id: &str| items.iter().position(|(i, _)| *i == Some(id));
    items
        .iter()
        .enumerate()
        .map(|(n, (id, title))| {
            let Some(id) = *id else {
                return ItemPlan::Keep;
            };
            let opener = matches!(
                id,
                OPEN_LINK_IN_NEW_WINDOW | OPEN_IMAGE_IN_NEW_WINDOW | OPEN_MEDIA_IN_NEW_WINDOW
            );
            let download = opener_of(id);
            if !opens && (opener || download.is_some()) {
                return ItemPlan::Drop;
            }
            if opener {
                return ItemPlan::Retarget {
                    intent: MenuIntent::OpenTab,
                    via: n,
                    title: Some(tab_title(id, title)),
                };
            }
            match download.map(index_of) {
                Some(Some(via)) => ItemPlan::Retarget {
                    intent: MenuIntent::Download,
                    via,
                    title: None,
                },
                // A download with nothing to carry its address: it would do nothing.
                Some(None) => ItemPlan::Drop,
                None => ItemPlan::Keep,
            }
        })
        .collect()
}

/// One changed item of the menu on show: picked (`chosen`), it arms `intent` and runs WebKit's
/// action (`target`, `action`, as WebKit set them before any change) with `via` as the sender
/// (WebKit reads which action it is from the sender).
pub(crate) struct Entry {
    pub(crate) chosen: Retained<NSMenuItem>,
    pub(crate) intent: MenuIntent,
    pub(crate) via: Retained<NSMenuItem>,
    pub(crate) target: Option<Retained<AnyObject>>,
    pub(crate) action: Sel,
}

/// Applies `plan` to `menu` (see the module docs), with `target` as the target of every changed
/// item. Answers the entries the target must keep until the next menu.
pub(crate) fn apply(menu: &NSMenu, opens: bool, target: &AnyObject) -> Vec<Entry> {
    let items: Vec<Retained<NSMenuItem>> = menu.itemArray().iter().collect();
    let named: Vec<(Option<String>, String)> = items
        .iter()
        .map(|i| (i.identifier().map(|s| s.to_string()), i.title().to_string()))
        .collect();
    let refs: Vec<(Option<&str>, &str)> = named
        .iter()
        .map(|(id, title)| (id.as_deref(), title.as_str()))
        .collect();
    let plans = plan(&refs, opens);
    // Every original target and action is read before any item is changed: a download item runs
    // the action its "Open … in New Window" item had, which is changed too.
    let mut entries = Vec::new();
    let mut dropped = Vec::new();
    for (item, plan) in items.iter().zip(&plans) {
        match plan {
            ItemPlan::Keep => {}
            ItemPlan::Drop => dropped.push(item.clone()),
            ItemPlan::Retarget { intent, via, .. } => {
                let Some(via) = items.get(*via) else {
                    dropped.push(item.clone());
                    continue;
                };
                let Some(action) = via.action() else {
                    // Nothing WebKit would run: the item would do nothing.
                    dropped.push(item.clone());
                    continue;
                };
                entries.push(Entry {
                    chosen: item.clone(),
                    intent: *intent,
                    via: via.clone(),
                    target: via.target(),
                    action,
                });
            }
        }
    }
    let chosen = objc2::sel!(emblemMenuChosen:);
    for (item, plan) in items.iter().zip(&plans) {
        let ItemPlan::Retarget { title, .. } = plan else {
            continue;
        };
        if !entries.iter().any(|e| std::ptr::eq(&*e.chosen, &**item)) {
            continue;
        }
        if let Some(title) = title {
            item.setTitle(&NSString::from_str(title));
        }
        // SAFETY: `target` is the delegate, which outlives the menu's use of it (the view keeps
        // it) and answers `emblemMenuChosen:` (`Delegate::menu_chosen`), on the main thread.
        unsafe {
            item.setTarget(Some(target));
            item.setAction(Some(chosen));
        }
    }
    for item in dropped {
        menu.removeItem(&item);
    }
    entries
}

define_class!(
    // SAFETY: WKWebView is an NSView subclass that may be subclassed (public, not final); no
    // ivars; main thread only. The one override has the signature AppKit declares and calls
    // super first.
    #[unsafe(super(WKWebView, NSView, NSResponder, objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemWkPageView"]
    pub(crate) struct PageView;

    impl PageView {
        // SAFETY: `- (void)willOpenMenu:(NSMenu *)menu withEvent:(NSEvent *)event` (NSView).
        #[unsafe(method(willOpenMenu:withEvent:))]
        fn will_open_menu(&self, menu: &NSMenu, event: &NSEvent) {
            wk::guard(|| {
                // SAFETY: the superclass's own implementation, with the arguments AppKit gave.
                let () = unsafe { msg_send![super(self), willOpenMenu: menu, withEvent: event] };
                // SAFETY: a property read of a live view on the main thread.
                let delegate = unsafe { self.navigationDelegate() };
                if let Some(delegate) = delegate.as_deref().and_then(|d| {
                    AsRef::<AnyObject>::as_ref(d).downcast_ref::<Delegate>()
                }) {
                    delegate.rewrite_menu(menu);
                }
            });
        }
    }
);

impl PageView {
    /// A page view (a `WKWebView` with the menu override) made with `config`.
    pub(crate) fn make(
        mtm: MainThreadMarker,
        config: &WKWebViewConfiguration,
    ) -> Retained<WKWebView> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: WKWebView's designated initializer on a fresh allocation of a subclass with no
        // ivars of its own, with a live configuration, on the main thread.
        let view: Retained<PageView> =
            unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO, configuration: config] };
        Retained::into_super(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items<'a>(list: &[(&'a str, &'a str)]) -> Vec<(Option<&'a str>, &'a str)> {
        list.iter()
            .map(|(id, title)| ((!id.is_empty()).then_some(*id), *title))
            .collect()
    }

    /// WebKit's menu for a link around an image, as macOS 27 shows it (identifiers and titles).
    fn link_and_image() -> Vec<(&'static str, &'static str)> {
        vec![
            ("WKMenuItemIdentifierOpenLink", "Open Link"),
            (OPEN_LINK_IN_NEW_WINDOW, "Open Link in New Window"),
            (DOWNLOAD_LINKED_FILE, "Download Linked File"),
            ("", ""), // a separator
            ("WKMenuItemIdentifierCopyLink", "Copy Link"),
            ("", ""),
            (OPEN_IMAGE_IN_NEW_WINDOW, "Open Image in New Window"),
            (DOWNLOAD_IMAGE, "Download Image"),
            ("WKMenuItemIdentifierCopyImage", "Copy Image"),
            ("WKMenuItemIdentifierGoBack", "Back"),
            ("WKMenuItemIdentifierReload", "Reload"),
        ]
    }

    #[test]
    fn new_window_items_open_a_tab_and_say_so() {
        let menu = link_and_image();
        let got = plan(&items(&menu), true);
        assert_eq!(
            got[1],
            ItemPlan::Retarget {
                intent: MenuIntent::OpenTab,
                via: 1,
                title: Some("Open Link in New Tab".to_owned())
            }
        );
        assert_eq!(
            got[6],
            ItemPlan::Retarget {
                intent: MenuIntent::OpenTab,
                via: 6,
                title: Some("Open Image in New Tab".to_owned())
            }
        );
        let video = plan(
            &items(&[(OPEN_MEDIA_IN_NEW_WINDOW, "Open Video in New Window")]),
            true,
        );
        assert_eq!(
            video[0],
            ItemPlan::Retarget {
                intent: MenuIntent::OpenTab,
                via: 0,
                title: Some("Open Video in New Tab".to_owned())
            }
        );
        // Another language's title gets an English one that says what it does.
        let other = plan(
            &items(&[(OPEN_LINK_IN_NEW_WINDOW, "Ouvrir dans une nouvelle fenêtre")]),
            true,
        );
        assert_eq!(
            other[0],
            ItemPlan::Retarget {
                intent: MenuIntent::OpenTab,
                via: 0,
                title: Some("Open Link in New Tab".to_owned())
            }
        );
    }

    #[test]
    fn downloads_run_through_the_matching_open_item_and_keep_their_title() {
        let menu = link_and_image();
        let got = plan(&items(&menu), true);
        assert_eq!(
            got[2],
            ItemPlan::Retarget {
                intent: MenuIntent::Download,
                via: 1,
                title: None
            },
            "Download Linked File names the link: Open Link in New Window's address"
        );
        assert_eq!(
            got[7],
            ItemPlan::Retarget {
                intent: MenuIntent::Download,
                via: 6,
                title: None
            },
            "Download Image names the image"
        );
        let media = plan(
            &items(&[
                (DOWNLOAD_MEDIA, "Download Video"),
                (OPEN_MEDIA_IN_NEW_WINDOW, "Open Video in New Window"),
            ]),
            true,
        );
        assert_eq!(
            media[0],
            ItemPlan::Retarget {
                intent: MenuIntent::Download,
                via: 1,
                title: None
            }
        );
    }

    #[test]
    fn a_download_with_no_open_item_to_carry_it_is_dropped() {
        let got = plan(&items(&[(DOWNLOAD_IMAGE, "Download Image")]), true);
        assert_eq!(got, [ItemPlan::Drop]);
    }

    #[test]
    fn everything_else_is_left_as_webkit_made_it() {
        let menu = link_and_image();
        let got = plan(&items(&menu), true);
        for n in [0, 3, 4, 5, 8, 9, 10] {
            assert_eq!(got[n], ItemPlan::Keep, "{:?}", menu[n]);
        }
        let unknown = plan(&items(&[("WKMenuItemIdentifierSomethingNew", "New")]), true);
        assert_eq!(unknown, [ItemPlan::Keep]);
    }

    #[test]
    fn a_view_that_opens_nothing_drops_its_window_and_download_items() {
        let menu = link_and_image();
        let got = plan(&items(&menu), false);
        for n in [1, 2, 6, 7] {
            assert_eq!(got[n], ItemPlan::Drop, "{:?}", menu[n]);
        }
        for n in [0, 4, 8, 9, 10] {
            assert_eq!(got[n], ItemPlan::Keep, "{:?}", menu[n]);
        }
    }
}
