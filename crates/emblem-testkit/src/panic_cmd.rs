//! `PanicCmd`: a command that panics, to show that `Engine::execute` survives one (R5).

use emblem_domain::Event;
use emblem_engine::{
    Access, CmdError, Command, Ctx, Effect, Example, Kind, Outcome, Surfaces, Wait,
};
use emblem_primitives::{ErrorCode, TabId};

/// `test.panic`: on every surface, open to any caller, and it always panics.
///
/// Before it panics it uses everything a command can: it emits an event that would close tab 1,
/// asks for an effect, registers a pending reply and takes a tab id and a reply id. A test
/// registers it next to its own commands (`spec::<PanicCmd>()`), calls it and then checks that
/// none of that reached the state, the web engine, the host or the id counters.
///
/// The panic is `std::panic::resume_unwind`: it unwinds like `panic!` does, but it does not run
/// the panic hook, so a test run prints nothing, and no lint objects to it.
pub struct PanicCmd;

impl Command for PanicCmd {
    const ID: &'static str = "test.panic";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI
        .union(Surfaces::SCRIPT)
        .union(Surfaces::INTERNAL);
    type Params = ();
    type Output = ();

    fn examples() -> Vec<Example<()>> {
        vec![Example::err(
            (),
            ErrorCode::Internal,
            "always panics; the engine answers `internal` and changes nothing",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: ()) -> Result<Outcome<()>, CmdError> {
        ctx.emit(Event::TabClosed(TabId(1)));
        ctx.effect(Effect::FocusField);
        let _reply = ctx.pending(Wait::Eval(TabId(1)));
        let _tab = ctx.next_tab_id();
        std::panic::resume_unwind(Box::new("test.panic"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::BrowserState;
    use emblem_engine::{Registry, Surface, spec};
    use emblem_primitives::{IdGen, Millis};
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[test]
    fn it_has_the_id_and_the_surfaces_a_test_needs() {
        let s = spec::<PanicCmd>();
        assert_eq!(s.id(), "test.panic");
        assert!(Registry::build(vec![vec![s]]).is_ok());
        let s = spec::<PanicCmd>();
        for surface in [Surface::Ui, Surface::Script, Surface::Internal] {
            assert!(s.surfaces().contains(surface));
        }
        assert_eq!(s.access(), Access::Open);
    }

    #[test]
    fn run_unwinds_with_a_str_payload() {
        let state = BrowserState::default();
        let mut ctx = Ctx::new(&state, Millis(0), Surface::Script, IdGen::new());
        let caught = catch_unwind(AssertUnwindSafe(|| PanicCmd::run(&mut ctx, ())));
        let payload = caught.err().unwrap();
        assert_eq!(payload.downcast_ref::<&str>(), Some(&"test.panic"));
    }
}
