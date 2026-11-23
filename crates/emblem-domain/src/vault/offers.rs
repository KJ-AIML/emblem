//! Which saved sign-ins a sign-in field is offered (P4 decision 7): the exact site's, then, for a
//! field that clearly is a sign-in's (`wide`), its https siblings on the same registrable domain.
//!
//! P4 Task 0: `offers` answers nothing (Stream B).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Kept, Site};
use emblem_primitives::LoginId;

/// What the forms script found focused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum FieldKind {
    Password,
    Username,
    /// The name box of a first step (the password comes on the next page).
    FirstStepName,
}

/// A field's box in points, from the page view's top-left. The web engine checks every number is
/// finite and inside 0..=100,000 before one is made, so `Eq` holds (no NaN ever reaches here).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Eq for PageRect {}

/// The offer's two groups, each newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offers {
    pub exact: Vec<LoginId>,
    pub siblings: Vec<LoginId>,
}

/// The saved sign-ins `page`'s field of `kind` is offered. Task 0: none.
pub fn offers(_page: &Site, _kind: FieldKind, _wide: bool, _kept: &[Kept]) -> Offers {
    Offers::default()
}
