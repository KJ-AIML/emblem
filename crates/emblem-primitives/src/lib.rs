//! `emblem-primitives` (L0): typed ids (`TabId`, `WindowId`, `SurfaceId`, `ReplyId`) and their
//! generator `IdGen`, `SiteUrl`, `ErrorCode` and `DisabledReason`, `Millis` and `Clock`, and
//! `World` (the profile a run uses) with its checked `WorldName`, and `SpaceId`, `ProfileId` and
//! `StoreKey` (which space, profile and WebKit data store a tab belongs to), and the vault's
//! `Secret`, `Username`, `LoginId`, `HoldId`, `PadId` and `SecretRef` (P4).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, purity).
//! Pure crate: no IO, no wall clock, no threads, no tokio.

mod clock;
mod error;
mod ids;
pub mod redact;
mod secret;
mod spaces;
mod url;
mod world;

pub use clock::{Clock, Millis};
pub use error::{DisabledReason, ErrorCode};
pub use ids::{
    BookmarkId, DialogId, DownloadId, IdGen, PopupId, ReplyId, SurfaceId, TabId, WindowId,
};
pub use secret::{HoldId, LoginId, MAX_USERNAME_BYTES, PadId, Secret, SecretRef, Username};
pub use spaces::{ProfileId, ProfileIdError, SpaceId, StoreKey};
pub use url::{MAX_ORIGIN_HOST_BYTES, MAX_URL_BYTES, SiteUrl, UrlError, WebOrigin};
pub use world::{World, WorldError, WorldName};
