//! The Mac going away from the person: it is about to sleep (`NSWorkspaceWillSleepNotification`,
//! on the workspace's own notification center) or its screen locks (`com.apple.screenIsLocked`, a
//! distributed notification). An approved agent session must not outlive either (ADR-010 decision
//! 3, "Session lifetime"): the app ends every one when it hears this.
//!
//! Both observers deliver on the main operation queue, so `on` runs on the main thread. Dropping
//! the [`AwaySubscription`] removes them.
//!
//! Testing: nothing posts these but the system (a test cannot sleep the Mac or lock the screen
//! without the person); `Away` is what the app's tested model reacts to.

#![allow(unsafe_code)]

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{NSWorkspace, NSWorkspaceWillSleepNotification};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSOperationQueue,
    NSString,
};

use crate::trampoline;

/// The distributed notification macOS posts when the screen locks.
const SCREEN_LOCKED: &str = "com.apple.screenIsLocked";

/// Why the Mac went away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Away {
    /// The Mac is about to sleep.
    Sleep,
    /// The screen locked.
    Lock,
}

/// One observer: the center it was added to, and the token that removes it.
type Observer = (
    Retained<NSNotificationCenter>,
    Retained<ProtocolObject<dyn NSObjectProtocol>>,
);

/// The two observers; dropping this removes them.
#[must_use = "dropping the subscription removes its observers"]
pub struct AwaySubscription {
    observers: Vec<Observer>,
}

impl AwaySubscription {
    /// Whether the observers are installed (false only for a call off the main thread).
    pub fn is_active(&self) -> bool {
        !self.observers.is_empty()
    }
}

impl Drop for AwaySubscription {
    fn drop(&mut self) {
        for (center, token) in self.observers.drain(..) {
            // SAFETY: `token` is the object `addObserverForName:…usingBlock:` returned from this
            // same center, which is what `removeObserver:` takes.
            unsafe { center.removeObserver(token.as_ref()) };
        }
    }
}

/// Calls `on` on the main thread when the Mac is about to sleep or its screen locks. Call it on
/// the main thread; off it nothing is installed (reported once through the trampoline sink).
pub fn subscribe(on: impl Fn(Away) + 'static) -> AwaySubscription {
    if MainThreadMarker::new().is_none() {
        trampoline::report("away::subscribe called off the main thread; no events will arrive");
        return AwaySubscription {
            observers: Vec::new(),
        };
    }
    let on = std::rc::Rc::new(on);
    let workspace: Retained<NSNotificationCenter> =
        NSWorkspace::sharedWorkspace().notificationCenter();
    let distributed: Retained<NSNotificationCenter> =
        Retained::into_super(NSDistributedNotificationCenter::defaultCenter());
    let locked = NSString::from_str(SCREEN_LOCKED);
    let mut observers = Vec::new();
    // SAFETY: a static NSString AppKit exports, valid for the life of the process.
    let sleep_name = unsafe { NSWorkspaceWillSleepNotification };
    for (center, name, away) in [
        (workspace, sleep_name, Away::Sleep),
        (distributed, &*locked, Away::Lock),
    ] {
        let on = std::rc::Rc::clone(&on);
        let block = RcBlock::new(move |_: NonNull<NSNotification>| {
            trampoline::guard(|| on(away));
        });
        let queue = NSOperationQueue::mainQueue();
        // SAFETY: `name` is a live NSString; no sender filter (`obj` nil). The block is copied by
        // the center and only ever run on the main operation queue, i.e. on the main thread, where
        // this function runs (checked above): `on`, which need not be `Send`, never runs on another
        // thread. Its body is guarded. The token is kept and removed on drop.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(name),
                None,
                Some(&queue),
                &block,
            )
        };
        observers.push((center, token));
    }
    AwaySubscription { observers }
}
