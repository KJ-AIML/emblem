//! Submenus filled when they open (P3e: History > Recently Visited, History > Recently Closed,
//! Bookmarks > All Bookmarks). GPUI builds each as an empty submenu; after every bar build the app
//! calls `attach`, which sets an `NSMenuDelegate` of this module on that submenu: when it opens it
//! asks `provider` for the rows of `root` (a folder's rows when a `Submenu` row opens), and a click
//! on a `Pick` row calls `on_pick` with its tag. A key press never builds rows.
//!
//! **How.** The delegate is an object of our own class, `EmblemLazyMenuDelegate`:
//! - `menuNeedsUpdate:` (AppKit asks it just before the menu shows) empties the menu and adds the
//!   provider's rows: a `Pick(tag)` row is an item whose target is the delegate, action `pick:`,
//!   tag `tag`; a `Submenu(key)` row has an empty submenu with a delegate of its own for `key`
//!   (filled when that one opens); `Disabled` is a greyed item with no action; `Separator` a line.
//! - `menuHasKeyEquivalent:forEvent:target:action:` answers NO, so AppKit's search of the bar for a
//!   key equivalent never asks for the rows (they have no keys).
//! - `pick:` calls `on_pick(tag)`.
//!
//! Every callback runs under `trampoline::guard` (R5). AppKit holds a menu's delegate and an item's
//! target weakly, so this module keeps them: the root delegates in a thread-local (one per
//! attached submenu, replaced when the same submenu is attached again: GPUI's `set_menus` builds
//! new `NSMenu`s every time, so the old ones and their delegates go then), a folder's delegate in
//! its parent delegate (replaced at the parent's next fill). Nothing runs at rest: no timer, no
//! observer; a delegate does work only when AppKit opens its menu.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSEvent, NSMenu, NSMenuDelegate, NSMenuItem};
use objc2_foundation::NSString;

use crate::trampoline;

/// One row of a lazy submenu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyItem {
    pub title: String,
    pub kind: LazyKind,
}

/// What a row of a lazy submenu is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LazyKind {
    /// A row that calls `on_pick` with this tag.
    Pick(u64),
    /// A submenu whose rows the provider gives for this tag, when it opens.
    Submenu(u64),
    /// A row that cannot be clicked ("Nothing yet").
    Disabled,
    /// A separator line.
    Separator,
}

/// What gives a submenu its rows: called with the submenu's key (the `root` of `attach`, or a
/// `Submenu` row's tag) each time the submenu opens.
pub type Provider = Rc<dyn Fn(u64) -> Vec<LazyItem>>;

/// What a click on a `Pick` row calls, with the row's tag.
pub type OnPick = Rc<dyn Fn(u64)>;

/// The delegate's state: what it fills, from what, and the folders' delegates of its last fill.
pub struct Ivars {
    key: u64,
    provider: Provider,
    on_pick: OnPick,
    /// The submenus of the last fill's `Submenu` rows, each with its delegate (AppKit holds a
    /// delegate weakly).
    children: RefCell<Vec<(Retained<NSMenu>, Retained<LazyDelegate>)>>,
}

/// The `SEL *` out-parameter of `menuHasKeyEquivalent:forEvent:target:action:` (objc2's `Sel`
/// has no pointer encoding). Never read or written here.
#[repr(transparent)]
struct SelSlot(*const c_void);

// SAFETY: `SelSlot` is `repr(transparent)` over a pointer-sized value, which is what a `SEL` is;
// its Objective-C type is a selector.
unsafe impl Encode for SelSlot {
    const ENCODING: Encoding = Encoding::Sel;
}

// SAFETY: a pointer to a `SelSlot` is a pointer to a selector (`SEL *`).
unsafe impl RefEncode for SelSlot {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Sel);
}

define_class!(
    // SAFETY: NSObject is a valid superclass with no subclassing rules; the ivars are plain Rust
    // data, only touched on the main thread (`MainThreadOnly`). The methods below have the exact
    // signatures AppKit declares for them (NSMenuDelegate, and an item action `- pick:(id)`).
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemLazyMenuDelegate"]
    #[ivars = Ivars]
    pub struct LazyDelegate;

    impl LazyDelegate {
        // SAFETY: an item action: `- (void)pick:(id)sender`; the sender is the item clicked.
        #[unsafe(method(pick:))]
        fn pick(&self, sender: Option<&NSMenuItem>) {
            trampoline::guard(|| {
                let Some(tag) = sender.and_then(|item| u64::try_from(item.tag()).ok()) else {
                    return;
                };
                (self.ivars().on_pick)(tag);
            });
        }

        // SAFETY: NSMenuDelegate's `- (BOOL)menuHasKeyEquivalent:(NSMenu *)menu
        // forEvent:(NSEvent *)event target:(id *)target action:(SEL *)action`. The out-parameters
        // are left alone: the answer is NO.
        #[unsafe(method(menuHasKeyEquivalent:forEvent:target:action:))]
        fn has_key_equivalent(
            &self,
            _menu: &NSMenu,
            _event: &NSEvent,
            _target: *mut *mut AnyObject,
            _action: *mut SelSlot,
        ) -> bool {
            // No row has a key: AppKit must not ask for the rows to look for one.
            trampoline::guard(|| false)
        }
    }

    // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
    unsafe impl NSObjectProtocol for LazyDelegate {}

    // SAFETY: the method matches NSMenuDelegate's declaration (objc2-app-kit's).
    unsafe impl NSMenuDelegate for LazyDelegate {
        // SAFETY: `- (void)menuNeedsUpdate:(NSMenu *)menu`.
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            trampoline::guard(|| self.fill(menu));
        }
    }
);

impl LazyDelegate {
    fn new(mtm: MainThreadMarker, key: u64, provider: Provider, on_pick: OnPick) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            key,
            provider,
            on_pick,
            children: RefCell::new(Vec::new()),
        });
        // SAFETY: NSObject's `init` on a freshly allocated delegate whose ivars are set.
        unsafe { msg_send![super(this), init] }
    }

    /// Puts the provider's rows in `menu`, in place of what it had.
    fn fill(&self, menu: &NSMenu) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let ivars = self.ivars();
        // Asked first, with nothing of ours borrowed: the provider may do anything.
        let rows = (ivars.provider)(ivars.key);
        let old = std::mem::take(&mut *ivars.children.borrow_mut());
        for (submenu, _) in &old {
            submenu.setDelegate(None);
        }
        menu.removeAllItems();
        let mut children = Vec::new();
        for row in rows {
            let item = match row.kind {
                LazyKind::Separator => NSMenuItem::separatorItem(mtm),
                LazyKind::Disabled => plain_item(mtm, &row.title),
                LazyKind::Pick(tag) => match isize::try_from(tag) {
                    Ok(tag) => {
                        let item = action_item(mtm, &row.title);
                        let target: &AnyObject = self;
                        // SAFETY: the target is this delegate, which answers `pick:` (the item's
                        // action); AppKit holds it weakly and it lives as long as the menu it
                        // fills (the thread-local, or its parent delegate, keeps it).
                        unsafe { item.setTarget(Some(target)) };
                        item.setTag(tag);
                        item
                    }
                    // A tag AppKit cannot carry: a row that cannot be clicked.
                    Err(_) => plain_item(mtm, &row.title),
                },
                LazyKind::Submenu(key) => {
                    let item = plain_item(mtm, &row.title);
                    let submenu =
                        NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(&row.title));
                    let delegate =
                        LazyDelegate::new(mtm, key, ivars.provider.clone(), ivars.on_pick.clone());
                    submenu.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
                    item.setSubmenu(Some(&submenu));
                    children.push((submenu, delegate));
                    item
                }
            };
            menu.addItem(&item);
        }
        *ivars.children.borrow_mut() = children;
        drop(old);
    }
}

/// An item with no action: greyed by AppKit (its menus enable items automatically), unless it has
/// a submenu.
fn plain_item(mtm: MainThreadMarker, title: &str) -> Retained<NSMenuItem> {
    // SAFETY: a nil action is allowed (`selector` is optional), and the key equivalent is empty.
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            None,
            &NSString::from_str(""),
        )
    }
}

/// An item whose action is `pick:` (its target is set by the caller).
fn action_item(mtm: MainThreadMarker, title: &str) -> Retained<NSMenuItem> {
    // SAFETY: `pick:` is a valid selector, the one `LazyDelegate` defines with one object argument.
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(sel!(pick:)),
            &NSString::from_str(""),
        )
    }
}

/// An attached submenu: its place in the bar (the titles), the `NSMenu`, its delegate.
struct Attached {
    menu: String,
    submenu: String,
    ns_menu: Retained<NSMenu>,
    _delegate: Retained<LazyDelegate>,
}

thread_local! {
    /// The submenus attached now, at most one per pair of titles.
    static ATTACHED: RefCell<Vec<Attached>> = const { RefCell::new(Vec::new()) };
}

/// Attaches the lazy filler to the submenu titled `submenu` of the top menu titled `menu` in the
/// app's main menu. `false` when there is no such submenu, or off the main thread. Attaching the
/// same titles again (after a new bar) replaces the old delegate, which lets go of the old menu.
pub fn attach(
    menu: &str,
    submenu: &str,
    root: u64,
    provider: Rc<dyn Fn(u64) -> Vec<LazyItem>>,
    on_pick: Rc<dyn Fn(u64)>,
) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(bar) = NSApplication::sharedApplication(mtm).mainMenu() else {
        return false;
    };
    let Some(target) = find_by_titles(bar, menu, submenu, |m: &Retained<NSMenu>, title| {
        m.itemWithTitle(&NSString::from_str(title))
            .and_then(|item| item.submenu())
    }) else {
        return false;
    };
    let delegate = LazyDelegate::new(mtm, root, provider, on_pick);
    target.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    ATTACHED.with(|attached| {
        let Ok(mut attached) = attached.try_borrow_mut() else {
            return;
        };
        if let Some(at) = attached
            .iter()
            .position(|a| a.menu == menu && a.submenu == submenu)
        {
            let old = attached.remove(at);
            // The old bar's menu lets go of its delegate (unless it is this same menu again).
            if !std::ptr::eq(&*old.ns_menu, &*target) {
                old.ns_menu.setDelegate(None);
            }
        }
        attached.push(Attached {
            menu: menu.to_owned(),
            submenu: submenu.to_owned(),
            ns_menu: target,
            _delegate: delegate,
        });
    });
    true
}

/// How many submenus are attached now (on this thread): the three of the bar at most, however
/// often it was rebuilt.
pub fn attached() -> usize {
    ATTACHED.with(|attached| attached.try_borrow().map_or(0, |a| a.len()))
}

/// The submenu titled `submenu` of the menu titled `menu` in `bar`, where `child(m, title)` is the
/// submenu of `m`'s item titled `title`. Plain logic, so a test runs it on a plain tree.
fn find_by_titles<M>(
    bar: M,
    menu: &str,
    submenu: &str,
    child: impl Fn(&M, &str) -> Option<M>,
) -> Option<M> {
    let top = child(&bar, menu)?;
    child(&top, submenu)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A menu as a plain tree: a title and the items, each with its submenu.
    #[derive(Debug, Clone, PartialEq)]
    struct Tree(&'static str, Vec<Tree>);

    fn child(m: &Tree, title: &str) -> Option<Tree> {
        m.1.iter().find(|t| t.0 == title).cloned()
    }

    #[test]
    fn a_submenu_is_found_by_its_menu_and_its_own_title() {
        let bar = Tree(
            "",
            vec![
                Tree("File", vec![Tree("Recently Closed", vec![])]),
                Tree(
                    "History",
                    vec![
                        Tree("Recently Visited", vec![Tree("x", vec![])]),
                        Tree("Recently Closed", vec![]),
                    ],
                ),
            ],
        );
        assert_eq!(
            find_by_titles(bar.clone(), "History", "Recently Visited", child),
            Some(Tree("Recently Visited", vec![Tree("x", vec![])]))
        );
        // The one under History, not File's item of the same name.
        assert_eq!(
            find_by_titles(bar.clone(), "History", "Recently Closed", child),
            Some(Tree("Recently Closed", vec![]))
        );
        assert_eq!(find_by_titles(bar.clone(), "Bookmarks", "All", child), None);
        assert_eq!(find_by_titles(bar, "History", "Show All", child), None);
    }

    #[test]
    fn attach_is_main_thread_only() {
        // libtest runs this on a worker thread: nothing is attached.
        let provider: Provider = Rc::new(|_| Vec::new());
        let on_pick: OnPick = Rc::new(|_| {});
        assert!(!attach("History", "Recently Visited", 1, provider, on_pick));
        assert_eq!(attached(), 0);
    }
}
