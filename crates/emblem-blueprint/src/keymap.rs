//! The default key bindings: a command id, an accelerator and, for a command that needs them,
//! its params. Command ids are `<entity>.<verb>` with a camelCase verb.
//!
//! A binding or a window key may be gated by a flag (`flag`: bound only while it is on; `unless`:
//! bound only while it is off), so a key that a feature behind a flag takes (⌘K, ⌥⌘I) reaches the
//! page while the feature is off (R6). `active_bindings`, `active_window_keys` and
//! `accelerators_for` are what is bound for a set of flags.

use crate::flags::Flags;

/// One shortcut: run command `id` with `params` when `accel` is pressed.
///
/// `accel` is lowercase, joined by `-`: modifiers (`cmd`, `ctrl`, `alt`, `shift`, in that
/// order) then the key. The app turns it into a GPUI key binding.
///
/// `params` is the command's params as JSON text, passed to `Engine::execute` as they are
/// (`None` is `{}`): `cmd-3` is `tab.selectIndex {"index":3}`, `cmd-y` is
/// `page.open {"page":"history"}`. The app's tests check that each one passes its command's
/// params check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyBinding {
    pub id: &'static str,
    pub accel: &'static str,
    pub params: Option<&'static str>,
    /// Bound only while this flag (a `Flags::all()` name) is on.
    pub flag: Option<&'static str>,
    /// Bound only while this flag is off.
    pub unless: Option<&'static str>,
}

/// A binding without params.
const fn key(id: &'static str, accel: &'static str) -> KeyBinding {
    KeyBinding {
        id,
        accel,
        params: None,
        flag: None,
        unless: None,
    }
}

/// The PC's hard reload: Ctrl+Shift+R reloads the page past the caches (Reload Page From Origin),
/// as in Chrome, Edge and Firefox. `Keymap::for_pc` adds it; on the Mac ⇧⌘R stays the reader's
/// (Safari's key) and the hard reload is ⌥⌘R.
pub const PC_HARD_RELOAD: KeyBinding = with("tab.reload", "ctrl-shift-r", r#"{"fromOrigin":true}"#);

/// A binding with params (JSON text).
const fn with(id: &'static str, accel: &'static str, params: &'static str) -> KeyBinding {
    KeyBinding {
        id,
        accel,
        params: Some(params),
        flag: None,
        unless: None,
    }
}

/// A binding without params, bound only while `flag` is on.
const fn key_if(id: &'static str, accel: &'static str, flag: &'static str) -> KeyBinding {
    KeyBinding {
        id,
        accel,
        params: None,
        flag: Some(flag),
        unless: None,
    }
}

/// A binding with params, bound only while `flag` is on.
const fn with_if(
    id: &'static str,
    accel: &'static str,
    params: &'static str,
    flag: &'static str,
) -> KeyBinding {
    KeyBinding {
        params: Some(params),
        ..key_if(id, accel, flag)
    }
}

/// A binding without params, bound only while `flag` is off.
const fn key_unless(id: &'static str, accel: &'static str, flag: &'static str) -> KeyBinding {
    KeyBinding {
        id,
        accel,
        params: None,
        flag: None,
        unless: Some(flag),
    }
}

/// Is the flag named `name` on in `flags`? A name `Flags::all()` does not know is off (a test
/// checks every name the keymap uses is a flag).
fn flag_on(flags: &Flags, name: &str) -> bool {
    Flags::all()
        .iter()
        .find(|(n, _)| *n == name)
        .is_some_and(|(_, get)| get(flags))
}

/// Is a key gated by `flag` / `unless` bound for `flags`?
fn gate_open(flag: Option<&str>, unless: Option<&str>, flags: &Flags) -> bool {
    flag.is_none_or(|f| flag_on(flags, f)) && unless.is_none_or(|u| !flag_on(flags, u))
}

impl KeyBinding {
    /// Is this binding bound while the flags are `flags`?
    pub fn is_active(&self, flags: &Flags) -> bool {
        gate_open(self.flag, self.unless, flags)
    }
}

/// What a window key does. Not a command: it is the window's own business (the find bar is window
/// state, and what it searches for is typed in it), so the engine never sees the key. The
/// searches themselves are the commands `page.find` and `page.findEnd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    /// Open the find bar and put the keyboard in it.
    FindOpen,
    /// Go to the next match.
    FindNext,
    /// Go to the previous match.
    FindPrev,
    /// Paste and Go: open what the clipboard holds in the selected tab, as if it were typed in the
    /// address field and Enter pressed. The window reads the clipboard (the engine does no I/O),
    /// and only on the person's key press or menu click (R7: nothing fills itself). It yields to
    /// typing: in a text input of the app's own the key is a plain paste, and a web page that is
    /// being typed in keeps it (the app decides; see `app::paste_and_go_step`).
    PasteAndGo,
    /// Search Tabs (P3e, flag `tab_switching`): the address field in its tabs mode.
    SearchTabs,
    /// The recent-tab switcher (P3e, flag `tab_switching`): ⌃Tab, one step back in use order.
    RecentTab,
    /// The recent-tab switcher, the other way: ⌃⇧Tab.
    RecentTabBack,
    /// Clear Browsing Data… (P3e, #8; Windows clears the history only): opens the History page's Clear menu; it never clears by itself.
    ClearHistory,
}

/// A shortcut for a `WindowAction`; `accel` is written as in `KeyBinding`, `flag` and `unless`
/// gate it as they gate a `KeyBinding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowKey {
    pub action: WindowAction,
    pub accel: &'static str,
    /// Bound only while this flag is on.
    pub flag: Option<&'static str>,
    /// Bound only while this flag is off.
    pub unless: Option<&'static str>,
}

impl WindowKey {
    /// Is this key bound while the flags are `flags`?
    pub fn is_active(&self, flags: &Flags) -> bool {
        gate_open(self.flag, self.unless, flags)
    }
}

/// A window key that is always bound.
const fn window(action: WindowAction, accel: &'static str) -> WindowKey {
    WindowKey {
        action,
        accel,
        flag: None,
        unless: None,
    }
}

/// A window key bound only while `flag` is on.
const fn window_if(action: WindowAction, accel: &'static str, flag: &'static str) -> WindowKey {
    WindowKey {
        action,
        accel,
        flag: Some(flag),
        unless: None,
    }
}

/// What a standard Mac key does. Not a command either: these are the keys every Mac app has
/// (the edit keys, Hide, Hide Others, Minimize, Close Window, Quit), which AppKit, the page or the
/// window answer, so the engine never sees them. They are in the keymap so that it is the one table
/// of every accelerator the app has: the menu bar shows these keys and the tests check that none
/// is bound twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemAction {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    /// Hide Emblem (⌘H): every window of the app goes away, the app keeps running.
    Hide,
    /// Hide Others (⌥⌘H): every other app goes away.
    HideOthers,
    /// Minimize the window (⌘M).
    Minimize,
    /// Close Window (⇧⌘W): what the red button does (with one window, that quits).
    CloseWindow,
    Quit,
}

/// A shortcut for a `SystemAction`; `accel` is written as in `KeyBinding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemKey {
    pub action: SystemAction,
    pub accel: &'static str,
}

/// The default bindings (`Keymap::default()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: Vec<KeyBinding>,
    window_keys: Vec<WindowKey>,
    system_keys: Vec<SystemKey>,
}

/// A `SystemKey`.
const fn system(action: SystemAction, accel: &'static str) -> SystemKey {
    SystemKey { action, accel }
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap {
            system_keys: vec![
                // The edit keys: in a field they edit the field; with a page focused the menu item
                // sends them to the page.
                system(SystemAction::Undo, "cmd-z"),
                system(SystemAction::Redo, "cmd-shift-z"),
                system(SystemAction::Cut, "cmd-x"),
                system(SystemAction::Copy, "cmd-c"),
                system(SystemAction::Paste, "cmd-v"),
                system(SystemAction::SelectAll, "cmd-a"),
                // The app menu's: macOS's own chords, which Emblem's keys (⇧⌘H is the Curtain's)
                // keep clear of.
                system(SystemAction::Hide, "cmd-h"),
                system(SystemAction::HideOthers, "cmd-alt-h"),
                system(SystemAction::Quit, "cmd-q"),
                // The window's: ⌘W closes a tab, so the window is ⇧⌘W (Search's key too).
                system(SystemAction::Minimize, "cmd-m"),
                system(SystemAction::CloseWindow, "cmd-shift-w"),
            ],
            window_keys: vec![
                // Find on page: ⌘F opens the bar, ⌘G and ⇧⌘G go on (Esc and Enter are the bar's own).
                window(WindowAction::FindOpen, "cmd-f"),
                window(WindowAction::FindNext, "cmd-g"),
                window(WindowAction::FindPrev, "cmd-shift-g"),
                // Paste and Go: ⇧⌘V (Search's, and ADR-001 F3's).
                window(WindowAction::PasteAndGo, "cmd-shift-v"),
                // Search Tabs ⌘K and the recent-tab switcher ⌃Tab / ⌃⇧Tab (Search's keys), only
                // with `tab_switching` on: off, ⌘K reaches the page and ⌃Tab is next tab.
                window_if(WindowAction::SearchTabs, "cmd-k", "tab_switching"),
                window_if(WindowAction::RecentTab, "ctrl-tab", "tab_switching"),
                window_if(
                    WindowAction::RecentTabBack,
                    "ctrl-shift-tab",
                    "tab_switching",
                ),
                // Clear Browsing Data… ⇧⌘⌫ (Search's key): it only asks.
                window(WindowAction::ClearHistory, "cmd-shift-backspace"),
            ],
            bindings: vec![
                // Several windows (#29), only with `several_windows` on: off, ⌘N reaches the page.
                // No PC key yet: the app draws one window there (parity `G-18`).
                key_if("window.new", "cmd-n", "several_windows"),
                key("tab.new", "cmd-t"),
                key("tab.close", "cmd-w"),
                key("tab.reopen", "cmd-shift-t"),
                key("field.focus", "cmd-l"),
                key("tab.newPrivate", "cmd-shift-n"),
                // Nine accelerators, one command: each passes its digit (`cmd-3` selects tab 3,
                // `cmd-9` the last tab: the command's 1-based convention).
                with("tab.selectIndex", "cmd-1", r#"{"index":1}"#),
                with("tab.selectIndex", "cmd-2", r#"{"index":2}"#),
                with("tab.selectIndex", "cmd-3", r#"{"index":3}"#),
                with("tab.selectIndex", "cmd-4", r#"{"index":4}"#),
                with("tab.selectIndex", "cmd-5", r#"{"index":5}"#),
                with("tab.selectIndex", "cmd-6", r#"{"index":6}"#),
                with("tab.selectIndex", "cmd-7", r#"{"index":7}"#),
                with("tab.selectIndex", "cmd-8", r#"{"index":8}"#),
                with("tab.selectIndex", "cmd-9", r#"{"index":9}"#),
                // Spaces (P5): ⌃1 to ⌃9 enter the first nine, as in Search. The same shape as the
                // tab keys, with ⌃ for ⌘. (If the person turned on Mission Control's own ⌃1 to ⌃9,
                // macOS takes these keys first and the menu items stay the way in.)
                with("space.enterIndex", "ctrl-1", r#"{"index":1}"#),
                with("space.enterIndex", "ctrl-2", r#"{"index":2}"#),
                with("space.enterIndex", "ctrl-3", r#"{"index":3}"#),
                with("space.enterIndex", "ctrl-4", r#"{"index":4}"#),
                with("space.enterIndex", "ctrl-5", r#"{"index":5}"#),
                with("space.enterIndex", "ctrl-6", r#"{"index":6}"#),
                with("space.enterIndex", "ctrl-7", r#"{"index":7}"#),
                with("space.enterIndex", "ctrl-8", r#"{"index":8}"#),
                with("space.enterIndex", "ctrl-9", r#"{"index":9}"#),
                // Next and previous tab: ⇧⌘] and ⇧⌘[ (Search's, Safari's; the first of each is the
                // one the menu shows) and ⌃Tab (the design's) while `tab_switching` is off (on, ⌃Tab
                // is the recent-tab switcher's, a window key).
                key("tab.selectNext", "cmd-shift-]"),
                key_unless("tab.selectNext", "ctrl-tab", "tab_switching"),
                key("tab.selectPrev", "cmd-shift-["),
                key_unless("tab.selectPrev", "ctrl-shift-tab", "tab_switching"),
                key("tab.reload", "cmd-r"),
                // Reload Page From Origin ⌥⌘R, Stop Loading ⌘. (Safari's), Stop Sound in Tab ⇧⌘M.
                with("tab.reload", "cmd-alt-r", r#"{"fromOrigin":true}"#),
                key("tab.stop", "cmd-."),
                key("tab.stopSound", "cmd-shift-m"),
                // Print ⌘P (ends the File menu).
                key("page.print", "cmd-p"),
                // The Web Inspector, the JavaScript Console and Inspect Element (Search's keys),
                // only with `web_inspector` on: off, the keys reach the page.
                with_if(
                    "page.inspect",
                    "cmd-alt-i",
                    r#"{"panel":"inspector"}"#,
                    "web_inspector",
                ),
                with_if(
                    "page.inspect",
                    "cmd-alt-j",
                    r#"{"panel":"console"}"#,
                    "web_inspector",
                ),
                with_if(
                    "page.inspect",
                    "cmd-alt-c",
                    r#"{"panel":"element"}"#,
                    "web_inspector",
                ),
                // The Tabs menu's: Duplicate Tab ⌘D, Copy Address ⇧⌘C, Copy Clean Link ⌥⇧⌘C (Search's
                // keys; Close Other Tabs has none there either).
                key("tab.duplicate", "cmd-d"),
                key("tab.copyAddress", "cmd-shift-c"),
                key("tab.copyCleanLink", "cmd-alt-shift-c"),
                // Split view (#28), only with `split_view` on: off, the chords reach the page.
                // Split Current Page ⌥⌘N; Focus Left/Right Page ⌃←/⌃→ (Search's keys; macOS's
                // Mission Control takes ⌃←/⌃→ by default, so the menu items are the usual way
                // in). `for_pc` maps ⌥⌘N to Ctrl+Alt+N and drops the arrows (word moves, D-06).
                key_if("split.open", "cmd-alt-n", "split_view"),
                with_if(
                    "split.focus",
                    "ctrl-left",
                    r#"{"side":"left"}"#,
                    "split_view",
                ),
                with_if(
                    "split.focus",
                    "ctrl-right",
                    r#"{"side":"right"}"#,
                    "split_view",
                ),
                key("tab.back", "cmd-["),
                key("tab.forward", "cmd-]"),
                key("window.toggleTabsPosition", "cmd-shift-s"),
                // Fold the sidebar away, and bring it back (the window's state, this run only).
                key("window.toggleSidebar", "cmd-s"),
                // Bookmarks: shift-cmd-B adds the selected tab; alt-cmd-B (with the pages, below)
                // shows the bookmarks page.
                key("bookmark.add", "cmd-shift-b"),
                // Reading mode: shift-cmd-R opens the reader tab of the selected page, or closes
                // the reader tab it is in.
                key("reader.toggle", "cmd-shift-r"),
                // Hide anything (the Curtain): shift-cmd-H picks an element of the page to hide for
                // good on that site (again, or Esc, cancels); shift-cmd-U shows what was hidden.
                key("curtain.pick", "cmd-shift-h"),
                key("curtain.list", "cmd-shift-u"),
                // Picture in picture: shift-cmd-P floats the largest playing video of the selected
                // page, or puts the floating one back. Pressed by the person only (R7).
                key("pip.toggle", "cmd-shift-p"),
                // The internal pages: each opens its page's tab, or selects it.
                with("page.open", "cmd-y", r#"{"page":"history"}"#),
                with("page.open", "cmd-shift-j", r#"{"page":"downloads"}"#),
                with("page.open", "cmd-,", r#"{"page":"settings"}"#),
                with("page.open", "cmd-alt-b", r#"{"page":"bookmarks"}"#),
                // Passwords… ⌥⌘L (P4: Search's key, the App menu after Settings). Always bound: with
                // the `passwords` flag off the page shows only its switch.
                with("page.open", "cmd-alt-l", r#"{"page":"passwords"}"#),
                // Page zoom, Search's keys: ⌘+ (the menu shows it; ⌘= is the same key without the
                // shift, as in every browser), ⌘- and ⌘0.
                with("page.zoom", "cmd-+", r#"{"step":"in"}"#),
                with("page.zoom", "cmd-=", r#"{"step":"in"}"#),
                with("page.zoom", "cmd--", r#"{"step":"out"}"#),
                with("page.zoom", "cmd-0", r#"{"step":"reset"}"#),
            ],
        }
    }
}

impl Keymap {
    /// Every binding, in the order they are listed in the design.
    pub fn bindings(&self) -> &[KeyBinding] {
        &self.bindings
    }

    /// The window's own shortcuts (`WindowAction`), which are not commands.
    pub fn window_keys(&self) -> &[WindowKey] {
        &self.window_keys
    }

    /// The standard Mac keys (`SystemAction`), which are not commands.
    pub fn system_keys(&self) -> &[SystemKey] {
        &self.system_keys
    }

    /// Every accelerator of the app's keymap: the commands', the window's and the Mac's standard
    /// ones, in that order, whatever the flags (a flag-gated chord may appear twice: once for each
    /// side of its flag). `accelerators_for` is what is bound for a set of flags.
    pub fn accelerators(&self) -> Vec<&'static str> {
        self.bindings
            .iter()
            .map(|b| b.accel)
            .chain(self.window_keys.iter().map(|k| k.accel))
            .chain(self.system_keys.iter().map(|k| k.accel))
            .collect()
    }

    /// The bindings bound while the flags are `flags`, in the keymap's order.
    pub fn active_bindings(&self, flags: &Flags) -> Vec<KeyBinding> {
        self.bindings
            .iter()
            .filter(|b| b.is_active(flags))
            .copied()
            .collect()
    }

    /// The window keys bound while the flags are `flags`, in the keymap's order.
    pub fn active_window_keys(&self, flags: &Flags) -> Vec<WindowKey> {
        self.window_keys
            .iter()
            .filter(|k| k.is_active(flags))
            .copied()
            .collect()
    }

    /// Every accelerator bound while the flags are `flags`: the commands', the window's and the
    /// Mac's, in that order. The list the no-duplicates check reads, for each combination of flags.
    pub fn accelerators_for(&self, flags: &Flags) -> Vec<&'static str> {
        self.active_bindings(flags)
            .iter()
            .map(|b| b.accel)
            .chain(self.active_window_keys(flags).iter().map(|k| k.accel))
            .chain(self.system_keys.iter().map(|k| k.accel))
            .collect()
    }

    /// The command an accelerator runs, if it is bound.
    pub fn command_for(&self, accelerator: &str) -> Option<&'static str> {
        self.bindings
            .iter()
            .find(|b| b.accel == accelerator)
            .map(|b| b.id)
    }

    /// Converts a Mac-first keymap to Windows/PC bindings (P7 audit `b6`):
    ///
    /// - replaces the `cmd` modifier with `ctrl` (deduplicating if `ctrl` was already present);
    /// - moves `space.enterIndex` (`ctrl-1`..`ctrl-9`) to `alt-1`..`alt-9` so it does not collide
    ///   with `tab.selectIndex` (`cmd-1`..`cmd-9` -> `ctrl-1`..`ctrl-9`), and adds `ctrl-alt-left` /
    ///   `ctrl-alt-right` for `space.prev` / `space.next`;
    /// - drops macOS-only system actions (`Hide`, `HideOthers`, `Minimize`);
    /// - maps `SystemAction::Quit` (`cmd-q`) to `ctrl-shift-q` (Chrome/Edge convention);
    /// - keeps `cmd-,` Settings as `ctrl-,`;
    /// - drops every `ctrl-left` / `ctrl-right` chord (split view's Focus Left/Right Page): on a PC
    ///   they move by word in Emblem's field (D-07) and in every web text field, so they stay
    ///   with the text (D-06);
    /// - resolves collisions after translation in keymap order (commands, window keys, system
    ///   keys): the first owner keeps the accelerator and any later colliding entry is dropped,
    ///   while mutually exclusive `flag` / `unless` pairs (such as `ctrl-tab` across
    ///   `tab_switching`) both survive.
    pub fn for_pc(&self) -> Keymap {
        let mut claimed: Vec<(&'static str, Option<&'static str>, Option<&'static str>)> =
            Vec::new();

        let mut bindings = Vec::with_capacity(self.bindings.len().saturating_add(2));
        for b in &self.bindings {
            let accel = if b.id == "space.enterIndex" {
                pc_space_index_accel(b.accel).or_else(|| pc_accel(b.accel))
            } else if b.id == "reader.toggle" && b.accel == "cmd-shift-r" {
                // Ctrl+Shift+R is every Windows browser's hard reload (Chrome, Edge, Firefox), so
                // the reader takes F9, Edge's key for its Immersive Reader, and Ctrl+Shift+R
                // reloads past the caches (`PC_HARD_RELOAD`).
                Some("f9")
            } else {
                pc_accel(b.accel)
            };
            let Some(accel) = accel else {
                continue;
            };
            if claim_accel(&mut claimed, accel, b.flag, b.unless) {
                bindings.push(KeyBinding { accel, ..*b });
            }
        }
        // A keymap with a hard reload (⌥⌘R) also gets the PC's own key for it.
        let has_hard_reload = self
            .bindings
            .iter()
            .any(|b| b.id == PC_HARD_RELOAD.id && b.params == PC_HARD_RELOAD.params);
        if has_hard_reload
            && claim_accel(
                &mut claimed,
                PC_HARD_RELOAD.accel,
                PC_HARD_RELOAD.flag,
                PC_HARD_RELOAD.unless,
            )
        {
            bindings.push(PC_HARD_RELOAD);
        }
        if self.bindings.iter().any(|b| b.id == "space.enterIndex") {
            for extra in [
                key("space.prev", "ctrl-alt-left"),
                key("space.next", "ctrl-alt-right"),
            ] {
                if claim_accel(&mut claimed, extra.accel, extra.flag, extra.unless) {
                    bindings.push(extra);
                }
            }
        }

        let mut window_keys = Vec::with_capacity(self.window_keys.len());
        for k in &self.window_keys {
            let Some(accel) = pc_accel(k.accel) else {
                continue;
            };
            if claim_accel(&mut claimed, accel, k.flag, k.unless) {
                window_keys.push(WindowKey { accel, ..*k });
            }
        }

        let mut system_keys = Vec::with_capacity(self.system_keys.len());
        for k in &self.system_keys {
            let accel = match k.action {
                SystemAction::Hide | SystemAction::HideOthers | SystemAction::Minimize => continue,
                SystemAction::Quit => Some("ctrl-shift-q"),
                SystemAction::Undo
                | SystemAction::Redo
                | SystemAction::Cut
                | SystemAction::Copy
                | SystemAction::Paste
                | SystemAction::SelectAll
                | SystemAction::CloseWindow => pc_accel(k.accel),
            };
            let Some(accel) = accel else {
                continue;
            };
            if claim_accel(&mut claimed, accel, None, None) {
                system_keys.push(SystemKey {
                    action: k.action,
                    accel,
                });
            }
        }

        Keymap {
            bindings,
            window_keys,
            system_keys,
        }
    }
}

/// Can two flag-gated entries ever be active under the same `Flags`?
fn gates_overlap(a: (Option<&str>, Option<&str>), b: (Option<&str>, Option<&str>)) -> bool {
    let mutually_exclusive = (a.0.is_some() && a.0 == b.1) || (a.1.is_some() && a.1 == b.0);
    !mutually_exclusive
}

/// Claims `accel` for `(flag, unless)` if no earlier entry can be active with it at the same time.
fn claim_accel(
    claimed: &mut Vec<(&'static str, Option<&'static str>, Option<&'static str>)>,
    accel: &'static str,
    flag: Option<&'static str>,
    unless: Option<&'static str>,
) -> bool {
    if claimed
        .iter()
        .any(|&(a, f, u)| a == accel && gates_overlap((f, u), (flag, unless)))
    {
        return false;
    }
    claimed.push((accel, flag, unless));
    true
}

/// Translates `space.enterIndex`'s Mac `ctrl-1`..`ctrl-9` chords to Windows/PC `alt-1`..`alt-9`
/// so they do not collide with `tab.selectIndex` (`ctrl-1`..`ctrl-9`).
fn pc_space_index_accel(accel: &'static str) -> Option<&'static str> {
    Some(match accel {
        "ctrl-1" => "alt-1",
        "ctrl-2" => "alt-2",
        "ctrl-3" => "alt-3",
        "ctrl-4" => "alt-4",
        "ctrl-5" => "alt-5",
        "ctrl-6" => "alt-6",
        "ctrl-7" => "alt-7",
        "ctrl-8" => "alt-8",
        "ctrl-9" => "alt-9",
        _ => return None,
    })
}

/// Translates a Mac accelerator's leading `cmd-` modifier to `ctrl-`, returning `&'static str`
/// without allocating. Accelerators without `cmd` pass through unchanged.
fn pc_accel(accel: &'static str) -> Option<&'static str> {
    // Word moves in text on a PC (D-06, D-07): never an app-wide binding.
    if matches!(accel, "ctrl-left" | "ctrl-right") {
        return None;
    }
    let Some(rest) = accel.strip_prefix("cmd-") else {
        return Some(accel);
    };
    if rest.starts_with("ctrl-") {
        return Some(rest);
    }
    Some(match accel {
        "cmd-0" => "ctrl-0",
        "cmd-1" => "ctrl-1",
        "cmd-2" => "ctrl-2",
        "cmd-3" => "ctrl-3",
        "cmd-4" => "ctrl-4",
        "cmd-5" => "ctrl-5",
        "cmd-6" => "ctrl-6",
        "cmd-7" => "ctrl-7",
        "cmd-8" => "ctrl-8",
        "cmd-9" => "ctrl-9",
        "cmd-+" => "ctrl-+",
        "cmd-=" => "ctrl-=",
        "cmd--" => "ctrl--",
        "cmd-," => "ctrl-,",
        "cmd-." => "ctrl-.",
        "cmd-[" => "ctrl-[",
        "cmd-]" => "ctrl-]",
        "cmd-a" => "ctrl-a",
        "cmd-c" => "ctrl-c",
        "cmd-d" => "ctrl-d",
        "cmd-f" => "ctrl-f",
        "cmd-g" => "ctrl-g",
        "cmd-k" => "ctrl-k",
        "cmd-l" => "ctrl-l",
        "cmd-p" => "ctrl-p",
        "cmd-r" => "ctrl-r",
        "cmd-s" => "ctrl-s",
        "cmd-t" => "ctrl-t",
        "cmd-v" => "ctrl-v",
        "cmd-w" => "ctrl-w",
        "cmd-x" => "ctrl-x",
        "cmd-y" => "ctrl-y",
        "cmd-z" => "ctrl-z",
        "cmd-tab" => "ctrl-tab",
        "cmd-alt-b" => "ctrl-alt-b",
        "cmd-alt-c" => "ctrl-alt-c",
        "cmd-alt-i" => "ctrl-alt-i",
        "cmd-alt-j" => "ctrl-alt-j",
        "cmd-alt-l" => "ctrl-alt-l",
        "cmd-alt-n" => "ctrl-alt-n",
        "cmd-alt-r" => "ctrl-alt-r",
        "cmd-alt-shift-c" => "ctrl-alt-shift-c",
        "cmd-shift-[" => "ctrl-shift-[",
        "cmd-shift-]" => "ctrl-shift-]",
        "cmd-shift-b" => "ctrl-shift-b",
        "cmd-shift-c" => "ctrl-shift-c",
        "cmd-shift-g" => "ctrl-shift-g",
        "cmd-shift-h" => "ctrl-shift-h",
        "cmd-shift-j" => "ctrl-shift-j",
        "cmd-shift-m" => "ctrl-shift-m",
        "cmd-shift-n" => "ctrl-shift-n",
        "cmd-shift-p" => "ctrl-shift-p",
        "cmd-shift-r" => "ctrl-shift-r",
        "cmd-shift-s" => "ctrl-shift-s",
        "cmd-shift-t" => "ctrl-shift-t",
        "cmd-shift-u" => "ctrl-shift-u",
        "cmd-shift-v" => "ctrl-shift-v",
        "cmd-shift-w" => "ctrl-shift-w",
        "cmd-shift-z" => "ctrl-shift-z",
        "cmd-shift-tab" => "ctrl-shift-tab",
        "cmd-shift-backspace" => "ctrl-shift-backspace",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn accel(id: &str) -> Vec<&'static str> {
        Keymap::default()
            .bindings()
            .iter()
            .filter(|b| b.id == id)
            .map(|b| b.accel)
            .collect()
    }

    /// The binding of an accelerator.
    fn bound(accelerator: &str) -> KeyBinding {
        *Keymap::default()
            .bindings()
            .iter()
            .find(|b| b.accel == accelerator)
            .unwrap()
    }

    #[test]
    fn default_bindings_match_design() {
        assert_eq!(accel("tab.new"), ["cmd-t"]);
        assert_eq!(accel("tab.close"), ["cmd-w"]);
        assert_eq!(accel("tab.reopen"), ["cmd-shift-t"]);
        assert_eq!(accel("field.focus"), ["cmd-l"]);
        assert_eq!(accel("tab.newPrivate"), ["cmd-shift-n"]);
        // Two keys each: the Mac's (and Search's) ⇧⌘] and ⇧⌘[, which the menu shows, and ⌃Tab.
        assert_eq!(accel("tab.selectNext"), ["cmd-shift-]", "ctrl-tab"]);
        assert_eq!(accel("tab.selectPrev"), ["cmd-shift-[", "ctrl-shift-tab"]);
        assert_eq!(accel("tab.reload"), ["cmd-r", "cmd-alt-r"]);
        assert_eq!(accel("tab.back"), ["cmd-["]);
        assert_eq!(accel("tab.forward"), ["cmd-]"]);
        assert_eq!(accel("window.toggleTabsPosition"), ["cmd-shift-s"]);
        assert_eq!(accel("bookmark.add"), ["cmd-shift-b"]);
    }

    #[test]
    fn select_index_is_bound_to_cmd_1_through_9_with_its_index() {
        let expected: Vec<String> = (1..=9).map(|n| format!("cmd-{n}")).collect();
        assert_eq!(accel("tab.selectIndex"), expected);
        for n in 1..=9 {
            let b = bound(&format!("cmd-{n}"));
            let params = format!("{{\"index\":{n}}}");
            assert_eq!((b.id, b.params), ("tab.selectIndex", Some(params.as_str())));
        }
    }

    #[test]
    fn enter_space_is_bound_to_ctrl_1_through_9_with_its_index() {
        // Search's keys for the first nine spaces: ⌃1 to ⌃9 (⌘1 to ⌘9 stay the tabs').
        let expected: Vec<String> = (1..=9).map(|n| format!("ctrl-{n}")).collect();
        assert_eq!(accel("space.enterIndex"), expected);
        for n in 1..=9 {
            let b = bound(&format!("ctrl-{n}"));
            let params = format!("{{\"index\":{n}}}");
            assert_eq!(
                (b.id, b.params),
                ("space.enterIndex", Some(params.as_str()))
            );
        }
        assert_eq!(
            Keymap::default().command_for("ctrl-4"),
            Some("space.enterIndex")
        );
    }

    #[test]
    fn page_open_is_bound_to_each_page() {
        for (accelerator, page) in [
            ("cmd-y", "history"),
            ("cmd-shift-j", "downloads"),
            ("cmd-,", "settings"),
            ("cmd-alt-b", "bookmarks"),
            ("cmd-alt-l", "passwords"),
        ] {
            let b = bound(accelerator);
            let params = format!("{{\"page\":\"{page}\"}}");
            assert_eq!(
                (b.id, b.params),
                ("page.open", Some(params.as_str())),
                "{accelerator}"
            );
        }
        assert_eq!(accel("page.open").len(), 5);
    }

    #[test]
    fn only_the_index_page_and_zoom_commands_take_params() {
        for b in Keymap::default().bindings() {
            let takes = matches!(
                b.id,
                "tab.selectIndex"
                    | "space.enterIndex"
                    | "page.open"
                    | "page.zoom"
                    | "page.inspect"
                    | "split.focus"
            ) || (b.id, b.accel) == ("tab.reload", "cmd-alt-r");
            assert_eq!(b.params.is_some(), takes, "{}", b.accel);
        }
    }

    #[test]
    fn the_pc_hard_reload_is_ctrl_shift_r_and_the_reader_moves_to_f9() {
        // Windows browsers' hard reload; the Mac keeps Safari's keys (⇧⌘R reader, ⌥⌘R hard reload).
        let pc = Keymap::default().for_pc();
        let on = |accel: &str| {
            pc.bindings()
                .iter()
                .find(|b| b.accel == accel)
                .map(|b| (b.id, b.params))
        };
        assert_eq!(
            on("ctrl-shift-r"),
            Some(("tab.reload", Some(r#"{"fromOrigin":true}"#)))
        );
        assert_eq!(on("f9"), Some(("reader.toggle", None)));
        assert_eq!(
            on("ctrl-alt-r"),
            Some(("tab.reload", Some(r#"{"fromOrigin":true}"#)))
        );
        assert_eq!(on("ctrl-r"), Some(("tab.reload", None)));
        assert_eq!(
            pc.bindings()
                .iter()
                .filter(|b| b.accel == "ctrl-shift-r")
                .count(),
            1,
            "nothing else on Ctrl+Shift+R"
        );
        let mac = Keymap::default();
        assert_eq!(mac.command_for("cmd-shift-r"), Some("reader.toggle"));
        assert!(mac.bindings().iter().all(|b| b.accel != "f9"));
    }

    #[test]
    fn reading_mode_is_shift_cmd_r() {
        // Safari's key for the reader; no other binding or window key uses it.
        assert_eq!(accel("reader.toggle"), ["cmd-shift-r"]);
        let b = bound("cmd-shift-r");
        assert_eq!((b.id, b.params), ("reader.toggle", None));
        assert_eq!(
            Keymap::default().command_for("cmd-shift-r"),
            Some("reader.toggle")
        );
        assert!(
            Keymap::default()
                .window_keys()
                .iter()
                .all(|k| k.accel != "cmd-shift-r")
        );
    }

    #[test]
    fn hide_anything_is_shift_cmd_h_and_shift_cmd_u() {
        // ⇧⌘H picks, ⇧⌘U lists. Neither is bound to anything else, and neither is a window key
        // (macOS's own ⌘H, Hide, is a different chord).
        assert_eq!(accel("curtain.pick"), ["cmd-shift-h"]);
        assert_eq!(accel("curtain.list"), ["cmd-shift-u"]);
        for accelerator in ["cmd-shift-h", "cmd-shift-u"] {
            let b = bound(accelerator);
            assert_eq!(b.params, None, "{accelerator}");
            assert!(
                Keymap::default()
                    .window_keys()
                    .iter()
                    .all(|k| k.accel != accelerator)
            );
            assert_eq!(
                Keymap::default()
                    .bindings()
                    .iter()
                    .filter(|b| b.accel == accelerator)
                    .count(),
                1
            );
        }
        // Not ⌘H (Hide Emblem), ⌥⌘H (Hide Others) or ⌘U.
        for taken in ["cmd-h", "cmd-alt-h", "cmd-u"] {
            assert_eq!(Keymap::default().command_for(taken), None, "{taken}");
        }
    }

    #[test]
    fn picture_in_picture_is_shift_cmd_p() {
        // ⇧⌘P toggles picture in picture on the selected page. Emblem has no Print or Page Setup,
        // so the chord is free here; no other binding or window key uses it, and it takes no params.
        assert_eq!(accel("pip.toggle"), ["cmd-shift-p"]);
        let b = bound("cmd-shift-p");
        assert_eq!((b.id, b.params), ("pip.toggle", None));
        assert_eq!(
            Keymap::default().command_for("cmd-shift-p"),
            Some("pip.toggle")
        );
        assert_eq!(
            Keymap::default()
                .bindings()
                .iter()
                .filter(|b| b.accel == "cmd-shift-p")
                .count(),
            1
        );
        assert!(
            Keymap::default()
                .window_keys()
                .iter()
                .all(|k| k.accel != "cmd-shift-p")
        );
        // ⌘P is Print (P3e), a different chord.
        assert_eq!(Keymap::default().command_for("cmd-p"), Some("page.print"));
    }

    #[test]
    fn cmd_s_is_toggle_sidebar() {
        // ⌘S folds and unfolds the sidebar (Zen, Arc and Search all do). Emblem has no Save, so the
        // chord is free; no other binding or window key uses it, and it takes no params. ⇧⌘S stays
        // the move of the tab strip.
        assert_eq!(accel("window.toggleSidebar"), ["cmd-s"]);
        let b = bound("cmd-s");
        assert_eq!((b.id, b.params), ("window.toggleSidebar", None));
        assert_eq!(
            Keymap::default().command_for("cmd-s"),
            Some("window.toggleSidebar")
        );
        assert_eq!(
            Keymap::default()
                .bindings()
                .iter()
                .filter(|b| b.accel == "cmd-s")
                .count(),
            1
        );
        assert!(
            Keymap::default()
                .window_keys()
                .iter()
                .all(|k| k.accel != "cmd-s")
        );
        assert_eq!(accel("window.toggleTabsPosition"), ["cmd-shift-s"]);
    }

    #[test]
    fn exactly_the_designed_bindings_exist() {
        // Twenty-six single bindings (P3e: Reload From Origin, Stop, Stop Sound, Print), the nine
        // `tab.selectIndex` ones, the nine `space.enterIndex` ones, the five pages (P4: Passwords),
        // the four zoom keys, the three inspector keys (P3e, flag `web_inspector`), the three
        // split-view keys (#28, flag `split_view`) and New Window (#29, flag `several_windows`).
        assert_eq!(
            Keymap::default().bindings().len(),
            26 + 9 + 9 + 5 + 4 + 3 + 3 + 1
        );
    }

    /// Every combination of the flags that gate a key (and `spaces`, whose keys the app gates on
    /// its own): thirty-two sets of flags.
    fn flag_combinations() -> Vec<Flags> {
        let mut all = Vec::new();
        for bits in 0..32_u8 {
            all.push(Flags {
                web_inspector: bits & 1 != 0,
                tab_switching: bits & 2 != 0,
                spaces: bits & 4 != 0,
                split_view: bits & 8 != 0,
                several_windows: bits & 16 != 0,
                ..Flags::default()
            });
        }
        all
    }

    #[test]
    fn no_accelerator_is_bound_twice() {
        let keymap = Keymap::default();
        assert!(!keymap.bindings().is_empty());
        for flags in flag_combinations() {
            let active = keymap.active_bindings(&flags);
            let accels: BTreeSet<&str> = active.iter().map(|b| b.accel).collect();
            assert_eq!(accels.len(), active.len(), "{flags:?}");
        }
    }

    #[test]
    fn every_gate_names_a_flag() {
        let keymap = Keymap::default();
        let names: BTreeSet<&str> = Flags::all().iter().map(|(n, _)| *n).collect();
        let gates = keymap
            .bindings()
            .iter()
            .flat_map(|b| [b.flag, b.unless])
            .chain(keymap.window_keys().iter().flat_map(|k| [k.flag, k.unless]))
            .flatten();
        let mut seen = 0;
        for gate in gates {
            assert!(names.contains(gate), "{gate} is not a flag");
            seen += 1;
        }
        // Three inspector keys, two ⌃Tab commands, three split keys, New Window, three window keys.
        assert_eq!(seen, 12);
    }

    #[test]
    fn the_p3e_rows_are_bound_with_their_params_and_flags() {
        let keymap = Keymap::default();
        let row = |accelerator: &str| {
            keymap
                .bindings()
                .iter()
                .find(|b| b.accel == accelerator)
                .map(|b| (b.id, b.params, b.flag, b.unless))
                .unwrap()
        };
        assert_eq!(row("cmd-p"), ("page.print", None, None, None));
        assert_eq!(
            row("cmd-alt-r"),
            ("tab.reload", Some(r#"{"fromOrigin":true}"#), None, None)
        );
        assert_eq!(row("cmd-."), ("tab.stop", None, None, None));
        assert_eq!(row("cmd-shift-m"), ("tab.stopSound", None, None, None));
        for (accelerator, panel) in [
            ("cmd-alt-i", "inspector"),
            ("cmd-alt-j", "console"),
            ("cmd-alt-c", "element"),
        ] {
            let params = format!("{{\"panel\":\"{panel}\"}}");
            assert_eq!(
                row(accelerator),
                (
                    "page.inspect",
                    Some(params.as_str()),
                    Some("web_inspector"),
                    None
                )
            );
            // Off: the chord is not bound, so it reaches the page.
            assert!(
                !keymap
                    .accelerators_for(&Flags::default())
                    .contains(&accelerator)
            );
            let on = Flags {
                web_inspector: true,
                ..Flags::default()
            };
            assert!(keymap.accelerators_for(&on).contains(&accelerator));
        }
        // ⌘K is bound only with `tab_switching`; ⇧⌘⌫ always.
        let window = |action| {
            keymap
                .window_keys()
                .iter()
                .find(|k| k.action == action)
                .map(|k| (k.accel, k.flag, k.unless))
                .unwrap()
        };
        assert_eq!(
            window(WindowAction::SearchTabs),
            ("cmd-k", Some("tab_switching"), None)
        );
        assert_eq!(
            window(WindowAction::RecentTab),
            ("ctrl-tab", Some("tab_switching"), None)
        );
        assert_eq!(
            window(WindowAction::RecentTabBack),
            ("ctrl-shift-tab", Some("tab_switching"), None)
        );
        assert_eq!(
            window(WindowAction::ClearHistory),
            ("cmd-shift-backspace", None, None)
        );
        assert!(
            !keymap
                .accelerators_for(&Flags::default())
                .contains(&"cmd-k")
        );
    }

    #[test]
    fn ctrl_tab_is_next_tab_with_tab_switching_off_and_the_switcher_with_it_on() {
        let keymap = Keymap::default();
        let off = Flags::default();
        let on = Flags {
            tab_switching: true,
            ..Flags::default()
        };
        for (accelerator, command, action) in [
            ("ctrl-tab", "tab.selectNext", WindowAction::RecentTab),
            (
                "ctrl-shift-tab",
                "tab.selectPrev",
                WindowAction::RecentTabBack,
            ),
        ] {
            let commands = |flags: &Flags| {
                keymap
                    .active_bindings(flags)
                    .iter()
                    .filter(|b| b.accel == accelerator)
                    .map(|b| b.id)
                    .collect::<Vec<_>>()
            };
            let windows = |flags: &Flags| {
                keymap
                    .active_window_keys(flags)
                    .iter()
                    .filter(|k| k.accel == accelerator)
                    .map(|k| k.action)
                    .collect::<Vec<_>>()
            };
            assert_eq!(commands(&off), [command]);
            assert!(windows(&off).is_empty());
            assert!(commands(&on).is_empty());
            assert_eq!(windows(&on), [action]);
        }
    }

    /// The split rows as `(id, accel, params)`, bound for `flags`.
    fn split_rows(
        keymap: &Keymap,
        flags: &Flags,
    ) -> Vec<(&'static str, &'static str, Option<&'static str>)> {
        keymap
            .active_bindings(flags)
            .iter()
            .filter(|b| b.id.starts_with("split."))
            .map(|b| (b.id, b.accel, b.params))
            .collect()
    }

    #[test]
    fn the_split_keys_are_bound_only_with_split_view() {
        let keymap = Keymap::default();
        let on = Flags::default();
        let off = Flags {
            split_view: false,
            ..Flags::default()
        };
        assert!(split_rows(&keymap, &off).is_empty());
        for chord in ["cmd-alt-n", "ctrl-left", "ctrl-right"] {
            assert!(
                !keymap.accelerators_for(&off).contains(&chord),
                "{chord} must reach the page with the flag off"
            );
            assert!(keymap.accelerators_for(&on).contains(&chord), "{chord}");
        }
        assert_eq!(
            split_rows(&keymap, &on),
            [
                ("split.open", "cmd-alt-n", None),
                ("split.focus", "ctrl-left", Some(r#"{"side":"left"}"#)),
                ("split.focus", "ctrl-right", Some(r#"{"side":"right"}"#)),
            ]
        );
        // Every split key is gated by the flag, nothing else.
        for b in keymap
            .bindings()
            .iter()
            .filter(|b| b.id.starts_with("split."))
        {
            assert_eq!(
                (b.flag, b.unless),
                (Some("split_view"), None),
                "{}",
                b.accel
            );
        }
    }

    #[test]
    fn new_window_is_cmd_n_only_with_several_windows_and_has_no_pc_key() {
        let on = Flags {
            several_windows: true,
            ..Flags::default()
        };
        let keymap = Keymap::default();
        assert!(
            !keymap
                .accelerators_for(&Flags::default())
                .contains(&"cmd-n")
        );
        assert!(keymap.accelerators_for(&on).contains(&"cmd-n"));
        assert_eq!(keymap.command_for("cmd-n"), Some("window.new"));
        let pc = Keymap::default().for_pc();
        assert!(!pc.accelerators_for(&on).contains(&"ctrl-n"));
    }

    #[test]
    fn the_pc_split_key_is_ctrl_alt_n_and_the_arrows_stay_with_the_text() {
        // D-06: Split Current Page is Ctrl+Alt+N; Focus Left/Right Page have no key on a PC,
        // because Ctrl+Left/Right move by word in the field and in web text fields.
        let pc = Keymap::default().for_pc();
        let on = Flags::default();
        assert_eq!(split_rows(&pc, &on), [("split.open", "ctrl-alt-n", None)]);
        let off = Flags {
            split_view: false,
            ..Flags::default()
        };
        assert!(split_rows(&pc, &off).is_empty());
        assert_eq!(pc.command_for("ctrl-alt-n"), Some("split.open"));
        for flags in flag_combinations() {
            let bound = pc.accelerators_for(&flags);
            assert!(!bound.contains(&"ctrl-left"), "{flags:?}");
            assert!(!bound.contains(&"ctrl-right"), "{flags:?}");
            assert_eq!(bound.contains(&"ctrl-alt-n"), flags.split_view, "{flags:?}");
        }
    }

    #[test]
    fn find_has_its_window_keys() {
        let keymap = Keymap::default();
        let key = |action| {
            keymap
                .window_keys()
                .iter()
                .filter(|k| k.action == action)
                .map(|k| k.accel)
                .collect::<Vec<_>>()
        };
        assert_eq!(key(WindowAction::FindOpen), ["cmd-f"]);
        assert_eq!(key(WindowAction::FindNext), ["cmd-g"]);
        assert_eq!(key(WindowAction::FindPrev), ["cmd-shift-g"]);
        assert_eq!(key(WindowAction::PasteAndGo), ["cmd-shift-v"]);
        assert_eq!(key(WindowAction::SearchTabs), ["cmd-k"]);
        assert_eq!(key(WindowAction::RecentTab), ["ctrl-tab"]);
        assert_eq!(key(WindowAction::RecentTabBack), ["ctrl-shift-tab"]);
        assert_eq!(key(WindowAction::ClearHistory), ["cmd-shift-backspace"]);
        assert_eq!(keymap.window_keys().len(), 8);
    }

    #[test]
    fn the_zoom_keys_are_searchs_and_take_their_step() {
        // ⌘+ (and ⌘=), ⌘- and ⌘0, as in Search (`view.zoomIn`, `zoomOut`, `actualSize`).
        for (accelerator, step) in [
            ("cmd-+", "in"),
            ("cmd-=", "in"),
            ("cmd--", "out"),
            ("cmd-0", "reset"),
        ] {
            let b = bound(accelerator);
            let params = format!("{{\"step\":\"{step}\"}}");
            assert_eq!(
                (b.id, b.params),
                ("page.zoom", Some(params.as_str())),
                "{accelerator}"
            );
        }
        assert_eq!(accel("page.zoom"), ["cmd-+", "cmd-=", "cmd--", "cmd-0"]);
    }

    #[test]
    fn the_tabs_menu_keys_are_searchs() {
        // Duplicate Tab ⌘D, Copy Address ⇧⌘C, Copy Clean Link ⌥⇧⌘C, Paste and Go ⇧⌘V
        // (`Shortcuts.swift`); Close Other Tabs has no key there. None takes params, and none is
        // bound to anything else.
        assert_eq!(accel("tab.duplicate"), ["cmd-d"]);
        assert_eq!(accel("tab.copyAddress"), ["cmd-shift-c"]);
        assert_eq!(accel("tab.copyCleanLink"), ["cmd-alt-shift-c"]);
        assert!(accel("tab.closeOthers").is_empty());
        for accelerator in ["cmd-d", "cmd-shift-c", "cmd-alt-shift-c"] {
            assert_eq!(bound(accelerator).params, None, "{accelerator}");
        }
        // ⌘C stays Copy (a system key), and ⇧⌘V is the window's, not a command's.
        assert_eq!(Keymap::default().command_for("cmd-c"), None);
        assert_eq!(Keymap::default().command_for("cmd-shift-v"), None);
    }

    #[test]
    fn the_mac_standard_keys_are_the_ones_every_mac_app_has() {
        let keymap = Keymap::default();
        let key = |action| {
            keymap
                .system_keys()
                .iter()
                .filter(|k| k.action == action)
                .map(|k| k.accel)
                .collect::<Vec<_>>()
        };
        assert_eq!(key(SystemAction::Undo), ["cmd-z"]);
        assert_eq!(key(SystemAction::Redo), ["cmd-shift-z"]);
        assert_eq!(key(SystemAction::Cut), ["cmd-x"]);
        assert_eq!(key(SystemAction::Copy), ["cmd-c"]);
        assert_eq!(key(SystemAction::Paste), ["cmd-v"]);
        assert_eq!(key(SystemAction::SelectAll), ["cmd-a"]);
        assert_eq!(key(SystemAction::Hide), ["cmd-h"]);
        assert_eq!(key(SystemAction::HideOthers), ["cmd-alt-h"]);
        assert_eq!(key(SystemAction::Minimize), ["cmd-m"]);
        assert_eq!(key(SystemAction::CloseWindow), ["cmd-shift-w"]);
        assert_eq!(key(SystemAction::Quit), ["cmd-q"]);
        assert_eq!(keymap.system_keys().len(), 11);
    }

    #[test]
    fn close_window_is_shift_cmd_w_and_cmd_w_still_closes_a_tab() {
        // Search's two keys: ⌘W closes the tab, ⇧⌘W the window.
        assert_eq!(accel("tab.close"), ["cmd-w"]);
        assert_eq!(Keymap::default().command_for("cmd-shift-w"), None);
        assert!(
            Keymap::default()
                .system_keys()
                .iter()
                .any(|k| (k.action, k.accel) == (SystemAction::CloseWindow, "cmd-shift-w"))
        );
    }

    #[test]
    fn no_accelerator_is_bound_twice_anywhere_in_the_keymap() {
        // The commands', the window's and the Mac's keys are one table to the menu bar, so one
        // chord must not be two things.
        // For every combination of the flags that gate a key.
        let keymap = Keymap::default();
        assert_eq!(
            keymap.accelerators().len(),
            keymap.bindings().len() + keymap.window_keys().len() + keymap.system_keys().len()
        );
        for flags in flag_combinations() {
            let all = keymap.accelerators_for(&flags);
            assert_eq!(
                all.len(),
                keymap.active_bindings(&flags).len()
                    + keymap.active_window_keys(&flags).len()
                    + keymap.system_keys().len()
            );
            let unique: BTreeSet<&str> = all.iter().copied().collect();
            assert_eq!(unique.len(), all.len(), "{flags:?}: {all:?}");
        }
    }

    #[test]
    fn a_window_key_never_shares_an_accelerator_with_a_command() {
        let keymap = Keymap::default();
        for flags in flag_combinations() {
            let commands: BTreeSet<&str> = keymap
                .active_bindings(&flags)
                .iter()
                .map(|b| b.accel)
                .collect();
            let window = keymap.active_window_keys(&flags);
            for key in &window {
                assert!(!commands.contains(key.accel), "{flags:?}: {}", key.accel);
            }
            let own: BTreeSet<&str> = window.iter().map(|k| k.accel).collect();
            assert_eq!(own.len(), window.len());
        }
    }

    #[test]
    fn command_ids_are_entity_dot_camel_case_verb() {
        assert!(!Keymap::default().bindings().is_empty());
        for KeyBinding { id, .. } in Keymap::default().bindings() {
            let (entity, verb) = id.split_once('.').unwrap();
            assert!(!entity.is_empty() && !verb.contains('.'), "{id}");
            assert!(entity.chars().all(|c| c.is_ascii_lowercase()), "{id}");
            assert!(verb.starts_with(|c: char| c.is_ascii_lowercase()), "{id}");
            assert!(verb.chars().all(|c| c.is_ascii_alphanumeric()), "{id}");
        }
    }

    fn assert_well_formed(keymap: &Keymap) {
        const MODIFIERS: [&str; 4] = ["cmd", "ctrl", "alt", "shift"];
        assert!(!keymap.bindings().is_empty());
        let window = keymap
            .window_keys()
            .iter()
            .map(|k| (format!("{:?}", k.action), k.accel));
        let system = keymap
            .system_keys()
            .iter()
            .map(|k| (format!("{:?}", k.action), k.accel));
        let commands = keymap.bindings().iter().map(|b| (b.id.to_owned(), b.accel));
        for (id, accel) in commands.chain(window).chain(system) {
            assert_eq!(
                *accel,
                accel.to_lowercase(),
                "{id}: {accel} is not lowercase"
            );
            // The minus key is written `cmd--`: modifiers, a separator and `-` itself.
            let segments: Vec<&str> = match accel.strip_suffix("--") {
                Some(head) => head.split('-').chain(std::iter::once("-")).collect(),
                None => accel.split('-').collect(),
            };
            assert!(
                segments.iter().all(|s| !s.is_empty()),
                "{id}: {accel} has an empty segment"
            );
            let (key, modifiers) = segments.split_last().unwrap();
            assert!(
                !MODIFIERS.contains(key),
                "{id}: {accel} ends in a modifier, not a key"
            );
            // Modifiers appear in the order cmd, ctrl, alt, shift, each at most once.
            let ranks: Vec<usize> = modifiers
                .iter()
                .map(|m| {
                    MODIFIERS
                        .iter()
                        .position(|k| k == m)
                        .unwrap_or_else(|| panic!("{id}: {accel}: {m} is not a modifier"))
                })
                .collect();
            assert!(
                ranks.windows(2).all(|w| w[0] < w[1]),
                "{id}: {accel} modifiers are out of order or repeated"
            );
        }
    }

    #[test]
    fn accelerators_are_well_formed() {
        assert_well_formed(&Keymap::default());
    }

    #[test]
    fn command_for_looks_up_an_accelerator() {
        let keymap = Keymap::default();
        assert_eq!(keymap.command_for("cmd-t"), Some("tab.new"));
        assert_eq!(keymap.command_for("cmd-7"), Some("tab.selectIndex"));
        assert_eq!(keymap.command_for("cmd-y"), Some("page.open"));
        assert_eq!(keymap.command_for("cmd-z"), None);
    }

    #[test]
    fn pc_keymap_maps_cmd_to_ctrl_and_keeps_well_formed_unique_chords() {
        let mac = Keymap::default();
        let pc = Keymap::for_pc(&mac);

        // No `cmd` modifier survives on Windows/PC.
        for accel in pc.accelerators() {
            assert!(!accel.starts_with("cmd-"), "untranslated chord: {accel}");
            assert!(!accel.contains("-cmd-"), "untranslated chord: {accel}");
        }
        assert_well_formed(&pc);

        // No duplicates under any combination of flags, across commands, window and system keys.
        for flags in flag_combinations() {
            let all = pc.accelerators_for(&flags);
            let unique: BTreeSet<&str> = all.iter().copied().collect();
            assert_eq!(unique.len(), all.len(), "{flags:?}: {all:?}");
        }

        // Core command bindings: `cmd` -> `ctrl`, including Settings (`cmd-,` -> `ctrl-,`) and
        // zoom minus (`cmd--` -> `ctrl--`).
        assert_eq!(pc.command_for("ctrl-t"), Some("tab.new"));
        assert_eq!(pc.command_for("ctrl-w"), Some("tab.close"));
        assert_eq!(pc.command_for("ctrl-l"), Some("field.focus"));
        assert_eq!(pc.command_for("ctrl-,"), Some("page.open"));
        assert_eq!(pc.command_for("ctrl--"), Some("page.zoom"));
        assert_eq!(pc.command_for("ctrl-alt-r"), Some("tab.reload"));
        assert_eq!(
            pc.command_for("ctrl-alt-shift-c"),
            Some("tab.copyCleanLink")
        );
        assert_eq!(pc.command_for("cmd-l"), None);

        // Window keys translate `cmd` -> `ctrl` and keep `ctrl-tab` / `ctrl-shift-tab` mutually
        // exclusive with `tab.selectNext` / `tab.selectPrev` across `tab_switching`.
        let window_accel = |action| {
            pc.window_keys()
                .iter()
                .find(|k| k.action == action)
                .map(|k| k.accel)
        };
        assert_eq!(window_accel(WindowAction::FindOpen), Some("ctrl-f"));
        assert_eq!(window_accel(WindowAction::FindNext), Some("ctrl-g"));
        assert_eq!(window_accel(WindowAction::FindPrev), Some("ctrl-shift-g"));
        assert_eq!(window_accel(WindowAction::PasteAndGo), Some("ctrl-shift-v"));
        assert_eq!(window_accel(WindowAction::SearchTabs), Some("ctrl-k"));
        assert_eq!(window_accel(WindowAction::RecentTab), Some("ctrl-tab"));
        assert_eq!(
            window_accel(WindowAction::RecentTabBack),
            Some("ctrl-shift-tab")
        );
        assert_eq!(
            window_accel(WindowAction::ClearHistory),
            Some("ctrl-shift-backspace")
        );
        assert_eq!(pc.window_keys().len(), 8);

        let off = Flags::default();
        let on = Flags {
            tab_switching: true,
            ..Flags::default()
        };
        assert!(
            pc.active_bindings(&off)
                .iter()
                .any(|b| (b.id, b.accel) == ("tab.selectNext", "ctrl-tab"))
        );
        assert!(
            pc.active_window_keys(&on)
                .iter()
                .any(|k| (k.action, k.accel) == (WindowAction::RecentTab, "ctrl-tab"))
        );
    }

    #[test]
    fn pc_keymap_drops_mac_only_system_actions_and_maps_quit_to_ctrl_shift_q() {
        let pc = Keymap::for_pc(&Keymap::default());
        let sys = |action| {
            pc.system_keys()
                .iter()
                .filter(|k| k.action == action)
                .map(|k| k.accel)
                .collect::<Vec<_>>()
        };
        assert_eq!(sys(SystemAction::Undo), ["ctrl-z"]);
        assert_eq!(sys(SystemAction::Redo), ["ctrl-shift-z"]);
        assert_eq!(sys(SystemAction::Cut), ["ctrl-x"]);
        assert_eq!(sys(SystemAction::Copy), ["ctrl-c"]);
        assert_eq!(sys(SystemAction::Paste), ["ctrl-v"]);
        assert_eq!(sys(SystemAction::SelectAll), ["ctrl-a"]);
        assert_eq!(sys(SystemAction::CloseWindow), ["ctrl-shift-w"]);
        assert_eq!(sys(SystemAction::Quit), ["ctrl-shift-q"]);
        // Mac-only system actions are dropped on PC.
        assert!(sys(SystemAction::Hide).is_empty());
        assert!(sys(SystemAction::HideOthers).is_empty());
        assert!(sys(SystemAction::Minimize).is_empty());
        assert_eq!(pc.system_keys().len(), 8);
    }

    #[test]
    fn pc_keymap_maps_spaces_to_alt_digits_and_ctrl_alt_arrows_and_resolves_collisions() {
        // In the default keymap, `tab.selectIndex` (`cmd-1`..`cmd-9` -> `ctrl-1`..`ctrl-9`) keeps
        // Ctrl+digits while `space.enterIndex` moves to `alt-1`..`alt-9`, plus `ctrl-alt-left` /
        // `ctrl-alt-right` for `space.prev` / `space.next`.
        let mac = Keymap::default();
        let pc = Keymap::for_pc(&mac);
        // Plus `space.prev` / `space.next` and the hard reload (`PC_HARD_RELOAD`), minus split
        // view's two arrow chords (D-06) and New Window (`G-18`).
        assert_eq!(pc.bindings().len(), mac.bindings().len() + 2 + 1 - 2 - 1);
        for n in 1..=9 {
            assert_eq!(
                pc.command_for(&format!("ctrl-{n}")),
                Some("tab.selectIndex"),
                "ctrl-{n}"
            );
            assert_eq!(
                pc.command_for(&format!("alt-{n}")),
                Some("space.enterIndex"),
                "alt-{n}"
            );
        }
        assert_eq!(pc.command_for("ctrl-alt-left"), Some("space.prev"));
        assert_eq!(pc.command_for("ctrl-alt-right"), Some("space.next"));

        // Synthetic collision: an earlier `ctrl-tab` keeps ownership when a later `cmd-tab`
        // translates to `ctrl-tab`, and a later window/system key colliding with a binding is
        // likewise dropped.
        let custom = Keymap {
            bindings: vec![
                key("tab.selectNext", "ctrl-tab"),
                key("tab.new", "cmd-tab"),
                key("tab.close", "cmd-w"),
                key("tab.reload", "cmd-r"),
                key("tab.stop", "cmd-ctrl-k"),
            ],
            window_keys: vec![
                window(WindowAction::FindOpen, "cmd-w"),
                window(WindowAction::FindNext, "cmd-g"),
            ],
            system_keys: vec![
                system(SystemAction::Copy, "cmd-r"),
                system(SystemAction::Paste, "cmd-v"),
            ],
        };
        let converted = Keymap::for_pc(&custom);
        assert_eq!(converted.bindings().len(), 4);
        assert_eq!(converted.command_for("ctrl-tab"), Some("tab.selectNext"));
        assert_eq!(converted.command_for("ctrl-k"), Some("tab.stop"));
        assert!(converted.bindings().iter().all(|b| b.id != "tab.new"));
        assert_eq!(converted.window_keys().len(), 1);
        assert_eq!(converted.window_keys()[0].action, WindowAction::FindNext);
        assert_eq!(converted.system_keys().len(), 1);
        assert_eq!(converted.system_keys()[0].action, SystemAction::Paste);
    }
}
