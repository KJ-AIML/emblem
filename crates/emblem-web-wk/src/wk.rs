//! `wk::guard`: the FFI panic trampoline of this crate (R5, ADR-002 item 4). L5 crates never
//! depend on each other, so this is this crate's own copy of `emblem-sys-mac`'s `trampoline`,
//! with the same contract and the same tests; `cargo xtask verify` (gate `unsafe`) looks for
//! `wk::guard(` at the start of every `extern "C" fn` and `RcBlock::new(` body here.
//!
//! A Rust panic must never unwind into Objective-C or C: that is undefined behaviour, and in
//! practice an abort. So every callback WebKit or AppKit makes into this crate (an `extern "C" fn`,
//! a block, a `define_class!` method: the delegates, the KVO observer, the completion handlers)
//! runs its body through [`guard`].
//! A panic there is caught, reported once through the sink, and the callback returns
//! `R::default()`. The app registers the sink once at start ([`set_sink`]) and turns the message
//! into `ErrorCode::Internal`; until then a panic message goes to stderr.
//!
//! `guard` never aborts, and neither does anything here: the workspace never sets
//! `panic = "abort"`, so `catch_unwind` always sees the panic.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

/// Where a caught panic is reported: a plain function, so it is `Send + Sync` and has no state of
/// its own to poison.
pub type Sink = fn(&str);

static SINK: OnceLock<Sink> = OnceLock::new();

/// Moves apart (`Some((policy, commit))`, in UTF-16 units) or restores (`None`) the two address limits
/// (2 MiB each, `text::MAX_COMMITTED_URL_UNITS`): what the policy decision accepts for the address of
/// a navigation, and what a commit accepts. A test lifts the first and lowers the second so an address
/// the policy lets through is over the limit at the commit and the backstop there
/// (`delegates::did_commit`) runs. A debug build only: a release build has no such switch.
#[cfg(debug_assertions)]
pub fn set_url_limits_for_test(limits: Option<(usize, usize)>) {
    crate::text::set_url_limits(limits);
}

/// Registers the sink for caught panics. The first call wins (`OnceLock`); a later call returns
/// `false` and changes nothing.
pub fn set_sink(sink: Sink) -> bool {
    SINK.set(sink).is_ok()
}

/// Runs `f`; if it panics, reports the panic once and returns `R::default()`.
///
/// Wrap the whole body of every FFI callback: `extern "C" fn cb(..) { wk::guard(|| ..) }`.
/// The closure is treated as unwind safe (`AssertUnwindSafe`): after a caught panic the callback
/// returns a default, and state the closure touched may be half-updated. That is the price of
/// not crashing (R5); the report says where it happened.
pub fn guard<R: Default>(f: impl FnOnce() -> R) -> R {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => {
            report(&message(payload.as_ref()));
            R::default()
        }
    }
}

/// The panic's message, when it is a string (it nearly always is).
fn message(payload: &(dyn Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with a non-string payload".to_owned());
    format!("panic in an FFI callback: {text}")
}

/// Hands the message to the sink (also for a misuse this crate detects without a panic). The sink
/// itself must not unwind out of here either, so it runs under its own `catch_unwind`; a sink
/// that panics loses that one report.
pub(crate) fn report(message: &str) {
    match SINK.get() {
        Some(sink) => {
            let _lost = catch_unwind(|| sink(message));
        }
        None => eprintln!("emblem-web-wk: {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn record(message: &str) {
        if let Ok(mut seen) = SEEN.lock() {
            seen.push(message.to_owned());
        }
    }

    #[test]
    fn guard_returns_default_on_panic() {
        set_sink(record);
        let got: u32 = guard(|| panic!("boom in a callback"));
        assert_eq!(got, 0);
        let seen = SEEN.lock().unwrap().clone();
        let hits: Vec<_> = seen
            .iter()
            .filter(|m| m.contains("boom in a callback"))
            .collect();
        assert_eq!(hits.len(), 1, "reported exactly once: {seen:?}");
    }

    #[test]
    fn guard_passes_the_value_through() {
        assert_eq!(guard(|| 7_u8), 7);
        assert_eq!(guard(|| Some("x")), Some("x"));
    }
}
