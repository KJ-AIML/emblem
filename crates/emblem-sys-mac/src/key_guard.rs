//! A page's keys stay out of GPUI's text input.
//!
//! **The bug.** With a page's text field focused, a plain arrow key (also Home, End, Page Up and
//! Down) typed a box into the field instead of moving the caret: the control character AppKit uses
//! for the key (`U+001C` left, `U+001D` right, ...). It was in 0.1.0 and 0.1.1.
//!
//! **Why.** AppKit offers every key to the window's views as a key equivalent first
//! (`performKeyEquivalent:`), GPUIView before any other. For a key with no text and no modifier but
//! Fn, GPUI (`gpui_macos`, `handle_key_event`) puts the event through GPUIView's own
//! `inputContext` (`handleEvent:`) so that an input method gets a say, and answers "not handled".
//! The key then goes on to the page as an ordinary `keyDown:`, and the page's text input sees an
//! event the system has already interpreted once: it is taken for text, and WebKit inserts the
//! control character. A WKWebView in a window of its own is not affected, and neither is one
//! under a view that is a text-input client but never runs the event through its context; both
//! were tried for this fix with a bare AppKit program.
//!
//! **The fix.** While something other than GPUIView is the window's first responder (a page has the
//! keyboard), GPUIView has no input context: `inputContext` answers `nil`, which `gpui_macos`
//! reads as "no input method here" and goes on without it. Everything else is untouched: GPUI
//! shortcuts still fire (they run before the input context, from the same key-equivalent step),
//! and while GPUI content has the keyboard (the address field, the Settings search) GPUIView has
//! its context as before.
//!
//! [decided-by-agent] Done in this crate, as a method added to GPUIView's class when a window is
//! attached (`install`, from `HostView::attach`), and not as a patch to GPUI: GPUI is a pinned git
//! dependency, and the fix is a rule about native page views, which only this layer knows. The
//! method is added to that class only (NSView's own `inputContext` is not changed) and calls
//! NSView's for every other case. Remove it when the pinned GPUI no longer does this.
//!
//! No other class and no other selector is touched, and a second `install` for the same class does
//! nothing.

#![allow(unsafe_code)]

use std::ffi::c_char;
use std::ptr::{self, NonNull};
use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::sel;
use objc2_app_kit::NSView;

use crate::trampoline;

/// `NSTextInputContext *inputContext`.
type InputContextFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *mut AnyObject;

/// The `inputContext` each guarded class had before (NSView's, found when the guard went in), by
/// the class's address. A view's class is looked up here through its superclasses, so a subclass
/// made later (key-value observing makes one) finds its parent's.
static ORIGINALS: Mutex<Vec<(usize, Imp)>> = Mutex::new(Vec::new());

/// Gives the class of `view` (GPUI's view) the guarded `inputContext`. Does nothing when the class
/// has it already.
pub(crate) fn install(view: &NSView) {
    let class: &AnyClass = view.class();
    let key = ptr::from_ref(class).addr();
    let Ok(mut originals) = ORIGINALS.lock() else {
        return;
    };
    if originals.iter().any(|(at, _)| *at == key) {
        return;
    }
    let sel = sel!(inputContext);
    let Some(method) = class.instance_method(sel) else {
        return;
    };
    let original = method.implementation();
    // SAFETY: `input_context` has the signature of `- (NSTextInputContext *)inputContext`, the
    // type encoding below is that signature, and `class_replaceMethod` adds the method to this
    // class only: when the class inherits `inputContext` (GPUIView does) the superclass keeps its
    // own, and `original` (looked up above) is what this class used until now.
    unsafe {
        let guarded: InputContextFn = input_context;
        let imp: Imp = std::mem::transmute::<InputContextFn, Imp>(guarded);
        objc2::ffi::class_replaceMethod(
            ptr::from_ref(class).cast_mut(),
            sel,
            imp,
            c"@@:".as_ptr().cast::<c_char>(),
        );
    }
    originals.push((key, original));
}

/// The guarded `inputContext`: `nil` while another view has the keys, NSView's answer otherwise.
// SAFETY: this is the implementation of `- (NSTextInputContext *)inputContext` that `install`
// registers for a class of NSViews, so AppKit calls it with a live instance and the selector, on
// the main thread; the body runs under the panic guard and returns a pointer AppKit gave back or
// `nil`.
unsafe extern "C-unwind" fn input_context(this: *mut AnyObject, cmd: Sel) -> *mut AnyObject {
    trampoline::guard(|| {
        if another_view_has_the_keys(this) {
            return None;
        }
        let original = original_of(this)?;
        // SAFETY: `original` is the `inputContext` of this object's class or of a superclass of it
        // (see `ORIGINALS`), called with the receiver and selector it was called with.
        let context = unsafe {
            let call: InputContextFn = std::mem::transmute::<Imp, InputContextFn>(original);
            call(this, cmd)
        };
        NonNull::new(context)
    })
    .map_or(ptr::null_mut(), NonNull::as_ptr)
}

/// Is `view`'s window's first responder something other than `view`: a page, say?
fn another_view_has_the_keys(view: *mut AnyObject) -> bool {
    if view.is_null() {
        return false;
    }
    // SAFETY: AppKit passed `view` as the receiver of a method of an NSView subclass, so it is a
    // live NSView for the length of the call, on the main thread.
    let view = unsafe { &*view.cast::<NSView>() };
    let Some(window) = view.window() else {
        return false;
    };
    let Some(first) = window.firstResponder() else {
        return false;
    };
    !ptr::eq(
        Retained::as_ptr(&first).cast::<AnyObject>(),
        ptr::from_ref(view).cast::<AnyObject>(),
    )
}

/// The implementation `this`'s class (or the nearest superclass that was guarded) had.
fn original_of(this: *mut AnyObject) -> Option<Imp> {
    if this.is_null() {
        return None;
    }
    // SAFETY: as in `another_view_has_the_keys`: `this` is a live object.
    let mut class: Option<&AnyClass> = Some(unsafe { &*this }.class());
    let originals = ORIGINALS.lock().ok()?;
    while let Some(at) = class {
        let key = ptr::from_ref(at).addr();
        if let Some((_, imp)) = originals.iter().find(|(k, _)| *k == key) {
            return Some(*imp);
        }
        class = at.superclass();
    }
    None
}
