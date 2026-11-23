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

/// An attached submenu: its place in the bar (the titles), the menu, its delegate (an `NSMenu`
/// and a `LazyDelegate` in the app, plain values in a test).
struct Attached<M, D> {
    menu: String,
    submenu: String,
    ns_menu: M,
    _delegate: D,
}

/// Keeps `new` in `attached` in place of the entry with the same titles, so there is at most one
/// per pair however often the bar is rebuilt. The old entry's menu, unless it is the same menu
/// again (`same`), lets go of its delegate (`unhook`); the old delegate goes with the entry.
fn keep<M, D>(
    attached: &mut Vec<Attached<M, D>>,
    new: Attached<M, D>,
    same: impl Fn(&M, &M) -> bool,
    unhook: impl Fn(&M),
) {
    if let Some(at) = attached
        .iter()
        .position(|a| a.menu == new.menu && a.submenu == new.submenu)
    {
        let old = attached.remove(at);
        if !same(&old.ns_menu, &new.ns_menu) {
            unhook(&old.ns_menu);
        }
    }
    attached.push(new);
}

thread_local! {
    /// The submenus attached now, at most one per pair of titles.
    static ATTACHED: RefCell<Vec<Attached<Retained<NSMenu>, Retained<LazyDelegate>>>> =
        const { RefCell::new(Vec::new()) };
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
        let new = Attached {
            menu: menu.to_owned(),
            submenu: submenu.to_owned(),
            ns_menu: target,
            _delegate: delegate,
        };
        // The old bar's menu lets go of its delegate (unless it is this same menu again).
        keep(
            &mut attached,
            new,
            |old, new| std::ptr::eq(&**old, &**new),
            |old| old.setDelegate(None),
        );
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
    use std::cell::Cell;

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

    /// A plain menu: its name and whether a delegate is set on it.
    struct Menu(&'static str, Cell<bool>);

    fn entry(
        menu: &str,
        submenu: &str,
        ns_menu: &Rc<Menu>,
        delegate: &Rc<()>,
    ) -> Attached<Rc<Menu>, Rc<()>> {
        ns_menu.1.set(true);
        Attached {
            menu: menu.to_owned(),
            submenu: submenu.to_owned(),
            ns_menu: ns_menu.clone(),
            _delegate: delegate.clone(),
        }
    }

    #[test]
    fn a_rebuilt_bar_replaces_its_entry_and_unhooks_the_old_menu() {
        // L6: what `attach` keeps, on plain values: one entry per pair of titles however often
        // the bar is rebuilt, the old menu without a delegate, the old delegate let go.
        let mut attached = Vec::new();
        let same = |a: &Rc<Menu>, b: &Rc<Menu>| Rc::ptr_eq(a, b);
        let unhook = |m: &Rc<Menu>| m.1.set(false);
        let (old_menu, old_delegate) = (Rc::new(Menu("old", Cell::new(false))), Rc::new(()));
        let closed = Rc::new(Menu("closed", Cell::new(false)));
        let closed_delegate = Rc::new(());
        keep(
            &mut attached,
            entry("History", "Recently Visited", &old_menu, &old_delegate),
            same,
            unhook,
        );
        keep(
            &mut attached,
            entry("History", "Recently Closed", &closed, &closed_delegate),
            same,
            unhook,
        );
        assert_eq!(attached.len(), 2);
        for _ in 0..3 {
            let (menu, delegate) = (Rc::new(Menu("new", Cell::new(false))), Rc::new(()));
            keep(
                &mut attached,
                entry("History", "Recently Visited", &menu, &delegate),
                same,
                unhook,
            );
            assert_eq!(attached.len(), 2, "one entry per pair of titles");
        }
        assert!(!old_menu.1.get(), "the old menu lets go of its delegate");
        assert_eq!(
            Rc::strong_count(&old_delegate),
            1,
            "the old delegate is let go"
        );
        assert!(
            closed.1.get() && Rc::strong_count(&closed_delegate) == 2,
            "the other entry stays"
        );
        // The same menu attached again keeps its (new) delegate.
        keep(
            &mut attached,
            entry("History", "Recently Closed", &closed, &Rc::new(())),
            same,
            unhook,
        );
        assert!(closed.1.get());
        assert_eq!(Rc::strong_count(&closed_delegate), 1);
        assert_eq!(attached.iter().filter(|a| a.ns_menu.0 == "new").count(), 1);
    }
}
