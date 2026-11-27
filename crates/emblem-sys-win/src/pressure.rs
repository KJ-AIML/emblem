//! Memory pressure notifications on Windows (W2 implements `CreateMemoryResourceNotification`).

use emblem_domain::Pressure;

/// A memory-pressure subscription (inactive stub in W1; real W2 implementation follows).
#[must_use = "dropping the subscription cancels it"]
pub struct PressureSubscription;

impl PressureSubscription {
    pub fn is_active(&self) -> bool {
        false
    }
}

/// Subscribes to system memory pressure changes (no-op in W1; W2 wires Win32 notifications).
pub fn subscribe(_on: impl Fn(Pressure) + 'static) -> PressureSubscription {
    PressureSubscription
}
