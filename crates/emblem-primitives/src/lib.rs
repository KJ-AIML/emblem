//! `emblem-primitives` (L0): typed ids (`TabId`, `WindowId`, `SurfaceId`, `ReplyId`) and their
//! generator `IdGen`, `SiteUrl`, `ErrorCode` and `DisabledReason`, `Millis` and `Clock`, and
//! `World` (the profile a run uses) with its checked `WorldName`, and `SpaceId`, `ProfileId` and
//! `StoreKey` (which space, profile and WebKit data store a tab belongs to).
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, purity).
//! Pure crate: no IO, no wall clock, no threads, no tokio.

mod clock;
mod error;
mod ids;
mod spaces;
mod url;
mod world;

pub use clock::{Clock, Millis};
pub use error::{DisabledReason, ErrorCode};
pub use ids::{
    BookmarkId, DialogId, DownloadId, IdGen, PopupId, ReplyId, SurfaceId, TabId, WindowId,
};
pub use spaces::{ProfileId, ProfileIdError, SpaceId, StoreKey};
pub use url::{MAX_URL_BYTES, SiteUrl, UrlError};
pub use world::{World, WorldError, WorldName};
