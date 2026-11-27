//! The FFI panic trampoline (R5, ADR-007).
//!
//! A Rust panic must never unwind across Win32 window procedures, subclass callbacks, or COM
//! boundaries. Wrap every callback body in [`guard`]; a panic is caught, reported once through
//! the sink, and returns `R::default()`.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

/// Where a caught panic is reported: a plain function, so it is `Send + Sync`.
pub type Sink = fn(&str);

static SINK: OnceLock<Sink> = OnceLock::new();

/// Registers the sink for caught panics. The first call wins (`OnceLock`).
pub fn set_sink(sink: Sink) -> bool {
    SINK.set(sink).is_ok()
}

/// Runs `f`; if it panics, reports the panic once and returns `R::default()`.
pub fn guard<R: Default>(f: impl FnOnce() -> R) -> R {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => {
            report(&message(payload.as_ref()));
            R::default()
        }
    }
}

fn message(payload: &(dyn Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with a non-string payload".to_owned());
    format!("panic in an FFI callback: {text}")
}

pub(crate) fn report(message: &str) {
    match SINK.get() {
        Some(sink) => {
            let _lost = catch_unwind(|| sink(message));
        }
        None => eprintln!("emblem-sys-win: {message}"),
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
        let got: u32 = guard(|| panic!("boom in win callback"));
        assert_eq!(got, 0);
        let seen = SEEN.lock().unwrap().clone();
        let hits: Vec<_> = seen
            .iter()
            .filter(|m| m.contains("boom in win callback"))
            .collect();
        assert_eq!(hits.len(), 1, "reported exactly once: {seen:?}");
    }

    #[test]
    fn guard_passes_the_value_through() {
        assert_eq!(guard(|| 7_u8), 7);
        assert_eq!(guard(|| Some("x")), Some("x"));
    }
}
