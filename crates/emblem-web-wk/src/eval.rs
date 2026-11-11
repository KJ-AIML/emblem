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
//!   `Err` with the exception's message (its first `MAX_MESSAGE_CHARS` characters);
//! - a result longer than the effect's `max_units` UTF-16 units (its JSON text: three bytes a unit)
//!   is `Err`. What that bounds, exactly (R1): a **string** result is measured on the object WebKit
//!   handed over and is not copied at all when it is too long. A **non-string** result is not
//!   bounded before it is built: `NSJSONSerialization` writes the whole JSON into an `NSData` in
//!   this process (and, for what JSON cannot hold, `description` builds the whole string) before
//!   the length is checked; only the copy into a Rust `String` is refused. No script of ours returns
//!   a non-string a page can make large: `page.text`, reading mode, the icon collector, find and the
//!   picker's start all return strings, each cut in the page below its cap (a page cannot change an
//!   isolated-world script's result), so the cap is a backstop for them.

#![allow(unsafe_code)]

use std::ptr::NonNull;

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

/// Runs `script` in `world` on `web`'s main frame; the answer goes to `events` as `EvalResult`,
/// an error when it is longer than `max_units`.
pub(crate) fn eval(
    web: &WKWebView,
    world: &WKContentWorld,
    script: &str,
    reply: ReplyId,
    max_units: usize,
    events: crate::Events,
) {
    let done = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        wk::guard(|| {
            let value = match NonNull::new(error) {
                // SAFETY: a non-null NSError that WebKit keeps alive for the call.
                Some(e) => Err(error_text(unsafe { e.as_ref() })),
                // SAFETY: WebKit passes a valid object or nil, alive for the call.
                None => result_text(unsafe { result.as_ref() }, max_units),
            };
            events(WebEvent::EvalResult { reply, value });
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

/// The answer text for a result (see the module docs): `Err` when it is longer than `max_units`
/// UTF-16 units (nothing of it is copied then).
pub(crate) fn result_text(result: Option<&AnyObject>, max_units: usize) -> Result<String, String> {
    let too_long = || format!("the page's answer is longer than {max_units} characters");
    let Some(result) = result else {
        return Ok("null".to_owned());
    };
    if let Some(text) = result.downcast_ref::<NSString>() {
        return crate::text::text_of(text, max_units).ok_or_else(too_long);
    }
    match json_text(result, max_units.saturating_mul(3)) {
        Json::Text(text) => Ok(text),
        Json::TooLong => Err(too_long()),
        Json::Cannot => {
            // SAFETY: `description` is NSObject's, every object answers it with an NSString.
            let description: Retained<NSString> = unsafe { objc2::msg_send![result, description] };
            let text = crate::text::text_of(&description, max_units).ok_or_else(too_long)?;
            Ok(format!("\"{}\"", json_escape(&text)))
        }
    }
}

/// What `json_text` made of a value.
enum Json {
    /// Its JSON text.
    Text(String),
    /// Its JSON text is longer than the cap (not copied).
    TooLong,
    /// JSON cannot hold it.
    Cannot,
}

/// `value` as JSON text of at most `max_bytes`, through `NSJSONSerialization`.
fn json_text(value: &AnyObject, max_bytes: usize) -> Json {
    match json_data(value) {
        None => Json::Cannot,
        Some(data) if data.length() > max_bytes => Json::TooLong,
        Some(data) => String::from_utf8(data.to_vec())
            .ok()
            .and_then(|text| {
                let inner = text.strip_prefix('[')?.strip_suffix(']')?;
                Some(inner.to_owned())
            })
            .map_or(Json::Cannot, Json::Text),
    }
}

/// `value` written as JSON, wrapped in an array; `None` when JSON cannot hold it.
fn json_data(value: &AnyObject) -> Option<Retained<objc2_foundation::NSData>> {
    // NSJSONSerialization only takes a collection at the top (and throws, which must not happen
    // here, for anything it cannot write), so the value is wrapped in an array, checked, written,
    // and unwrapped again.
    let wrapped = NSArray::from_slice(&[value]);
    // SAFETY: `wrapped` is a live array.
    if !unsafe { NSJSONSerialization::isValidJSONObject(&wrapped) } {
        return None;
    }
    // SAFETY: `wrapped` passed `isValidJSONObject`, so this does not throw.
    unsafe {
        NSJSONSerialization::dataWithJSONObject_options_error(
            &wrapped,
            NSJSONWritingOptions::FragmentsAllowed,
        )
    }
    .ok()
}

/// The page's exception message (`WKJavaScriptExceptionMessage`), or the error's description:
/// its first `MAX_MESSAGE_CHARS` characters, with "…" when it had more (a page can throw a string
/// as long as it likes).
pub(crate) fn error_text(error: &NSError) -> String {
    use crate::text::{MAX_MESSAGE_CHARS, text_clip};
    let key = NSString::from_str("WKJavaScriptExceptionMessage");
    let message = error
        .userInfo()
        .objectForKey(&key)
        .and_then(|m| m.downcast::<NSString>().ok())
        .map(|m| text_clip(&m, MAX_MESSAGE_CHARS));
    message.unwrap_or_else(|| text_clip(&error.localizedDescription(), MAX_MESSAGE_CHARS))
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
        assert_eq!(result_text(None, 64).unwrap_or_default(), "null");
        let s = NSString::from_str("undefined");
        assert_eq!(result_text(Some(&s), 64).unwrap_or_default(), "undefined");
        let n = NSNumber::new_i32(42);
        assert_eq!(result_text(Some(&n), 64).unwrap_or_default(), "42");
        let b = NSNumber::new_bool(true);
        assert_eq!(result_text(Some(&b), 64).unwrap_or_default(), "true");
        let null = NSNull::null();
        assert_eq!(result_text(Some(&null), 64).unwrap_or_default(), "null");
        let one = NSNumber::new_i32(1);
        let a = NSArray::from_slice(&[&*one]);
        assert_eq!(result_text(Some(&a), 64).unwrap_or_default(), "[1]");
        let d = NSDictionary::from_slices(&[&*NSString::from_str("k")], &[&*s]);
        assert_eq!(
            result_text(Some(&d), 64).unwrap_or_default(),
            r#"{"k":"undefined"}"#
        );
    }

    /// R5 (Task 17): a script's string result, a string inside a result, and an exception's message
    /// with half a surrogate pair in them (a page's text can hold one) are read without aborting a
    /// debug build; the half becomes U+FFFD.
    #[test]
    fn page_strings_with_a_lone_surrogate_do_not_abort() {
        let half = crate::text::ns(&[0x61, 0xd83d]);
        assert_eq!(
            result_text(Some(&half), 64).unwrap_or_default(),
            "a\u{fffd}"
        );
        // Inside an array: JSON cannot write it, so the answer is the array's description (or its
        // JSON, if this Foundation writes one): either way, no abort.
        let a = NSArray::from_slice(&[&*half]);
        assert!(!result_text(Some(&a), 64).unwrap_or_default().is_empty());
        let key = NSString::from_str("WKJavaScriptExceptionMessage");
        let value: &AnyObject = &half;
        let info = NSDictionary::<NSString, AnyObject>::from_slices(&[&*key], &[value]);
        let domain = NSString::from_str("WKErrorDomain");
        // SAFETY: the dictionary's keys are strings and its values objects, as `userInfo` declares.
        let error = unsafe { NSError::errorWithDomain_code_userInfo(&domain, 4, Some(&info)) };
        assert_eq!(error_text(&error), "a\u{fffd}");
    }

    /// Task 17 (B1, R1): a result longer than its cap is not copied (an error), whether a string,
    /// JSON or a description; at the cap it is read. An exception message is cut to
    /// `MAX_MESSAGE_CHARS` characters with "…", a pair across the cut left out whole.
    #[test]
    fn a_result_over_its_cap_is_refused_and_a_message_is_clipped() {
        let s = NSString::from_str(&"a".repeat(100));
        assert_eq!(result_text(Some(&s), 100).map(|t| t.len()), Ok(100));
        assert!(result_text(Some(&s), 99).is_err());
        let one = NSNumber::new_i32(1);
        let many: Vec<&NSNumber> = vec![&*one; 1_000];
        let a = NSArray::from_slice(&many);
        // "[1,1,…]": 2,001 bytes of JSON (2,003 with the wrapping array).
        assert_eq!(result_text(Some(&a), 700).map(|t| t.len()), Ok(2_001));
        assert!(result_text(Some(&a), 600).is_err());

        let mut units = vec![0x61_u16; crate::text::MAX_MESSAGE_CHARS - 1];
        units.extend([0xd83d, 0xde00]);
        units.extend(vec![0x62_u16; 1_000_000]);
        let long = crate::text::ns(&units);
        let key = NSString::from_str("WKJavaScriptExceptionMessage");
        let value: &AnyObject = &long;
        let info = NSDictionary::<NSString, AnyObject>::from_slices(&[&*key], &[value]);
        let domain = NSString::from_str("WKErrorDomain");
        // SAFETY: the dictionary's keys are strings and its values objects, as `userInfo` declares.
        let error = unsafe { NSError::errorWithDomain_code_userInfo(&domain, 4, Some(&info)) };
        let text = error_text(&error);
        assert_eq!(text.chars().count(), crate::text::MAX_MESSAGE_CHARS + 1);
        assert!(
            text.ends_with("a\u{1f600}…"),
            "{}",
            &text[text.len() - 12..]
        );
    }

    #[test]
    fn json_escape_escapes_what_it_must() {
        assert_eq!(json_escape("a\"b\\c\nd\u{1}"), "a\\\"b\\\\c\\nd\\u0001");
    }
}
