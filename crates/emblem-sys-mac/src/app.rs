//! The application as AppKit sees it: bring an Emblem that is already running (by pid) to the
//! front, send an edit command (undo, redo) to whatever has the keyboard, hand a link for
//! another app to macOS (`open_external`), and name the app that would take it (`app_name_for`,
//! for "Open <app> to handle this link?").
//!
//! The standard menus' two AppKit halves that GPUI at the pinned revision does not do: the About
//! panel (`show_about`) and the Help menu (`set_help_menu`, which makes AppKit put its search field
//! in the menu the app names "Help"), and Close Tab's look at the key window
//! (`close_tab_in_native_panel`: ⌘W with the About panel in front closes the panel, not a tab).
//! Hide, Hide Others, Show All, Minimize and Zoom are GPUI's own
//! (`App::hide`, `Window::minimize_window`, ...), so the app does them without AppKit calls.
//!
//! GPUI builds the menu bar (`set_menus`). Its `OsAction` items send `cut:`, `copy:`, `paste:` and
//! `selectAll:` down the responder chain, so a page that has the keyboard gets them. Undo and redo
//! are GPUI actions there instead (`handleGPUIMenuItem:`); [`send_edit`] is how the app passes
//! them on to the page.

#![allow(unsafe_code)]

use emblem_domain::ExternalUrl;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{AnyThread, ClassType, MainThreadMarker, sel};
use objc2_app_kit::{
    NSAboutPanelOptionApplicationName, NSAboutPanelOptionApplicationVersion,
    NSAboutPanelOptionCredits, NSAboutPanelOptionKey, NSApplication,
    NSApplicationActivationOptions, NSColor, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSRunningApplication, NSSavePanel, NSTextAlignment, NSWindow, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSAttributedString, NSBundle, NSDictionary, NSFileManager, NSString, NSURL,
};

/// The bundle identifier of Emblem's app bundle.
pub const BUNDLE_ID: &str = "app.emblem.Emblem";

/// The bundle identifier of the bench's bundle (`cargo xtask bench`, `target/bench/Emblem.app`):
/// its own, so it shares no caches or WebKit data with a real install (AGENTS.md R9).
pub const BENCH_BUNDLE_ID: &str = "app.emblem.Emblem.bench";

/// The file name of Emblem's executable, which an unbundled run (`cargo run`) has.
pub const EXECUTABLE_NAME: &str = "emblem";

/// Brings the running app with process id `pid` to the front. `false` when `pid` is this
/// process, is no running application (it has quit, or is not a GUI app), is not an Emblem
/// (`is_emblem`: a stale pid file can name a pid the system has given to another app), or AppKit
/// refused. A process started from a shell (`cargo run`) is still a running application with a
/// pid, so this works without an app bundle; the caller finds the pid in the profile's pid file.
pub fn activate_pid(pid: i32) -> bool {
    if u32::try_from(pid).map_or(true, |p| p == std::process::id() || p == 0) {
        return false;
    }
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid).is_some_and(|app| {
        let bundle = app.bundleIdentifier().map(|id| id.to_string());
        let exe = app
            .executableURL()
            .and_then(|url| url.lastPathComponent())
            .map(|name| name.to_string());
        is_emblem(bundle.as_deref(), exe.as_deref())
            && app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows)
    })
}

/// Is a running application with this bundle identifier and executable file name an Emblem? A
/// bundled app must be ours (`BUNDLE_ID`, or the bench's `BENCH_BUNDLE_ID`); one with no bundle
/// identifier (an unbundled run) must run an executable named `emblem`.
pub fn is_emblem(bundle_id: Option<&str>, executable_name: Option<&str>) -> bool {
    match bundle_id {
        Some(id) => id == BUNDLE_ID || id == BENCH_BUNDLE_ID,
        None => executable_name == Some(EXECUTABLE_NAME),
    }
}

/// Opens `url` in the app macOS has for its scheme (`NSWorkspace openURL:`: Mail for `mailto:`,
/// FaceTime for `tel:`). An `ExternalUrl` is never a web scheme or a file (`emblem-domain`
/// `popups`), so this can only hand a link to another app, never open a file or a web page.
/// Only `mailto:` and `tel:`, or another scheme the person said **Open** to (`confirmed`, from
/// `Effect::OpenExternal`: the app passes it only after "Open <app> to handle this link?";
/// `may_open_external`); anything else is refused here too, whatever the engine asked. `false`
/// for that, off the main thread, for a URL Foundation cannot read, or when no app took it.
/// Synchronous: no callback.
pub fn open_external(url: &ExternalUrl, confirmed: bool) -> bool {
    if !may_open_external(url, confirmed) || MainThreadMarker::new().is_none() {
        return false;
    }
    let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(url.as_str())) else {
        return false;
    };
    NSWorkspace::sharedWorkspace().openURL(&ns_url)
}

/// May `open_external` open `url`? `mailto:` and `tel:` (`opens_without_asking`); every other
/// app's scheme only with the person's yes (`confirmed`).
pub fn may_open_external(url: &ExternalUrl, confirmed: bool) -> bool {
    confirmed || url.opens_without_asking()
}

/// The name of the app macOS would open `url` with ("zoom.us" for `zoommtg:`), for "Open <app>
/// to handle this link?". `None` off the main thread, for a URL Foundation cannot read, or when
/// no app takes its scheme (the window names the scheme then). It opens nothing.
pub fn app_name_for(url: &ExternalUrl) -> Option<String> {
    MainThreadMarker::new()?;
    let ns_url = NSURL::URLWithString(&NSString::from_str(url.as_str()))?;
    let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&ns_url)?;
    let path = app.path()?;
    let name = NSFileManager::defaultManager()
        .displayNameAtPath(&path)
        .to_string();
    let name = name.strip_suffix(".app").unwrap_or(&name).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

/// An edit command for the first responder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Undo,
    Redo,
}

/// Sends `undo:` or `redo:` to the key window's first responder and up its responder chain (a page
/// view hands it to its undo manager). `false` off the main thread, or when nothing took it.
pub fn send_edit(edit: Edit) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let action = match edit {
        Edit::Undo => sel!(undo:),
        Edit::Redo => sel!(redo:),
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: on the main thread (checked above); `undo:` and `redo:` are valid selectors of the
    // standard edit actions, which take one `sender` object argument; a nil target means the
    // first responder, and a nil sender is allowed.
    unsafe { app.sendAction_to_from(action, None, None) }
}

/// What the standard About panel shows. The panel reads the app's name, version and icon from the
/// bundle's `Info.plist`; an unbundled run (`cargo run`) has none, so the version is given here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AboutInfo<'a> {
    /// The name in the panel's title line.
    pub name: &'a str,
    /// The version shown when the app is not in a bundle (a bundled app shows its own
    /// `CFBundleShortVersionString` and `CFBundleVersion`, which the update check reads too).
    pub unbundled_version: &'a str,
    /// The text under the name: what Emblem owes Search (its MIT notice). Plain text.
    pub credits: &'a str,
}

/// The keys of the About panel's options dictionary: name, credits, marketing version.
fn about_keys() -> [&'static NSAboutPanelOptionKey; 3] {
    // SAFETY: these are AppKit's own constant strings (`extern` statics); AppKit is linked, and
    // each is a valid, immutable `NSString` for the life of the process.
    unsafe {
        [
            NSAboutPanelOptionApplicationName,
            NSAboutPanelOptionCredits,
            NSAboutPanelOptionApplicationVersion,
        ]
    }
}

/// The point size of the credits: small, as the licence text of any About panel is.
const CREDITS_POINTS: f64 = 10.0;

/// `text` as the About panel's credits: centred, small and in the label colour (so it reads in the
/// light and the dark appearance alike; an attributed string with no colour is drawn in black).
fn styled_credits(text: &str) -> Retained<NSAttributedString> {
    let centred = NSMutableParagraphStyle::new();
    centred.setAlignment(NSTextAlignment::Center);
    let font = NSFont::systemFontOfSize(CREDITS_POINTS);
    let colour = NSColor::labelColor();
    // SAFETY: the keys are AppKit's own constant strings (`extern` statics, valid and immutable for
    // the process).
    let (font_key, colour_key, style_key) = unsafe {
        (
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        )
    };
    let keys = [font_key, colour_key, style_key];
    let values: [Retained<AnyObject>; 3] = [
        Retained::into_super(Retained::into_super(font)),
        Retained::into_super(Retained::into_super(colour)),
        Retained::into_super(Retained::into_super(Retained::into_super(centred))),
    ];
    let attributes = NSDictionary::from_retained_objects(&keys, &values);
    let string = NSString::from_str(text);
    // SAFETY: `attributes` maps attribute names (`NSString`) to the values AppKit documents for
    // them: an `NSFont`, an `NSColor` and an `NSParagraphStyle`.
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &string,
            Some(&attributes),
        )
    }
}

/// The options of `orderFrontStandardAboutPanelWithOptions:`: the name, the credits (an attributed
/// string, as AppKit wants) and, with `with_version`, the version. Made from plain values: it needs
/// no AppKit session, so a test reads it on any thread.
fn about_options(
    info: &AboutInfo<'_>,
    with_version: bool,
) -> Retained<NSDictionary<NSAboutPanelOptionKey, AnyObject>> {
    let [name_key, credits_key, version_key] = about_keys();
    let name = NSString::from_str(info.name);
    let credits = styled_credits(info.credits);
    let mut keys = vec![name_key, credits_key];
    let mut values: Vec<Retained<AnyObject>> = vec![
        Retained::into_super(Retained::into_super(name)),
        Retained::into_super(Retained::into_super(credits)),
    ];
    if with_version {
        keys.push(version_key);
        values.push(Retained::into_super(Retained::into_super(
            NSString::from_str(info.unbundled_version),
        )));
    }
    NSDictionary::from_retained_objects(&keys, &values)
}

/// Shows the standard About panel (the app's name, version and icon, and `info.credits` under
/// them). A bundled app shows what its `Info.plist` says; an unbundled one gets the name and
/// `info.unbundled_version`. `false` off the main thread.
pub fn show_about(info: &AboutInfo<'_>) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let bundled = NSBundle::mainBundle().bundleIdentifier().is_some();
    let options = about_options(info, !bundled);
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: on the main thread (checked above); `options` has the key and value types AppKit
    // documents for `NSAboutPanelOptionKey`s (NSString names and versions, an NSAttributedString
    // for the credits).
    unsafe { app.orderFrontStandardAboutPanelWithOptions(&options) };
    true
}

/// What Objective-C puts before a class name when an object of it is observed with KVO: the object's
/// class becomes a hidden subclass `NSKVONotifying_<Class>`. The browser window is one at run time
/// (`NSKVONotifying_GPUIWindow`), which a check of the plain name misses (QA pass C, release-blocker:
/// ⌘W closed the whole window).
const KVO_PREFIX: &str = "NSKVONotifying_";

/// Is `class_name` exactly AppKit's plain `NSPanel` (the standard About panel is one), looking past
/// KVO's hidden subclass? GPUI's own windows (`GPUIWindow`, `GPUIPanel`) and every other class are not.
pub fn is_plain_panel(class_name: &str) -> bool {
    class_name.strip_prefix(KVO_PREFIX).unwrap_or(class_name) == "NSPanel"
}

/// What the window that has the keyboard is, as far as Close Tab (⌘W) cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyWindow<'a> {
    /// Its Objective-C class name (`NSKVONotifying_GPUIWindow` for the browser window at run time).
    pub class_name: &'a str,
    /// It is a sheet attached to another window.
    pub sheet: bool,
    /// It is an open or save panel (`NSSavePanel` or a subclass): its completion handler must run,
    /// which closing its window would skip.
    pub file_panel: bool,
    /// It has a close button (`NSWindowStyleMask::Closable`).
    pub closable: bool,
}

/// What Close Tab (⌘W, File > Close Tab) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseTabTarget {
    /// The browser has the keyboard (or no window has): the selected tab closes.
    Tab,
    /// AppKit's plain panel has it (the About panel): it closes,
    /// as its close button would, and no tab does.
    Panel,
    /// A native window that must not be closed this way has it (a sheet, an open or save panel,
    /// one with no close button): nothing happens, and no tab closes either.
    Nothing,
}

/// Decides Close Tab from the window that has the keyboard (`None`: no window has it). The default
/// is the tab: Close Tab closes a panel only when the key window is positively AppKit's plain
/// `NSPanel` (the About panel), so ⌘W with the About panel in front never closes a tab behind it and
/// no other window of the app, GPUI's above all, is ever closed instead of the tab. A sheet or an
/// open or save panel is left alone (closing its window would skip its completion handler), and
/// no tab closes either.
pub fn close_tab_target(key: Option<&KeyWindow<'_>>) -> CloseTabTarget {
    match key {
        None => CloseTabTarget::Tab,
        Some(window) if window.sheet || window.file_panel => CloseTabTarget::Nothing,
        Some(window) if is_plain_panel(window.class_name) && window.closable => {
            CloseTabTarget::Panel
        }
        Some(window) if is_plain_panel(window.class_name) => CloseTabTarget::Nothing,
        Some(_) => CloseTabTarget::Tab,
    }
}

/// `close_tab_target` for a real window: its class, whether it is a sheet or an open or save panel,
/// and whether it has a close button.
pub fn close_tab_target_of(window: &NSWindow) -> CloseTabTarget {
    let class_name = window.class().name().to_string_lossy().into_owned();
    let facts = KeyWindow {
        class_name: &class_name,
        sheet: window.isSheet(),
        file_panel: window.isKindOfClass(NSSavePanel::class()),
        closable: window.styleMask().contains(NSWindowStyleMask::Closable),
    };
    close_tab_target(Some(&facts))
}

/// Close Tab's first step: when a native (non-GPUI) window has the keyboard, closes it if it is a
/// plain panel (`close_tab_target`: `performClose:`, the close button's own path) and answers
/// `true`: the caller must not close a tab then. `false` when the browser (or nothing) has the
/// keyboard, and off the main thread (the caller closes the tab, as before).
pub fn close_tab_in_native_panel() -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(window) = NSApplication::sharedApplication(mtm).keyWindow() else {
        return false;
    };
    match close_tab_target_of(&window) {
        CloseTabTarget::Tab => false,
        CloseTabTarget::Panel => {
            window.performClose(None);
            true
        }
        CloseTabTarget::Nothing => true,
    }
}

/// Makes the menu titled `title` in the app's menu bar the Help menu (`NSApp.helpMenu`), so AppKit
/// puts its search field at the top: typing there finds any menu item of the app. GPUI at the
/// pinned revision builds the menu but never names it (it does name "Window" and "Services").
/// Call it after `set_menus`. `false` off the main thread, or when the bar has no such menu.
pub fn set_help_menu(title: &str) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(menu) = app
        .mainMenu()
        .and_then(|bar| bar.itemWithTitle(&NSString::from_str(title)))
        .and_then(|item| item.submenu())
    else {
        return false;
    };
    app.setHelpMenu(Some(&menu));
    true
}

/// Gives the item called `from` in the menu bar's menu `menu` the name `to`; its action, shortcut
/// and place stay. For words that follow the page: GPUI keeps the actions of every bar it is given
/// (`set_menus`), so a new bar per page would grow without end. `false` off the main thread, or
/// when there is no such menu or item.
pub fn rename_menu_item(menu: &str, from: &str, to: &str) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(item) = NSApplication::sharedApplication(mtm)
        .mainMenu()
        .and_then(|bar| bar.itemWithTitle(&NSString::from_str(menu)))
        .and_then(|item| item.submenu())
        .and_then(|menu| menu.itemWithTitle(&NSString::from_str(from)))
    else {
        return false;
    };
    item.setTitle(&NSString::from_str(to));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mailto_and_tel_may_open_unless_confirmed() {
        for ok in ["mailto:a@b.test", "tel:+15551234"] {
            let url = ExternalUrl::parse(ok).unwrap();
            assert!(may_open_external(&url, false), "{ok}");
            assert!(may_open_external(&url, true), "{ok}");
        }
        for asks in [
            "zoommtg://zoom.us/join",
            "x-apple.systempreferences:",
            "ssh://h",
        ] {
            let url = ExternalUrl::parse(asks).unwrap();
            assert!(!may_open_external(&url, false), "{asks}");
            assert!(!open_external(&url, false), "{asks}");
            // The person said Open.
            assert!(may_open_external(&url, true), "{asks}");
        }
    }

    #[test]
    fn app_names_are_main_thread_only() {
        // libtest runs this on a worker thread: no answer, and nothing opens.
        let url = ExternalUrl::parse("mailto:nobody@example.invalid").unwrap();
        assert_eq!(app_name_for(&url), None);
    }

    #[test]
    fn open_external_is_main_thread_only() {
        // libtest runs this on a worker thread: refused, and no Mail opens.
        let url = ExternalUrl::parse("mailto:nobody@example.invalid").unwrap();
        assert!(!open_external(&url, false));
    }

    #[test]
    fn no_app_to_activate_for_a_bad_pid() {
        // Not a process, our own process, and the kernel's.
        assert!(!activate_pid(-1));
        assert!(!activate_pid(0));
        assert!(!activate_pid(i32::try_from(std::process::id()).unwrap()));
        // A process that has exited.
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        child.wait().unwrap();
        assert!(!activate_pid(pid));
    }

    #[test]
    fn only_an_emblem_is_brought_to_the_front() {
        assert!(is_emblem(Some("app.emblem.Emblem"), Some("emblem")));
        assert!(is_emblem(Some("app.emblem.Emblem"), Some("Emblem")));
        // Another app, whatever its executable is called.
        assert!(!is_emblem(Some("com.apple.Safari"), Some("emblem")));
        assert!(!is_emblem(Some(""), Some("emblem")));
        // Task 17: the bench's bundle has its own id, and is an Emblem too; a longer one is not.
        assert!(is_emblem(Some("app.emblem.Emblem.bench"), Some("emblem")));
        assert!(!is_emblem(Some("app.emblem.Emblem.benchx"), Some("emblem")));
        assert!(!is_emblem(Some("app.emblem.Emblem.other"), Some("emblem")));
        // An unbundled run: the executable's name decides.
        assert!(is_emblem(None, Some("emblem")));
        assert!(!is_emblem(None, Some("emblem-bench")));
        assert!(!is_emblem(None, Some("Emblem")));
        assert!(!is_emblem(None, None));
    }

    #[test]
    fn the_about_panel_gets_a_name_credits_and_an_unbundled_version() {
        let info = AboutInfo {
            name: "Emblem",
            unbundled_version: "9.8.7",
            credits: "Ported from Search (MIT)",
        };
        let [name, credits, version] = about_keys();
        let with = about_options(&info, true);
        assert_eq!(with.count(), 3);
        let text = |key: &NSAboutPanelOptionKey| {
            with.objectForKey(key)
                .and_then(|v| v.downcast::<NSString>().ok())
                .map(|s| s.to_string())
        };
        assert_eq!(text(name).as_deref(), Some("Emblem"));
        assert_eq!(text(version).as_deref(), Some("9.8.7"));
        // The credits are an attributed string, which carries the text.
        let shown = with
            .objectForKey(credits)
            .and_then(|v| v.downcast::<NSAttributedString>().ok())
            .map(|s| s.string().to_string());
        assert_eq!(shown.as_deref(), Some("Ported from Search (MIT)"));
        // A bundled app keeps the version its Info.plist gives.
        let without = about_options(&info, false);
        assert_eq!(without.count(), 2);
        assert!(without.objectForKey(version).is_none());
        assert!(without.objectForKey(name).is_some());
    }

    #[test]
    fn the_credits_are_centred_small_text_in_the_label_colour() {
        let credits = styled_credits("MIT License\n\nCopyright (c) 2026 Office Commun");
        assert_eq!(
            credits.string().to_string(),
            "MIT License\n\nCopyright (c) 2026 Office Commun"
        );
        // SAFETY: AppKit's constant strings (see `styled_credits`); `attribute:atIndex:
        // effectiveRange:` takes a null range pointer.
        let (style, font, colour) = unsafe {
            (
                credits.attribute_atIndex_effectiveRange(
                    NSParagraphStyleAttributeName,
                    0,
                    std::ptr::null_mut(),
                ),
                credits.attribute_atIndex_effectiveRange(
                    NSFontAttributeName,
                    0,
                    std::ptr::null_mut(),
                ),
                credits.attribute_atIndex_effectiveRange(
                    NSForegroundColorAttributeName,
                    0,
                    std::ptr::null_mut(),
                ),
            )
        };
        let style = style
            .and_then(|v| v.downcast::<objc2_app_kit::NSParagraphStyle>().ok())
            .unwrap();
        assert_eq!(style.alignment(), NSTextAlignment::Center);
        let font = font.and_then(|v| v.downcast::<NSFont>().ok()).unwrap();
        assert!((font.pointSize() - CREDITS_POINTS).abs() < f64::EPSILON);
        assert!(colour.is_some_and(|v| v.downcast::<NSColor>().is_ok()));
    }

    #[test]
    fn the_about_panel_and_the_menu_bar_are_main_thread_only() {
        // libtest runs tests on worker threads.
        let info = AboutInfo {
            name: "Emblem",
            unbundled_version: "0",
            credits: "",
        };
        assert!(!show_about(&info));
        assert!(!set_help_menu("Help"));
        assert!(!rename_menu_item("Bookmarks", "Add", "Edit"));
    }

    fn key(class_name: &str) -> KeyWindow<'_> {
        KeyWindow {
            class_name,
            sheet: false,
            file_panel: false,
            closable: true,
        }
    }

    /// QA F-D: ⌘W with the About panel in front closed the selected tab behind it. QA pass C: the
    /// first fix closed the whole browser window, whose class at run time is
    /// `NSKVONotifying_GPUIWindow`. The default is the tab; only a plain `NSPanel` is closed.
    #[test]
    fn close_tab_closes_the_about_panel_and_never_anything_else() {
        assert_eq!(close_tab_target(None), CloseTabTarget::Tab);
        // The browser window, with and without KVO's hidden subclass, GPUI's overlay panels, and
        // every other kind of window: the tab closes, as it always did.
        for tab in [
            "GPUIWindow",
            "NSKVONotifying_GPUIWindow",
            "GPUIPanel",
            "NSKVONotifying_GPUIPanel",
            "NSWindow",
            "NSKVONotifying_NSWindow",
            "WKInspectorWindow",
            "NSColorPanel",
            "GPUIWindowX",
            "NSPanelX",
            "",
        ] {
            assert_eq!(
                close_tab_target(Some(&key(tab))),
                CloseTabTarget::Tab,
                "{tab}"
            );
        }
        // The About panel: the panel closes.
        for panel in ["NSPanel", "NSKVONotifying_NSPanel"] {
            assert_eq!(
                close_tab_target(Some(&key(panel))),
                CloseTabTarget::Panel,
                "{panel}"
            );
        }
        // A sheet, an open or save panel, a panel with no close button: left alone, and no tab
        // closes either.
        let sheet = KeyWindow {
            sheet: true,
            ..key("NSPanel")
        };
        let file = KeyWindow {
            file_panel: true,
            ..key("NSSavePanel")
        };
        let fixed = KeyWindow {
            closable: false,
            ..key("NSPanel")
        };
        for window in [sheet, file, fixed] {
            assert_eq!(
                close_tab_target(Some(&window)),
                CloseTabTarget::Nothing,
                "{window:?}"
            );
        }
        // GPUI's own windows close the tab whatever their style says.
        let browser = KeyWindow {
            closable: false,
            ..key("NSKVONotifying_GPUIWindow")
        };
        assert_eq!(close_tab_target(Some(&browser)), CloseTabTarget::Tab);
    }

    #[test]
    fn close_tab_off_the_main_thread_leaves_it_to_the_tab() {
        // libtest runs tests on worker threads: no key window is read, the tab closes as before.
        assert!(!close_tab_in_native_panel());
    }

    #[test]
    fn edits_off_the_main_thread_are_refused() {
        // libtest runs tests on worker threads.
        assert!(!send_edit(Edit::Undo));
    }
}
