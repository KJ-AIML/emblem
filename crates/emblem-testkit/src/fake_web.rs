//! `FakeWeb`: a `WebEngine` that keeps a record of what it was asked and makes no web views.

use emblem_engine::{Capabilities, Effect, WebEngine, WebError};
use emblem_primitives::{SurfaceId, TabId};

/// A web engine for tests. `apply` pushes every effect onto `applied` (in the order received,
/// including one it then fails) and answers the way a real engine does: `CreateView` and
/// `RestoreView` give back a new `SurfaceId`, every other effect `None`.
///
/// The fields are public: a test reads them, and sets `caps`, `next_surface` or `fail_next`
/// before the call it wants to shape.
#[derive(Debug)]
pub struct FakeWeb {
    /// Every effect received, in order.
    pub applied: Vec<Effect>,
    /// The tabs of the `CreateView` effects that succeeded, in order.
    pub created: Vec<TabId>,
    /// The tabs of the `RestoreView` effects that succeeded, in order.
    pub restored: Vec<TabId>,
    /// The tabs of the `DestroyView` effects that succeeded, in order.
    pub destroyed: Vec<TabId>,
    /// How many `InstallRules` effects succeeded.
    pub rules_installed: u32,
    /// What `capabilities()` reports. All `false` until a test sets them.
    pub caps: Capabilities,
    /// The id of the next surface `apply` makes; it moves on by one each time.
    pub next_surface: u64,
    /// When `Some`, the next `apply` returns this error instead of working (and clears it), so
    /// a test fails exactly one effect.
    pub fail_next: Option<WebError>,
    /// When true, the next `apply` panics (and clears this), so a test shows that the engine
    /// survives a web engine that crashes. The effect is recorded in `applied` first, as with
    /// `fail_next`.
    pub panic_next: bool,
}

impl FakeWeb {
    /// A web engine with no capabilities whose first surface is `SurfaceId(1)`.
    pub fn new() -> FakeWeb {
        FakeWeb {
            applied: Vec::new(),
            created: Vec::new(),
            restored: Vec::new(),
            destroyed: Vec::new(),
            rules_installed: 0,
            caps: Capabilities::default(),
            next_surface: 1,
            fail_next: None,
            panic_next: false,
        }
    }

    /// A web engine that reports `caps`.
    pub fn with_caps(caps: Capabilities) -> FakeWeb {
        FakeWeb {
            caps,
            ..FakeWeb::new()
        }
    }

    fn new_surface(&mut self) -> SurfaceId {
        let id = SurfaceId(self.next_surface);
        self.next_surface = self.next_surface.saturating_add(1);
        id
    }
}

impl Default for FakeWeb {
    fn default() -> Self {
        FakeWeb::new()
    }
}

impl WebEngine for FakeWeb {
    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
        self.applied.push(e.clone());
        if std::mem::take(&mut self.panic_next) {
            // `resume_unwind` unwinds like `panic!` without running the panic hook: a test run
            // prints nothing, and no lint objects.
            std::panic::resume_unwind(Box::new("FakeWeb::panic_next"));
        }
        if let Some(err) = self.fail_next.take() {
            return Err(err);
        }
        Ok(match e {
            Effect::CreateView { tab, .. } => {
                self.created.push(*tab);
                Some(self.new_surface())
            }
            Effect::RestoreView { tab } => {
                self.restored.push(*tab);
                Some(self.new_surface())
            }
            Effect::DestroyView { tab, .. } => {
                self.destroyed.push(*tab);
                None
            }
            Effect::InstallRules { .. } => {
                self.rules_installed += 1;
                None
            }
            Effect::Navigate { .. }
            | Effect::Reload { .. }
            | Effect::Back { .. }
            | Effect::Forward { .. }
            | Effect::FocusField
            | Effect::Eval { .. }
            | Effect::Screenshot { .. }
            | Effect::KillContentForTest { .. }
            | Effect::Timer { .. } => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::ReplyId;

    fn create(tab: u64) -> Effect {
        Effect::CreateView {
            tab: TabId(tab),
            url: None,
            private: false,
        }
    }

    #[test]
    fn create_view_answers_with_a_new_surface_each_time() {
        let mut w = FakeWeb::new();
        assert_eq!(w.apply(&create(1)), Ok(Some(SurfaceId(1))));
        assert_eq!(w.apply(&create(2)), Ok(Some(SurfaceId(2))));
        assert_eq!(w.created, [TabId(1), TabId(2)]);
        w.next_surface = 40;
        assert_eq!(
            w.apply(&Effect::RestoreView { tab: TabId(1) }),
            Ok(Some(SurfaceId(40)))
        );
        assert_eq!(w.restored, [TabId(1)]);
    }

    #[test]
    fn other_effects_answer_none_and_are_recorded() {
        let mut w = FakeWeb::new();
        let fx = [
            Effect::DestroyView {
                tab: TabId(3),
                snapshot: true,
            },
            Effect::InstallRules {
                json: "[]".to_owned(),
                hash: [0; 32],
            },
            Effect::FocusField,
            Effect::Timer {
                after_ms: 5,
                reply: ReplyId(1),
            },
        ];
        for e in &fx {
            assert_eq!(w.apply(e), Ok(None), "{e:?}");
        }
        assert_eq!(w.destroyed, [TabId(3)]);
        assert_eq!(w.rules_installed, 1);
        assert_eq!(w.applied, fx);
        assert!(w.created.is_empty());
    }

    #[test]
    fn fail_next_fails_one_effect_then_works_again() {
        let mut w = FakeWeb::new();
        w.fail_next = Some(WebError::new("view gone"));
        assert_eq!(w.apply(&create(1)), Err(WebError::new("view gone")));
        assert!(w.fail_next.is_none());
        // The failed effect was received, but made nothing.
        assert_eq!(w.applied, [create(1)]);
        assert!(w.created.is_empty());
        assert_eq!(w.apply(&create(2)), Ok(Some(SurfaceId(1))));
    }

    #[test]
    fn panic_next_panics_once_after_recording_the_effect() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let mut w = FakeWeb::new();
        w.panic_next = true;
        let caught = catch_unwind(AssertUnwindSafe(|| w.apply(&create(1))));
        assert!(caught.is_err());
        assert!(!w.panic_next, "it panics once");
        assert_eq!(w.applied, [create(1)]);
        assert!(w.created.is_empty());
        assert_eq!(w.apply(&create(2)), Ok(Some(SurfaceId(1))));
    }

    #[test]
    fn it_reports_the_capabilities_it_was_given() {
        assert_eq!(FakeWeb::new().capabilities(), Capabilities::default());
        let caps = Capabilities {
            kill_for_test: true,
            ..Capabilities::default()
        };
        assert!(FakeWeb::with_caps(caps).capabilities().kill_for_test);
    }
}
