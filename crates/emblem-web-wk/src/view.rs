//! One page view: a `WKWebView` with its own configuration, its delegate, and (for a private
//! tab) its own data store.
//!
//! The view is handed out bare (`WkEngine::native_view`): the app's `HostView` puts it inside its
//! own key-swallowing container, so this crate adds none. A sleep snapshot shown after a restore
//! is a subview of the web view itself, sized with it, removed when the page has loaded.

#![allow(unsafe_code)]

use std::cell::Cell;
use std::rc::{Rc, Weak};

use emblem_engine::WebError;
use emblem_primitives::{SiteUrl, SurfaceId, TabId};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSImage, NSImageScaling, NSImageView, NSView};
use objc2_foundation::{NSRect, NSString, NSURL, NSURLRequest};
use objc2_web_kit::{
    WKNavigation, WKUserContentController, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
};

use crate::delegates::Delegate;
use crate::dialog::Desk;
use crate::download::Downloads;
use crate::popup::Popups;

/// What every view's delegate shares with the engine: the event sink, the pending views, where
/// dialog handlers wait, the downloads and what to hide (the last four weakly: the engine owns them).
pub(crate) struct Links {
    pub(crate) events: crate::Events,
    pub(crate) popups: Weak<Popups>,
    pub(crate) desk: Weak<Desk>,
    pub(crate) downloads: Weak<Downloads>,
    /// What to hide (`curtain`).
    pub(crate) curtain: Weak<crate::curtain::Curtain>,
}

pub(crate) struct View {
    /// A reading view (`reader_view`): it loads nothing but its generated page, and keeps nothing
    /// to restore from (it is made again from the page the engine keeps).
    pub(crate) reader: bool,
    pub(crate) surface: SurfaceId,
    pub(crate) web: Retained<WKWebView>,
    pub(crate) delegate: Retained<Delegate>,
    /// A private tab's own store (the configuration holds it too; kept to hand to a nap).
    pub(crate) private_store: Option<Retained<WKWebsiteDataStore>>,
    /// The data store the view's configuration holds, whoever made it: the engine's store of a
    /// key, a private tab's own, or (for a pending view) the opener's, which WebKit's copy of the
    /// opener's configuration carries. A nap keeps it, so the view comes back on the same one.
    pub(crate) store: Retained<WKWebsiteDataStore>,
    /// Alive as long as this view: a save's completion that comes after the view went writes
    /// nothing (`page_tools::SaveTicket`).
    pub(crate) life: Rc<()>,
    attached: Cell<bool>,
}

impl View {
    /// A view for `tab`, or (`None`) a pending one: a page opened a window and no tab has it
    /// yet (`popup`).
    pub(crate) fn new(
        mtm: MainThreadMarker,
        tab: Option<TabId>,
        surface: SurfaceId,
        config: &WKWebViewConfiguration,
        private_store: Option<Retained<WKWebsiteDataStore>>,
        reader: bool,
        links: Links,
    ) -> View {
        // SAFETY: WKWebView's designated initializer on a fresh allocation, with a live
        // configuration, on the main thread.
        let web = unsafe {
            WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), NSRect::ZERO, config)
        };
        // R4: a private tab's page is never asked for its icons, and its bypasses are its own.
        let delegate = Delegate::new(mtm, tab, surface, private_store.is_some(), reader, links);
        delegate.attach(&web);
        // SAFETY: a property read of a live configuration on the main thread.
        let store = unsafe { config.websiteDataStore() };
        View {
            reader,
            surface,
            web,
            delegate,
            private_store,
            store,
            life: Rc::new(()),
            attached: Cell::new(true),
        }
    }

    /// The view's user content controller (where rule lists go).
    pub(crate) fn controller(&self) -> Retained<WKUserContentController> {
        // SAFETY: property reads of a live view on the main thread.
        unsafe { self.web.configuration().userContentController() }
    }

    /// The view as the app places it.
    pub(crate) fn ns_view(&self) -> Retained<NSView> {
        Retained::into_super(self.web.clone())
    }

    /// Starts loading `url`.
    pub(crate) fn load(&self, url: &SiteUrl) -> Result<(), WebError> {
        let ns_url = NSURL::URLWithString(&NSString::from_str(url.as_str()))
            .ok_or_else(|| WebError::new("WebKit cannot read this URL"))?;
        let request = NSURLRequest::requestWithURL(&ns_url);
        // SAFETY: loading a request in a live view on the main thread.
        let nav = unsafe { self.web.loadRequest(&request) };
        self.started(nav);
        Ok(())
    }

    /// Starts loading `html` as the page at `base` (a reading view's one load): relative things in
    /// it read against `base`, and the page is that site's as far as the content rules and the
    /// referrer are concerned. `Err` when WebKit cannot read `base`.
    pub(crate) fn load_html(&self, html: &str, base: &SiteUrl) -> Result<(), WebError> {
        let base = NSURL::URLWithString(&NSString::from_str(base.as_str()))
            .ok_or_else(|| WebError::new("WebKit cannot read this URL"))?;
        // SAFETY: loading a string in a live view on the main thread, with a live base URL.
        let nav = unsafe {
            self.web
                .loadHTMLString_baseURL(&NSString::from_str(html), Some(&base))
        };
        self.started(nav);
        Ok(())
    }

    /// WebKit started (or, with `None`, did not start) a load the engine asked for. One that did
    /// not start is over at once: `LoadFinished` now, so `tab.wait` does not wait for nothing.
    pub(crate) fn started(&self, nav: Option<Retained<WKNavigation>>) {
        match nav {
            Some(nav) => self.delegate.requested(&nav),
            None => self.delegate.load_over(),
        }
    }

    /// `interactionState`, when this WebKit has it and the page has one.
    pub(crate) fn interaction_state(&self) -> Option<Retained<AnyObject>> {
        if !crate::spi::has_interaction_state() {
            return None;
        }
        // SAFETY: the property exists (checked above); a read of a live view on the main thread.
        unsafe { self.web.interactionState() }
    }

    /// Restores `state` (from `interaction_state`), which loads the page it was on. Answers
    /// whether there is such a page: a tab that never committed one (blank, or its first load
    /// failed) restores an empty history, and nothing loads.
    pub(crate) fn restore(&self, state: &AnyObject) -> bool {
        // SAFETY: `state` came from `interactionState` of a view of this WebKit (the only thing
        // the setter takes), and the property exists (it was read); main thread.
        unsafe { self.web.setInteractionState(Some(state)) };
        // SAFETY: property reads of a live view on the main thread.
        unsafe { self.web.backForwardList().currentItem() }.is_some()
    }

    /// The page's URL now.
    pub(crate) fn url(&self) -> Option<Retained<NSURL>> {
        // SAFETY: a property read of a live view on the main thread.
        unsafe { self.web.URL() }
    }

    /// Shows `image` over the page until it has loaded.
    pub(crate) fn cover(&self, mtm: MainThreadMarker, image: &NSImage) {
        let cover = NSImageView::imageViewWithImage(image, mtm);
        cover.setImageScaling(NSImageScaling::ScaleAxesIndependently);
        cover.setFrame(self.web.bounds());
        cover.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        self.web.addSubview(&cover);
        self.delegate
            .cover_with(Retained::into_super(Retained::into_super(cover)));
    }

    /// Stops whatever the page is loading (a pending view that is destroyed).
    pub(crate) fn stop(&self) {
        // SAFETY: a call on a live view on the main thread.
        unsafe { self.web.stopLoading() };
    }

    /// No more callbacks from this view (and every dialog its page waits on is answered with a
    /// cancel, `Delegate::detach`), and it leaves the window. Called once, by drop.
    fn detach(&self) {
        if self.attached.replace(false) {
            self.delegate.detach(&self.web);
            self.web.removeFromSuperview();
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.detach();
    }
}
