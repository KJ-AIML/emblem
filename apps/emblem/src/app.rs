//! `Browser`: the engine as a GPUI entity, and the menus and keys that run its commands.
//!
//! Every action is `Engine::execute` (`Browser::run`). After each call the browser:
//! - logs what the ports refused (`Engine::last_effect_errors`);
//! - starts the timers the engine asked for (`timers::schedule`), whose `TimerFired` comes back
//!   through `Browser::web_event`;
//! - tells the window to focus the field when `field.focus` asked (`BrowserEvent::FocusField`);
//! - notifies its observers, so the window redraws from `engine.snapshot()`.
//!
//! WebKit's events reach the engine through a queue: the sink given to `WkEngine` only pushes
//! into a `futures` channel, and one task awaits it and calls `Engine::on_web_event`. An event
//! raised while `execute` runs (a delegate that fires inside `CreateView`) is handled after it
//! returns; the engine is never re-entered from a delegate, and nothing polls.
//!
//! The script socket's requests come the same way (`serve_script`): the socket's threads push
//! them into a channel, one task awaits it and runs each through `script::Router`, which answers
//! a `Pending` request once the host holds its reply. The host tells that task each time a reply
//! lands, so a reply that comes from a timer or a web event is answered without polling.
//!
//! R5: everything here that GPUI or AppKit calls (actions, tasks, the pressure source) runs
//! through `trampoline::guard`.

use std::cell::Cell;
use std::rc::Rc;

use emblem_blueprint::Keymap;
use emblem_domain::{BrowserState, Pressure};
use emblem_engine::{Call, Engine, EngineError, Outcome, WebEvent};
use emblem_primitives::ReplyId;
use emblem_sys_mac::{Edit, PressureSubscription, pressure, trampoline};
use emblem_web_wk::WkEngine;
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{
    App, AppContext, AsyncApp, Context, Entity, EventEmitter, KeyBinding,
    KeyBindingContextPredicate, Menu, MenuItem, OsAction, WeakEntity, actions,
};
use serde_json::{Value, json};

use crate::script::{self, Router, Target};
use crate::timers;
use crate::wiring::{AppHost, Web, log};

/// What the window hears from the browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserEvent {
    /// `Effect::FocusField`: put the keyboard in the address field.
    FocusField,
    /// `Effect::ResizeWindowForTest` (test worlds): resize the window to this many points.
    ResizeWindow { width: u32, height: u32 },
}

/// The engine, its ports, and what keeps the app's sources alive.
pub struct Browser {
    engine: Engine,
    web: Web,
    host: AppHost,
    /// The memory-pressure source; dropping it cancels it.
    pressure: Option<PressureSubscription>,
    /// The script socket, when R9 let it open; its file is removed on quit.
    script: Option<script::Server>,
    /// The writer is shut down once (on quit), and the app quits once.
    quitting: Rc<Cell<bool>>,
}

impl EventEmitter<BrowserEvent> for Browser {}

impl Browser {
    /// The browser over `engine`; `events` is the receiving end of `WkEngine`'s sink. Starts the
    /// task that hands each queued web event to the engine.
    pub fn new(
        engine: Engine,
        web: Web,
        host: AppHost,
        events: UnboundedReceiver<WebEvent>,
        cx: &mut Context<Browser>,
    ) -> Browser {
        cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
            let mut events = events;
            while let Some(e) = events.next().await {
                // A panic in one event is caught inside the lease and reported; the next event
                // is still delivered. The loop ends only when the browser is gone.
                if with_weak_browser(&this, cx, |b, cx| b.web_event(e, cx)).is_none() {
                    break;
                }
            }
        })
        .detach();
        // Any quit (the menu, the last window, the system) writes what is pending first.
        cx.on_app_quit(|browser: &mut Browser, _| {
            trampoline::guard(|| browser.shutdown());
            async {}
        })
        .detach();
        Browser {
            engine,
            web,
            host,
            pressure: None,
            script: None,
            quitting: Rc::new(Cell::new(false)),
        }
    }

    /// The state the views render. Read-only: only `run` changes it.
    pub fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    /// The page side, for the page slot to find a surface's view.
    pub fn wk(&self) -> &WkEngine {
        &self.web.page
    }

    /// Runs command `id` through `Engine::execute`, then settles what it left (see the module
    /// docs).
    pub fn run(
        &mut self,
        id: &str,
        params: Value,
        call: Call,
        cx: &mut Context<Browser>,
    ) -> Result<Outcome<Value>, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.settle(id, cx);
        out
    }

    /// `run` from the window (`Call::ui()`): the answer when it is ready, `None` after logging
    /// why it did not run.
    pub fn ui(&mut self, id: &str, params: Value, cx: &mut Context<Browser>) -> Option<Value> {
        self.ready(id, Call::ui(), params, cx)
    }

    /// `run` from the app's own wiring (`Call::internal()`), as `ui` does.
    pub fn internal(
        &mut self,
        id: &str,
        params: Value,
        cx: &mut Context<Browser>,
    ) -> Option<Value> {
        self.ready(id, Call::internal(), params, cx)
    }

    fn ready(
        &mut self,
        id: &str,
        call: Call,
        params: Value,
        cx: &mut Context<Browser>,
    ) -> Option<Value> {
        match self.run(id, params, call, cx) {
            Ok(Outcome::Ready(v)) => Some(v),
            Ok(Outcome::Pending(_)) => None,
            Err(e) => {
                log(&format!("{id}: {e}"));
                None
            }
        }
    }

    /// A web event (from WebKit, or a timer of ours) through `Engine::on_web_event`.
    pub fn web_event(&mut self, e: WebEvent, cx: &mut Context<Browser>) {
        if let Err(err) = self.engine.on_web_event(e, &mut self.web, &mut self.host) {
            log(&format!("web event: {err}"));
        }
        self.settle("web event", cx);
    }

    /// What a call left: the port errors, the timers, the field focus; then a redraw.
    fn settle(&mut self, what: &str, cx: &mut Context<Browser>) {
        for e in self.engine.last_effect_errors() {
            log(&format!("{what}: {e}"));
        }
        let owed = self.web.take_owed();
        timers::schedule(owed.timers, cx);
        if owed.focus_field {
            cx.emit(BrowserEvent::FocusField);
        }
        if let Some((width, height)) = owed.resize {
            cx.emit(BrowserEvent::ResizeWindow { width, height });
        }
        cx.notify();
    }

    /// Subscribes to the OS memory signal: each change runs `tabs.memoryPressure`.
    pub fn watch_memory_pressure(&mut self, cx: &mut Context<Browser>) {
        let this = cx.weak_entity();
        let async_cx = cx.to_async();
        let subscription = pressure::subscribe(move |level| {
            let this = this.clone();
            // Deferred to a task: the source fires from the main queue, outside any GPUI update.
            async_cx
                .spawn(async move |cx: &mut AsyncApp| {
                    with_weak_browser(&this, cx, |browser, cx| {
                        browser.internal(
                            "tabs.memoryPressure",
                            json!({ "level": level_name(level) }),
                            cx,
                        )
                    });
                })
                .detach();
        });
        if !subscription.is_active() {
            log("memory pressure: no source (not on the main thread)");
        }
        self.pressure = Some(subscription);
    }

    /// Serves the script socket `server`, whose threads push into `requests`: one task takes
    /// each request, and each "a reply landed" of the host, and hands it to a `Router` inside
    /// the browser's lease (see the module docs).
    pub fn serve_script(
        &mut self,
        server: script::Server,
        requests: UnboundedReceiver<script::Request>,
        cx: &mut Context<Browser>,
    ) {
        let (landed_in, landed) = futures::channel::mpsc::unbounded::<()>();
        self.host.notify_replies(landed_in);
        self.script = Some(server);
        cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
            let mut wakes =
                futures::stream::select(requests.map(Wake::Request), landed.map(|()| Wake::Landed));
            let mut router = Router::default();
            while let Some(wake) = wakes.next().await {
                // A panic is caught inside the lease; a request it held is answered `internal`
                // when its responder drops. The loop ends only when the browser is gone.
                let alive = with_weak_browser(&this, cx, |browser, cx| {
                    let mut target = ScriptTarget { browser, cx };
                    match wake {
                        Wake::Request(req) => router.handle(req, &mut target),
                        Wake::Landed => router.drain(&mut target),
                    }
                });
                if alive.is_none() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Removes the script socket's file, writes what is pending and stops the writer. Safe to
    /// call twice.
    pub fn shutdown(&mut self) {
        if let Some(server) = self.script.take() {
            server.remove();
        }
        self.host.shutdown();
    }

    /// The quit path: the writer first, then the app.
    pub fn quit(browser: &Entity<Browser>, cx: &mut App) {
        let quitting = browser.read(cx).quitting.replace(true);
        with_browser(browser, cx, |b, _| b.shutdown());
        if !quitting {
            cx.quit();
        }
    }
}

/// Updates the browser with `f` under `trampoline::guard`, *inside* GPUI's lease of the entity:
/// a panic in `f` is caught and reported before the lease ends, so GPUI gets the browser back
/// and it goes on (the answer is `R::default()`). Every update of the browser goes through this
/// or `with_weak_browser` (R5).
pub fn with_browser<C: AppContext, R: Default>(
    browser: &Entity<Browser>,
    cx: &mut C,
    f: impl FnOnce(&mut Browser, &mut Context<Browser>) -> R,
) -> R {
    browser.update(cx, |b, cx| trampoline::guard(|| f(b, cx)))
}

/// `with_browser` from a task: `None` once the browser is gone.
pub fn with_weak_browser<R: Default>(
    browser: &WeakEntity<Browser>,
    cx: &mut AsyncApp,
    f: impl FnOnce(&mut Browser, &mut Context<Browser>) -> R,
) -> Option<R> {
    browser
        .update(cx, |b, cx| trampoline::guard(|| f(b, cx)))
        .ok()
}

/// What wakes the script socket's task.
enum Wake {
    Request(script::Request),
    /// A reply landed in the host.
    Landed,
}

/// The browser as the script router sees it: `execute` is `Browser::run` with `Call::script()`.
struct ScriptTarget<'a, 'b> {
    browser: &'a mut Browser,
    cx: &'a mut Context<'b, Browser>,
}

impl Target for ScriptTarget<'_, '_> {
    fn execute(&mut self, cmd: &str, params: Value) -> Result<Outcome<Value>, EngineError> {
        self.browser.run(cmd, params, Call::script(), self.cx)
    }

    fn take_reply(&mut self, id: ReplyId) -> Option<Result<Value, EngineError>> {
        self.browser.host.take_reply(id)
    }
}

/// `tabs.memoryPressure`'s `level`.
fn level_name(p: Pressure) -> &'static str {
    match p {
        Pressure::Normal => "normal",
        Pressure::Warning => "warning",
        Pressure::Critical => "critical",
    }
}

// ---- actions ----------------------------------------------------------------------------------

/// A menu item or shortcut that runs command `id` from the window. `index` is the digit of a
/// `cmd-N` shortcut, passed to `tab.selectIndex` as `{index: N}` (its 1-based convention).
#[derive(Debug, Clone, PartialEq, Eq, gpui::Action)]
#[action(namespace = emblem, no_json, no_register)]
pub struct RunCommand {
    pub id: &'static str,
    pub index: Option<u8>,
}

impl RunCommand {
    pub const fn new(id: &'static str) -> RunCommand {
        RunCommand { id, index: None }
    }

    pub fn params(&self) -> Value {
        match self.index {
            Some(n) => json!({ "index": n }),
            None => json!({}),
        }
    }
}

// The edit commands. In the field they edit the field; with a page focused nothing in GPUI
// handles cut, copy, paste or select-all, so the key falls through to the menu item, whose
// `OsAction` sends `cut:` (...) to the page. Undo and redo reach GPUI either way and are passed
// on with `send_edit`.
actions!(
    emblem,
    [
        EditCut,
        EditCopy,
        EditPaste,
        EditSelectAll,
        EditUndo,
        EditRedo,
        Quit
    ]
);

/// The digit of a `cmd-N` accelerator (1 to 9), the index `tab.selectIndex` gets.
fn digit(accelerator: &str) -> Option<u8> {
    let key = accelerator.strip_prefix("cmd-")?;
    let n = key.parse::<u8>().ok()?;
    (key.len() == 1 && (1..=9).contains(&n)).then_some(n)
}

/// The keymap's `(accelerator, command)` pairs, with the digit of `tab.selectIndex`'s nine.
pub fn keymap_commands(keymap: &Keymap) -> Vec<(&'static str, RunCommand)> {
    keymap
        .bindings()
        .iter()
        .map(|(id, accelerator)| {
            let index = if *id == "tab.selectIndex" {
                digit(accelerator)
            } else {
                None
            };
            (*accelerator, RunCommand { id, index })
        })
        .collect()
}

/// The key context of the address field: plain keys (Enter, Escape, arrows) are bound only in
/// it, so they never fire for a focused page (P0 finding 5).
pub const FIELD_CONTEXT: &str = "EmblemField";

/// Binds the keymap, the edit and quit keys and the field's keys, registers what they do, and
/// builds the menu bar from them (GPUI takes each item's shortcut from its binding).
pub fn install_keys_and_menus(browser: &Entity<Browser>, cx: &mut App) {
    let mut bindings = Vec::new();
    for (accelerator, command) in keymap_commands(&Keymap::default()) {
        push_binding(&mut bindings, accelerator, Box::new(command), None, cx);
    }
    let edits: [(&str, Box<dyn gpui::Action>); 7] = [
        ("cmd-x", Box::new(EditCut)),
        ("cmd-c", Box::new(EditCopy)),
        ("cmd-v", Box::new(EditPaste)),
        ("cmd-a", Box::new(EditSelectAll)),
        ("cmd-z", Box::new(EditUndo)),
        ("cmd-shift-z", Box::new(EditRedo)),
        ("cmd-q", Box::new(Quit)),
    ];
    for (accelerator, action) in edits {
        push_binding(&mut bindings, accelerator, action, None, cx);
    }
    match KeyBindingContextPredicate::parse(FIELD_CONTEXT) {
        Ok(field) => {
            let field = Rc::new(field);
            for (accelerator, action) in crate::ui::field::bindings() {
                push_binding(&mut bindings, accelerator, action, Some(field.clone()), cx);
            }
        }
        Err(e) => log(&format!("the field's key context: {e}")),
    }
    cx.bind_keys(bindings);

    let runner = browser.clone();
    cx.on_action(move |command: &RunCommand, cx: &mut App| {
        with_browser(&runner, cx, |b, cx| b.ui(command.id, command.params(), cx));
    });
    let quitter = browser.clone();
    cx.on_action(move |_: &Quit, cx: &mut App| {
        trampoline::guard(|| Browser::quit(&quitter, cx));
    });
    // With a page focused, undo and redo go to it (nothing in GPUI handles them there).
    cx.on_action(|_: &EditUndo, _: &mut App| {
        trampoline::guard(|| emblem_sys_mac::send_edit(Edit::Undo));
    });
    cx.on_action(|_: &EditRedo, _: &mut App| {
        trampoline::guard(|| emblem_sys_mac::send_edit(Edit::Redo));
    });
    cx.set_menus(menus());
}

fn push_binding(
    into: &mut Vec<KeyBinding>,
    accelerator: &str,
    action: Box<dyn gpui::Action>,
    context: Option<Rc<KeyBindingContextPredicate>>,
    cx: &App,
) {
    match KeyBinding::load(accelerator, action, context, false, None, cx) {
        Ok(binding) => into.push(binding),
        Err(e) => log(&format!("key `{accelerator}`: {e}")),
    }
}

fn command(name: &'static str, id: &'static str) -> MenuItem {
    MenuItem::action(name, RunCommand::new(id))
}

fn tab_number(name: &'static str, n: u8) -> MenuItem {
    MenuItem::action(
        name,
        RunCommand {
            id: "tab.selectIndex",
            index: Some(n),
        },
    )
}

/// The menu bar. Every keymap shortcut is also a menu item (ADR-001), and the edit items are
/// `OsAction`s so a focused page gets them.
fn menus() -> Vec<Menu> {
    vec![
        Menu::new("Emblem").items([MenuItem::action("Quit Emblem", Quit)]),
        Menu::new("File").items([
            command("New Tab", "tab.new"),
            command("New Private Tab", "tab.newPrivate"),
            command("Reopen Closed Tab", "tab.reopen"),
            MenuItem::separator(),
            command("Close Tab", "tab.close"),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", EditUndo, OsAction::Undo),
            MenuItem::os_action("Redo", EditRedo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", EditCut, OsAction::Cut),
            MenuItem::os_action("Copy", EditCopy, OsAction::Copy),
            MenuItem::os_action("Paste", EditPaste, OsAction::Paste),
            MenuItem::os_action("Select All", EditSelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([
            command("Reload Page", "tab.reload"),
            MenuItem::separator(),
            command("Move Tabs to the Side or Top", "window.toggleTabsPosition"),
        ]),
        Menu::new("History").items([
            command("Back", "tab.back"),
            command("Forward", "tab.forward"),
        ]),
        Menu::new("Tabs").items([
            command("Open Location…", "field.focus"),
            MenuItem::separator(),
            command("Next Tab", "tab.selectNext"),
            command("Previous Tab", "tab.selectPrev"),
            MenuItem::separator(),
            tab_number("Tab 1", 1),
            tab_number("Tab 2", 2),
            tab_number("Tab 3", 3),
            tab_number("Tab 4", 4),
            tab_number("Tab 5", 5),
            tab_number("Tab 6", 6),
            tab_number("Tab 7", 7),
            tab_number("Tab 8", 8),
            tab_number("Last Tab", 9),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_engine::{Registry, cmds};

    #[test]
    fn keymap_installs_all_commands_known() {
        let registry = Registry::build(cmds::all()).unwrap();
        let commands = keymap_commands(&Keymap::default());
        assert_eq!(commands.len(), Keymap::default().bindings().len());
        for (accelerator, command) in &commands {
            let spec = registry
                .get(command.id)
                .unwrap_or_else(|| panic!("{accelerator}: no command `{}`", command.id));
            assert!(
                spec.surfaces().contains(emblem_engine::Surface::Ui),
                "{accelerator}: `{}` is not on the window's surface",
                command.id
            );
            // Its params pass the command's own check.
            assert!(
                spec.check_params(&command.params()).is_ok(),
                "{accelerator}: {} {}",
                command.id,
                command.params()
            );
            // GPUI can read the accelerator.
            assert!(
                gpui::Keystroke::parse(accelerator).is_ok(),
                "{accelerator} is not a GPUI keystroke"
            );
        }
        // `cmd-N` is `tab.selectIndex {index: N}`, and nothing else carries an index.
        for n in 1..=9_u8 {
            let accelerator = format!("cmd-{n}");
            let found: Vec<&RunCommand> = commands
                .iter()
                .filter(|(a, _)| *a == accelerator)
                .map(|(_, c)| c)
                .collect();
            assert_eq!(
                found,
                [&RunCommand {
                    id: "tab.selectIndex",
                    index: Some(n)
                }],
                "{accelerator}"
            );
            assert_eq!(found[0].params(), json!({ "index": n }));
        }
        assert!(
            commands
                .iter()
                .filter(|(_, c)| c.id != "tab.selectIndex")
                .all(|(_, c)| c.index.is_none() && c.params() == json!({}))
        );
    }

    #[test]
    fn every_menu_command_is_known() {
        let registry = Registry::build(cmds::all()).unwrap();
        let keymap = keymap_commands(&Keymap::default());
        for menu in menus() {
            for item in menu.items {
                if let MenuItem::Action { action, .. } = item
                    && let Some(command) = action.as_any().downcast_ref::<RunCommand>()
                {
                    assert!(registry.get(command.id).is_some(), "{}", command.id);
                    // Every menu command has its shortcut, so the menu shows it.
                    assert!(
                        keymap.iter().any(|(_, c)| c == command),
                        "{command:?} has no shortcut"
                    );
                }
            }
        }
    }

    #[test]
    fn only_cmd_and_one_digit_is_a_tab_number() {
        assert_eq!(digit("cmd-1"), Some(1));
        assert_eq!(digit("cmd-9"), Some(9));
        for no in ["cmd-0", "cmd-10", "ctrl-1", "cmd-shift-1", "cmd-t", "1"] {
            assert_eq!(digit(no), None, "{no}");
        }
    }

    #[test]
    fn pressure_levels_have_their_wire_names() {
        assert_eq!(level_name(Pressure::Normal), "normal");
        assert_eq!(level_name(Pressure::Warning), "warning");
        assert_eq!(level_name(Pressure::Critical), "critical");
    }
}
