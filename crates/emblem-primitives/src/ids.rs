//! Typed ids and the generator that hands them out.
//!
//! An id is a plain `u64` in its own type, so a `TabId` can never be passed where a `WindowId`
//! is wanted. The field is public: the store and the script surface build ids from stored or
//! received numbers. `IdGen` is what makes new ones, and it never hands out 0.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

macro_rules! define_ids {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
            JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);
    )+};
}

define_ids! {
    /// One tab, for as long as the tab exists.
    TabId,
    /// One browser window.
    WindowId,
    /// One surface a command can come from or an overlay can live on.
    SurfaceId,
    /// Pairs a reply with the request that asked for it.
    ReplyId,
    /// One blocked pop-up on a tab's list (`popup.open` names it), for as long as it is listed.
    PopupId,
    /// One dialog waiting on a tab (`dialog.answer` names it): a page's `alert`, `confirm`,
    /// `prompt`, a sign-in or certificate question (the web engine makes these ids, below
    /// `DialogId::ENGINE_FIRST`), or the engine's own "open this app?" (`IdGen::next_dialog`,
    /// from `DialogId::ENGINE_FIRST` up), so the two never meet.
    DialogId,
    /// One download (`download.pause` names it). The web engine makes these ids, as it does a
    /// page's dialog ids, from the first one the app gives it at start (one past the largest the
    /// store has), so a download of this run never takes the id of a row kept from an earlier one.
    DownloadId,
    /// One bookmark or bookmark folder (`bookmark.move` names it). The bookmark tree makes these
    /// itself, from a counter it keeps and stores (`emblem_domain::BookmarkTree`), so an id never
    /// changes and is never given to another node.
    BookmarkId,
}

impl DialogId {
    /// The first id the engine hands out itself (`IdGen::next_dialog`). The web engine numbers
    /// the page's dialogs from 1 and stays below this (2^40: more than a million a second for a
    /// decade). Small enough to be exact in a JSON number.
    pub const ENGINE_FIRST: u64 = 1 << 40;
}

/// Hands out ids. It keeps one counter per id type, and every counter starts at 1 (the dialog
/// counter at `DialogId::ENGINE_FIRST`), so ids of one type are strictly increasing and 0 is
/// never issued.
#[derive(Debug, Clone)]
pub struct IdGen {
    tab: u64,
    window: u64,
    surface: u64,
    reply: u64,
    popup: u64,
    dialog: u64,
}

/// Returns the counter's value and moves it on. At `u64::MAX` it stops moving instead of
/// wrapping to 0, which would break "never 0"; 2^64 ids cannot be issued in practice.
fn bump(counter: &mut u64) -> u64 {
    let id = *counter;
    *counter = id.saturating_add(1);
    id
}

impl IdGen {
    /// A generator whose first id of each type is 1.
    pub fn new() -> Self {
        Self {
            tab: 1,
            window: 1,
            surface: 1,
            reply: 1,
            popup: 1,
            dialog: DialogId::ENGINE_FIRST,
        }
    }

    pub fn next_tab(&mut self) -> TabId {
        TabId(bump(&mut self.tab))
    }

    pub fn next_window(&mut self) -> WindowId {
        WindowId(bump(&mut self.window))
    }

    pub fn next_surface(&mut self) -> SurfaceId {
        SurfaceId(bump(&mut self.surface))
    }

    pub fn next_reply(&mut self) -> ReplyId {
        ReplyId(bump(&mut self.reply))
    }

    pub fn next_popup(&mut self) -> PopupId {
        PopupId(bump(&mut self.popup))
    }

    /// A dialog id of the engine's own (from `DialogId::ENGINE_FIRST`).
    pub fn next_dialog(&mut self) -> DialogId {
        DialogId(bump(&mut self.dialog))
    }
}

impl Default for IdGen {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_monotonic() {
        let mut g = IdGen::new();
        let (a, b, c) = (g.next_tab(), g.next_tab(), g.next_tab());
        assert_eq!((a, b, c), (TabId(1), TabId(2), TabId(3)));
        assert!(a < b && b < c);
    }

    #[test]
    fn each_id_type_has_its_own_counter() {
        let mut g = IdGen::new();
        g.next_tab();
        g.next_tab();
        assert_eq!(g.next_window(), WindowId(1));
        assert_eq!(g.next_surface(), SurfaceId(1));
        assert_eq!(g.next_reply(), ReplyId(1));
        assert_eq!(g.next_window(), WindowId(2));
        assert_eq!(g.next_tab(), TabId(3));
    }

    #[test]
    fn engine_dialog_ids_start_above_the_web_engines() {
        let mut g = IdGen::new();
        assert_eq!(g.next_dialog(), DialogId(DialogId::ENGINE_FIRST));
        assert_eq!(g.next_dialog(), DialogId(DialogId::ENGINE_FIRST + 1));
    }

    #[test]
    fn default_generator_also_starts_at_one() {
        assert_eq!(IdGen::default().next_tab(), TabId(1));
    }

    #[test]
    fn ids_are_bare_numbers_in_serde_and_schema() {
        use serde::Deserialize;
        use serde::de::IntoDeserializer;
        use serde::de::value::Error;

        let tab = TabId::deserialize(IntoDeserializer::<Error>::into_deserializer(7_u64)).unwrap();
        assert_eq!(tab, TabId(7));
        let schema = schemars::schema_for!(TabId);
        assert_eq!(schema.get("type").and_then(|t| t.as_str()), Some("integer"));
    }
}
