//! The PC going away from the person: it is about to sleep or hibernate (`PBT_APMSUSPEND`), or the
//! Windows session locks (`WTS_SESSION_LOCK`). An approved agent session must not outlive either
//! (ADR-010 decision 3, "Session lifetime"): the app ends every one when it hears this. The API is
//! `emblem_sys_mac::away`'s.
//!
//! Both arrive at a hidden window on the thread that called [`subscribe`], so `on` runs there. A
//! message-only window gets no broadcasts, so the power message is asked for by name
//! (`RegisterSuspendResumeNotification`).
//!
//! Any program of the same user can post these messages. All that does is end agent sessions.

#![allow(unsafe_code)]

use windows::Win32::Foundation::{HANDLE, LRESULT};
use windows::Win32::System::Power::{
    HPOWERNOTIFY, RegisterSuspendResumeNotification, UnregisterSuspendResumeNotification,
};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_WINDOW_HANDLE, PBT_APMSUSPEND, WM_POWERBROADCAST, WM_WTSSESSION_CHANGE,
    WTS_SESSION_LOCK,
};

use crate::sink::Sink;
use crate::trampoline;

/// Why the PC went away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Away {
    /// The PC is about to sleep or hibernate.
    Sleep,
    /// The Windows session locked.
    Lock,
}

/// The two registrations and their window; dropping this removes them.
#[must_use = "dropping the subscription removes its notifications"]
pub struct AwaySubscription {
    sink: Option<Sink>,
    power: Option<HPOWERNOTIFY>,
    session: bool,
}

impl AwaySubscription {
    /// Whether anything is heard. One of the two is worth keeping when the other was refused
    /// (which `subscribe` reported).
    pub fn is_active(&self) -> bool {
        self.power.is_some() || self.session
    }
}

impl Drop for AwaySubscription {
    fn drop(&mut self) {
        if let Some(power) = self.power.take() {
            // SAFETY: the handle `RegisterSuspendResumeNotification` returned, given back once.
            let _off = unsafe { UnregisterSuspendResumeNotification(power) };
        }
        if let Some(sink) = self.sink.take()
            && self.session
        {
            // SAFETY: our own window, registered in `subscribe` and still alive.
            let _off = unsafe { WTSUnRegisterSessionNotification(sink.hwnd()) };
        }
    }
}

/// What a message means, if it is one of the two.
fn away_of(message: u32, what: usize) -> Option<Away> {
    let what = u32::try_from(what).ok()?;
    match (message, what) {
        (WM_POWERBROADCAST, PBT_APMSUSPEND) => Some(Away::Sleep),
        (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => Some(Away::Lock),
        _ => None,
    }
}

/// Calls `on` on this thread when the PC is about to sleep or the session locks. The thread needs
/// a message loop. What cannot be installed is reported once through the trampoline sink.
pub fn subscribe(on: impl Fn(Away) + 'static) -> AwaySubscription {
    let sink = Sink::new(move |message, what| {
        on(away_of(message, what.0)?);
        // "Handled", for both messages.
        Some(LRESULT(1))
    });
    let Some(sink) = sink else {
        trampoline::report("away::subscribe: no hidden window; no events will arrive");
        return AwaySubscription {
            sink: None,
            power: None,
            session: false,
        };
    };
    // SAFETY: our own live window; the handle is given back on drop, before the window goes.
    let power = unsafe {
        RegisterSuspendResumeNotification(HANDLE(sink.hwnd().0), DEVICE_NOTIFY_WINDOW_HANDLE)
    }
    .inspect_err(|e| trampoline::report(&format!("away::subscribe: sleep: {e}")))
    .ok();
    // SAFETY: our own live window; taken back on drop, before the window goes.
    let session = unsafe { WTSRegisterSessionNotification(sink.hwnd(), NOTIFY_FOR_THIS_SESSION) }
        .inspect_err(|e| trampoline::report(&format!("away::subscribe: lock: {e}")))
        .is_ok();
    AwaySubscription {
        sink: Some(sink),
        power,
        session,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindow, PBT_APMRESUMEAUTOMATIC, SendMessageW, WTS_SESSION_UNLOCK,
    };

    /// Nobody locks the PC or puts it to sleep in a test: the messages Windows sends are sent here.
    #[test]
    fn a_sleep_and_a_lock_are_heard_and_nothing_else_is() {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let heard = Rc::clone(&seen);
        let subscription = subscribe(move |why| heard.borrow_mut().push(why));
        assert!(subscription.power.is_some() && subscription.session);
        let hwnd = subscription.sink.as_ref().unwrap().hwnd();
        for (message, what) in [
            (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK),
            (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC),
            // The same numbers under the other message mean something else.
            (WM_WTSSESSION_CHANGE, PBT_APMSUSPEND),
            (WM_POWERBROADCAST, WTS_SESSION_LOCK),
            (WM_POWERBROADCAST, PBT_APMSUSPEND),
            (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK),
        ] {
            let what = WPARAM(usize::try_from(what).unwrap());
            // SAFETY: a message to our own window, on this thread.
            let _answer = unsafe { SendMessageW(hwnd, message, Some(what), Some(LPARAM(0))) };
        }
        assert_eq!(*seen.borrow(), [Away::Sleep, Away::Lock]);
        drop(subscription);
        // SAFETY: only asks whether the handle names a window.
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
        assert_eq!(
            Rc::strong_count(&seen),
            1,
            "the closure went with the window"
        );
    }
}
