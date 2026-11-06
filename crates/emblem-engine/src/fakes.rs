//! Test-only commands, for the tests of this crate. There are no real commands here: they live
//! in `cmds` (Tasks 13 and 14).

/// A command with `()` params and output that does nothing: `fake_command!(Name, "entity.verb")`.
macro_rules! fake_command {
    ($name:ident, $id:literal) => {
        struct $name;
        impl $crate::Command for $name {
            const ID: &'static str = $id;
            const KIND: $crate::Kind = $crate::Kind::Query;
            const ACCESS: $crate::Access = $crate::Access::Open;
            const SURFACES: $crate::Surfaces = $crate::Surfaces::UI;
            type Params = ();
            type Output = ();
            fn examples() -> Vec<$crate::Example<()>> {
                vec![$crate::Example::ok((), "")]
            }
            fn run(
                _: &mut $crate::Ctx<'_>,
                _: (),
            ) -> Result<$crate::Outcome<()>, $crate::CmdError> {
                Ok($crate::Outcome::Ready(()))
            }
        }
    };
}

pub(crate) use fake_command;
