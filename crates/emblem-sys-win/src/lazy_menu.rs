//! Lazy native submenus (Windows has no native menu bar; Plan Decision 7).

use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyItem {
    pub title: String,
    pub kind: LazyKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LazyKind {
    Pick(u64),
    Submenu(u64),
    Disabled,
    Separator,
}

pub type Provider = Rc<dyn Fn(u64) -> Vec<LazyItem>>;
pub type OnPick = Rc<dyn Fn(u64)>;

/// Always returns `false` on Windows (no native NSMenu menu bar).
pub fn attach(
    _menu: &str,
    _submenu: &str,
    _root: u64,
    _provider: Provider,
    _on_pick: OnPick,
) -> bool {
    false
}
