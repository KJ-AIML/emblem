//! Native trusted input for `agent.act` on macOS (`WKWebView`, ADR-009 Slice 1d).
//!
//! The Slice 1d spike (`agent_trusted_input_offscreen_spike` in `tests/wk.rs`) established that
//! AppKit `NSEvent`s sent directly to `WKWebView` (`mouseDown:`/`mouseUp:`, `mouseMoved:`,
//! `keyDown:`/`keyUp:`) deliver DOM events with `event.isTrusted === true` in all view hosting
//! states — including hidden background tabs (`setHidden(true)`) and never-attached detached
//! views (`window == None`, non-zero frame) — without ever selecting the tab, ordering any
//! window front, or activating the application.
//!
//! Actions that are better handled atomically in the isolated world (`fill`, `select`, `check`,
//! `scroll`, `focus`), zero-area elements, unrecognized key names, and subframe refs
//! (`f<M>:e<N>`) fall back cleanly to the isolated-world JS path (`is_trusted: false`).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ptr::NonNull;
use std::time::Duration;

use block2::RcBlock;
use emblem_engine::cmds::AgentAction;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use objc2_foundation::{
    NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize, NSString, NSTimer,
};
use objc2_web_kit::WKWebView;

use crate::wk;

/// Delay after dispatching native AppKit input events before reading the post-action snapshot.
///
/// The Slice 1d spike showed that an immediate `evaluateJavaScript` (0 ms) can race ahead of
/// WebKit's WebContent IPC mouse/key dispatch; 60 ms lets the WebContent process finish handling
/// the trusted event first.
pub(crate) const POST_INPUT_SETTLE_MS: u64 = 60;

/// Default layout size given to a detached `WKWebView` with a zero-size frame so WebKit can
/// hit-test native mouse events without attaching the view to any window.
const DETACHED_FALLBACK_WIDTH: f64 = 1280.0;
const DETACHED_FALLBACK_HEIGHT: f64 = 800.0;

/// Returns whether `action` on `ref_id` is eligible for native trusted AppKit input.
pub(crate) fn can_use_native(action: AgentAction, ref_id: &str) -> bool {
    if ref_id.contains(':') {
        return false;
    }
    matches!(
        action,
        AgentAction::Click | AgentAction::Dblclick | AgentAction::Hover | AgentAction::Press
    )
}

/// Ensures a detached `WKWebView` has a non-zero frame without touching any attached view.
pub(crate) fn ensure_layout_frame(web: &WKWebView) {
    let bounds = web.bounds();
    // SAFETY: `web` is a live `WKWebView` on the main thread; reading its `superview` is
    // memory-safe and returns an optional retained `NSView`.
    let has_superview = unsafe { web.superview() }.is_some();
    if (bounds.size.width <= 0.0 || bounds.size.height <= 0.0) && !has_superview {
        web.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(DETACHED_FALLBACK_WIDTH, DETACHED_FALLBACK_HEIGHT),
        ));
    }
}

/// Is the CSS viewport point `(css_x, css_y)` inside a web view of `width` x `height` points at
/// page zoom `scale`? A native event is only made for a point inside the page (ADR-010 decision 3:
/// agent input is addressed to the page only): an element a page placed outside its viewport
/// gets the isolated-world path instead, so no event ever carries a window position over Emblem's
/// own chrome (the approval sheet, the banner). A view with no size yet (detached, laid out on
/// demand) is not checked.
fn inside_view(css_x: f64, css_y: f64, scale: f64, width: f64, height: f64) -> bool {
    if width <= 0.0 || height <= 0.0 {
        return true;
    }
    let (x, y) = (css_x * scale, css_y * scale);
    (0.0..width).contains(&x) && (0.0..height).contains(&y)
}

/// Converts a CSS viewport point `(css_x, css_y)` to AppKit window coordinates (`locationInWindow`)
/// and returns `(point, window_number)`.
fn css_to_window_point(web: &WKWebView, css_x: f64, css_y: f64) -> (NSPoint, isize) {
    // SAFETY: `web` is a live `WKWebView` on the main thread; `pageZoom` returns a `CGFloat`.
    let zoom = unsafe { web.pageZoom() };
    let scale = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    let local = NSPoint::new(css_x * scale, css_y * scale);
    if let Some(win) = web.window() {
        // `WKWebView.isFlipped()` is `true` (top-left origin), so `convertPoint:toView:nil`
        // converts directly to the window's bottom-left coordinate system, accounting for
        // any subview offset inside Emblem's page slot.
        let pt = web.convertPoint_toView(local, None);
        (pt, win.windowNumber())
    } else {
        // Detached views have no NSWindow; WebKit still expects bottom-left coordinates in
        // `NSEvent.locationInWindow`.
        let height = web.bounds().size.height;
        (NSPoint::new(local.x, height - local.y), 0)
    }
}

/// Dispatches native trusted mouse events (`Click`, `Dblclick`, or `Hover`) to `web` at CSS
/// viewport coordinates `(css_x, css_y)`.
pub(crate) fn dispatch_mouse(web: &WKWebView, action: AgentAction, css_x: f64, css_y: f64) -> bool {
    if !css_x.is_finite() || !css_y.is_finite() {
        return false;
    }
    // SAFETY: `web` is a live `WKWebView` on the main thread; `pageZoom` returns a `CGFloat`.
    let zoom = unsafe { web.pageZoom() };
    let scale = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    let size = web.bounds().size;
    if !inside_view(css_x, css_y, scale, size.width, size.height) {
        return false;
    }
    let (pt, window_num) = css_to_window_point(web, css_x, css_y);
    let uptime = NSProcessInfo::processInfo().systemUptime();
    let make_mouse = |kind: NSEventType, click_count: isize, pressure: f32| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            pt,
            NSEventModifierFlags::empty(),
            uptime,
            window_num,
            None,
            0,
            click_count,
            pressure,
        )
    };

    match action {
        AgentAction::Click => {
            let (Some(down), Some(up)) = (
                make_mouse(NSEventType::LeftMouseDown, 1, 1.0),
                make_mouse(NSEventType::LeftMouseUp, 1, 0.0),
            ) else {
                return false;
            };
            web.mouseDown(&down);
            web.mouseUp(&up);
            true
        }
        AgentAction::Dblclick => {
            let (Some(d1), Some(u1), Some(d2), Some(u2)) = (
                make_mouse(NSEventType::LeftMouseDown, 1, 1.0),
                make_mouse(NSEventType::LeftMouseUp, 1, 0.0),
                make_mouse(NSEventType::LeftMouseDown, 2, 1.0),
                make_mouse(NSEventType::LeftMouseUp, 2, 0.0),
            ) else {
                return false;
            };
            web.mouseDown(&d1);
            web.mouseUp(&u1);
            web.mouseDown(&d2);
            web.mouseUp(&u2);
            true
        }
        AgentAction::Hover => {
            let Some(moved) = make_mouse(NSEventType::MouseMoved, 0, 0.0) else {
                return false;
            };
            web.mouseMoved(&moved);
            true
        }
        _ => false,
    }
}

/// Parsed macOS key chord for `NSEvent::keyEventWithType_...`.
#[derive(Debug, PartialEq, Eq)]
struct KeyChord {
    key_code: u16,
    characters: String,
    characters_ignoring_modifiers: String,
    modifiers: NSEventModifierFlags,
}

/// Parses a Playwright-style key chord (e.g. `"Enter"`, `"Shift+Tab"`, `"Control+a"`) into a
/// macOS virtual key code, characters, and modifier flags. Returns `None` for unrecognized keys
/// so the caller can fall back to the JS path.
fn parse_key_chord(spec: &str) -> Option<KeyChord> {
    let parts: Vec<&str> = spec.split('+').filter(|p| !p.is_empty()).collect();
    let (&key_part, mod_parts) = parts.split_last()?;
    let mut modifiers = NSEventModifierFlags::empty();
    for m in mod_parts {
        match m.to_ascii_lowercase().as_str() {
            "shift" => modifiers |= NSEventModifierFlags::Shift,
            "control" | "ctrl" => modifiers |= NSEventModifierFlags::Control,
            "alt" | "option" => modifiers |= NSEventModifierFlags::Option,
            "meta" | "cmd" | "command" => modifiers |= NSEventModifierFlags::Command,
            _ => return None,
        }
    }

    let (key_code, base_chars, shifted_chars): (u16, &str, &str) = match key_part {
        "Enter" | "Return" => (36, "\r", "\r"),
        "Tab" => (48, "\t", "\t"),
        "Space" | " " => (49, " ", " "),
        "Backspace" => (51, "\u{007f}", "\u{007f}"),
        "Escape" | "Esc" => (53, "\u{001b}", "\u{001b}"),
        "Delete" => (117, "\u{f728}", "\u{f728}"),
        "ArrowLeft" => (123, "\u{f702}", "\u{f702}"),
        "ArrowRight" => (124, "\u{f703}", "\u{f703}"),
        "ArrowDown" => (125, "\u{f701}", "\u{f701}"),
        "ArrowUp" => (126, "\u{f700}", "\u{f700}"),
        "Home" => (115, "\u{f729}", "\u{f729}"),
        "End" => (119, "\u{f72b}", "\u{f72b}"),
        "PageUp" => (116, "\u{f72c}", "\u{f72c}"),
        "PageDown" => (121, "\u{f72d}", "\u{f72d}"),
        single if single.chars().count() == 1 => {
            let ch = single.chars().next()?;
            let (code, lower, upper, implicit_shift) = ascii_key_code(ch)?;
            if implicit_shift {
                modifiers |= NSEventModifierFlags::Shift;
            }
            (code, lower, upper)
        }
        _ => return None,
    };

    let has_shift = modifiers.contains(NSEventModifierFlags::Shift);
    let characters = if has_shift { shifted_chars } else { base_chars };
    Some(KeyChord {
        key_code,
        characters: characters.to_owned(),
        characters_ignoring_modifiers: base_chars.to_owned(),
        modifiers,
    })
}

/// Maps common ASCII characters to macOS US-ANSI virtual key codes.
fn ascii_key_code(ch: char) -> Option<(u16, &'static str, &'static str, bool)> {
    let shift = ch.is_ascii_uppercase();
    let lower = ch.to_ascii_lowercase();
    let entry = match lower {
        'a' => (0, "a", "A"),
        's' => (1, "s", "S"),
        'd' => (2, "d", "D"),
        'f' => (3, "f", "F"),
        'h' => (4, "h", "H"),
        'g' => (5, "g", "G"),
        'z' => (6, "z", "Z"),
        'x' => (7, "x", "X"),
        'c' => (8, "c", "C"),
        'v' => (9, "v", "V"),
        'b' => (11, "b", "B"),
        'q' => (12, "q", "Q"),
        'w' => (13, "w", "W"),
        'e' => (14, "e", "E"),
        'r' => (15, "r", "R"),
        'y' => (16, "y", "Y"),
        't' => (17, "t", "T"),
        '1' => (18, "1", "!"),
        '2' => (19, "2", "@"),
        '3' => (20, "3", "#"),
        '4' => (21, "4", "$"),
        '6' => (22, "6", "^"),
        '5' => (23, "5", "%"),
        '=' => (24, "=", "+"),
        '9' => (25, "9", "("),
        '7' => (26, "7", "&"),
        '-' => (27, "-", "_"),
        '8' => (28, "8", "*"),
        '0' => (29, "0", ")"),
        ']' => (30, "]", "}"),
        'o' => (31, "o", "O"),
        'u' => (32, "u", "U"),
        '[' => (33, "[", "{"),
        'i' => (34, "i", "I"),
        'p' => (35, "p", "P"),
        'l' => (37, "l", "L"),
        'j' => (38, "j", "J"),
        '\'' => (39, "'", "\""),
        'k' => (40, "k", "K"),
        ';' => (41, ";", ":"),
        '\\' => (42, "\\", "|"),
        ',' => (43, ",", "<"),
        '/' => (44, "/", "?"),
        'n' => (45, "n", "N"),
        'm' => (46, "m", "M"),
        '.' => (47, ".", ">"),
        '`' => (50, "`", "~"),
        _ => return None,
    };
    Some((entry.0, entry.1, entry.2, shift))
}

/// How many of the agent's last keys are remembered. WebKit hands an unused key back within
/// milliseconds.
const KEYS_KEPT: usize = 32;

thread_local! {
    /// The times of the last keys `dispatch_key` made, newest last.
    static KEYS_SENT: RefCell<VecDeque<f64>> = const { RefCell::new(VecDeque::new()) };
}

/// Remembers the time of a key an agent pressed.
fn sent(time: f64) {
    KEYS_SENT.with(|keys| {
        if let Ok(mut keys) = keys.try_borrow_mut() {
            if keys.len() >= KEYS_KEPT {
                keys.pop_front();
            }
            keys.push_back(time);
        }
    });
}

/// Is the key event of time `time` one that an agent pressed in a page (main thread)?
///
/// `dispatch_key` calls the page's view, so the app does not see the key on its way in. But WebKit
/// sends a key the page made no use of (Esc on most pages) to the app again, for its menus and its
/// first responder, as it does with a person's. The first responder is what the *person* has open:
/// an agent's Esc in a tab at the back would close a dialog in the page they are reading. So the
/// app asks this of every key and stops the agent's (`HostView::on_key_down`). An event keeps its
/// time when it is sent again, and no two have the same one (nanoseconds).
pub fn is_agent_key(time: f64) -> bool {
    KEYS_SENT.with(|keys| {
        keys.try_borrow()
            .is_ok_and(|keys| keys.iter().any(|t| t.to_bits() == time.to_bits()))
    })
}

/// Dispatches native trusted key down + key up events to `web` for `keys`.
pub(crate) fn dispatch_key(web: &WKWebView, keys: &str) -> bool {
    let Some(chord) = parse_key_chord(keys) else {
        return false;
    };
    let window_num = web.window().map_or(0, |w| w.windowNumber());
    let uptime = NSProcessInfo::processInfo().systemUptime();
    let chars = NSString::from_str(&chord.characters);
    let chars_no_mod = NSString::from_str(&chord.characters_ignoring_modifiers);
    let make_key = |kind: NSEventType| {
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::new(0.0, 0.0),
            chord.modifiers,
            uptime,
            window_num,
            None,
            &chars,
            &chars_no_mod,
            false,
            chord.key_code,
        )
    };
    let (Some(down), Some(up)) = (make_key(NSEventType::KeyDown), make_key(NSEventType::KeyUp))
    else {
        return false;
    };
    sent(down.timestamp());
    web.keyDown(&down);
    web.keyUp(&up);
    true
}

/// Runs `run` once on the main run loop after `ms` milliseconds.
pub(crate) fn after_ms(ms: u64, run: impl FnOnce() + 'static) {
    let slot = Cell::new(Some(run));
    let tick = RcBlock::new(move |_timer: NonNull<NSTimer>| {
        wk::guard(|| {
            if let Some(f) = slot.take() {
                f();
            }
        });
    });
    let delay = Duration::from_millis(ms);
    // SAFETY: called on the main thread (all `WkEngine` effects run on the main thread),
    // and the main run loop retains the one-shot timer until it fires.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(delay.as_secs_f64(), false, &tick);
        NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_eligibility_matches_main_frame_pointer_and_key_actions() {
        assert!(can_use_native(AgentAction::Click, "e1"));
        assert!(can_use_native(AgentAction::Dblclick, "e2"));
        assert!(can_use_native(AgentAction::Hover, "e3"));
        assert!(can_use_native(AgentAction::Press, "e4"));
        assert!(!can_use_native(AgentAction::Click, "f1:e1"));
        assert!(!can_use_native(AgentAction::Fill, "e1"));
        assert!(!can_use_native(AgentAction::Select, "e1"));
        assert!(!can_use_native(AgentAction::Check, "e1"));
        assert!(!can_use_native(AgentAction::Scroll, "e1"));
        assert!(!can_use_native(AgentAction::Focus, "e1"));
    }

    /// The app stops an agent's key when WebKit hands it back, and no key of the person's.
    #[test]
    fn an_agents_key_is_known_by_its_time() {
        assert!(!is_agent_key(12.5));
        sent(12.5);
        assert!(is_agent_key(12.5), "also when it comes back twice");
        assert!(is_agent_key(12.5));
        assert!(!is_agent_key(12.500_000_001));
        for i in 0..u8::try_from(KEYS_KEPT).unwrap() {
            sent(100.0 + f64::from(i));
        }
        assert!(!is_agent_key(12.5), "only the last ones are kept");
        assert!(is_agent_key(100.0));
    }

    /// ADR-010 decision 3: a native event is made only for a point inside the page; outside it
    /// (an element the page put above or beside its viewport) the isolated-world path is used.
    #[test]
    fn native_input_only_lands_inside_the_page() {
        assert!(inside_view(10.0, 10.0, 1.0, 800.0, 600.0));
        assert!(inside_view(0.0, 0.0, 1.0, 800.0, 600.0));
        assert!(
            !inside_view(10.0, -5.0, 1.0, 800.0, 600.0),
            "above the page"
        );
        assert!(!inside_view(-1.0, 10.0, 1.0, 800.0, 600.0));
        assert!(!inside_view(800.0, 10.0, 1.0, 800.0, 600.0));
        assert!(!inside_view(10.0, 600.0, 1.0, 800.0, 600.0));
        assert!(
            !inside_view(500.0, 10.0, 2.0, 800.0, 600.0),
            "zoomed past the edge"
        );
        assert!(
            inside_view(-50.0, -50.0, 1.0, 0.0, 0.0),
            "no size yet: not checked"
        );
    }

    #[test]
    fn parses_named_keys_and_chords() {
        let enter = parse_key_chord("Enter").expect("Enter");
        assert_eq!(enter.key_code, 36);
        assert_eq!(enter.characters, "\r");
        assert_eq!(enter.modifiers, NSEventModifierFlags::empty());

        let shift_tab = parse_key_chord("Shift+Tab").expect("Shift+Tab");
        assert_eq!(shift_tab.key_code, 48);
        assert_eq!(shift_tab.modifiers, NSEventModifierFlags::Shift);

        let cmd_a = parse_key_chord("Meta+a").expect("Meta+a");
        assert_eq!(cmd_a.key_code, 0);
        assert_eq!(cmd_a.characters, "a");
        assert_eq!(cmd_a.modifiers, NSEventModifierFlags::Command);

        let upper_a = parse_key_chord("A").expect("A");
        assert_eq!(upper_a.key_code, 0);
        assert_eq!(upper_a.characters, "A");
        assert_eq!(upper_a.modifiers, NSEventModifierFlags::Shift);

        assert!(parse_key_chord("").is_none());
        assert!(parse_key_chord("UnknownKey").is_none());
        assert!(parse_key_chord("BogusMod+a").is_none());
    }
}
