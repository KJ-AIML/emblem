//! `Effect::Eval`: a script run in the page's isolated world, and its answer as text.
//!
//! The script runs in `WKContentWorld.worldWithName("Emblem")` (main frame): it sees the page's
//! DOM but not the page's own JavaScript (a `window.x` the page set is `undefined` there), and the
//! page cannot see or change it.
//!
//! The answer (`WebEvent::EvalResult.value`):
//! - a string result is the string itself, as it is (`page.text` answers the page's text, not a
//!   JSON string literal of it);
//! - any other result is its JSON text: a number `1`, `true`, `null` (also for `undefined`, which
//!   WebKit hands over as nil), an array or object as `[…]`/`{…}`;
//! - a result JSON cannot write (a `Date`) is its description, as a JSON string;
//! - a script that throws, or a result WebKit cannot bring over (a DOM node, a function), is
//!   `Err` with the exception's message.

#![allow(unsafe_code)]

use std::ptr::NonNull;
use std::sync::mpsc::Sender;

use block2::RcBlock;
use emblem_engine::WebEvent;
use emblem_primitives::ReplyId;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSArray, NSError, NSJSONSerialization, NSJSONWritingOptions, NSString};
use objc2_web_kit::{WKContentWorld, WKWebView};

use crate::wk;

/// The name of the isolated world the engine's scripts run in.
pub const WORLD_NAME: &str = "Emblem";

/// The isolated world (one per engine: WebKit hands out the same world for the same name while
/// one is alive).
pub(crate) fn isolated_world(mtm: objc2::MainThreadMarker) -> Retained<WKContentWorld> {
    // SAFETY: a class method on the main thread with a live name.
    unsafe { WKContentWorld::worldWithName(&NSString::from_str(WORLD_NAME), mtm) }
}

/// Runs `script` in `world` on `web`'s main frame; the answer goes to `events` as `EvalResult`.
pub(crate) fn eval(
    web: &WKWebView,
    world: &WKContentWorld,
    script: &str,
    reply: ReplyId,
    events: Sender<WebEvent>,
) {
    let done = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        wk::guard(|| {
            let value = match NonNull::new(error) {
                // SAFETY: a non-null NSError that WebKit keeps alive for the call.
                Some(e) => Err(error_text(unsafe { e.as_ref() })),
                // SAFETY: WebKit passes a valid object or nil, alive for the call.
                None => Ok(result_text(unsafe { result.as_ref() })),
            };
            let _gone = events.send(WebEvent::EvalResult { reply, value });
        })
    });
    // SAFETY: `web`, the script, `world` and the handler are live; a nil frame is the main frame;
    // WebKit copies the handler and calls it once, on the main thread.
    unsafe {
        web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(script),
            None,
            world,
            Some(&done),
        );
    }
}

/// The answer text for a result (see the module docs).
pub(crate) fn result_text(result: Option<&AnyObject>) -> String {
    let Some(result) = result else {
        return "null".to_owned();
    };
    if let Some(text) = result.downcast_ref::<NSString>() {
        return text.to_string();
    }
    json_text(result).unwrap_or_else(|| {
        // SAFETY: `description` is NSObject's, every object answers it with an NSString.
        let description: Retained<NSString> = unsafe { objc2::msg_send![result, description] };
        let text = description.to_string();
        format!("\"{}\"", json_escape(&text))
    })
}

/// `value` as JSON text, through `NSJSONSerialization`; `None` when JSON cannot hold it.
fn json_text(value: &AnyObject) -> Option<String> {
    // NSJSONSerialization only takes a collection at the top (and throws, which must not happen
    // here, for anything it cannot write), so the value is wrapped in an array, checked, written,
    // and unwrapped again.
    let wrapped = NSArray::from_slice(&[value]);
    // SAFETY: `wrapped` is a live array.
    if !unsafe { NSJSONSerialization::isValidJSONObject(&wrapped) } {
        return None;
    }
    // SAFETY: `wrapped` passed `isValidJSONObject`, so this does not throw.
    let data = unsafe {
        NSJSONSerialization::dataWithJSONObject_options_error(
            &wrapped,
            NSJSONWritingOptions::FragmentsAllowed,
        )
    }
    .ok()?;
    let text = String::from_utf8(data.to_vec()).ok()?;
    let inner = text.strip_prefix('[')?.strip_suffix(']')?;
    Some(inner.to_owned())
}

/// The page's exception message (`WKJavaScriptExceptionMessage`), or the error's description.
fn error_text(error: &NSError) -> String {
    let key = NSString::from_str("WKJavaScriptExceptionMessage");
    let message = error
        .userInfo()
        .objectForKey(&key)
        .and_then(|m| m.downcast::<NSString>().ok())
        .map(|m| m.to_string());
    message.unwrap_or_else(|| error.localizedDescription().to_string())
}

/// `text` escaped for a JSON string literal.
fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::{NSDictionary, NSNull, NSNumber};

    #[test]
    fn strings_are_themselves_and_the_rest_is_json() {
        assert_eq!(result_text(None), "null");
        let s = NSString::from_str("undefined");
        assert_eq!(result_text(Some(&s)), "undefined");
        let n = NSNumber::new_i32(42);
        assert_eq!(result_text(Some(&n)), "42");
        let b = NSNumber::new_bool(true);
        assert_eq!(result_text(Some(&b)), "true");
        let null = NSNull::null();
        assert_eq!(result_text(Some(&null)), "null");
        let one = NSNumber::new_i32(1);
        let a = NSArray::from_slice(&[&*one]);
        assert_eq!(result_text(Some(&a)), "[1]");
        let d = NSDictionary::from_slices(&[&*NSString::from_str("k")], &[&*s]);
        assert_eq!(result_text(Some(&d)), r#"{"k":"undefined"}"#);
    }

    #[test]
    fn json_escape_escapes_what_it_must() {
        assert_eq!(json_escape("a\"b\\c\nd\u{1}"), "a\\\"b\\\\c\\nd\\u0001");
    }
}
