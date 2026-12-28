//! Spaces: named sets of tabs inside a profile (P5).
//!
//! A space is metadata only: an id, a name, an icon and whether it shares the profile's sign-ins.
//! The tabs of the current space are `BrowserState::strip`; those of the others are parked
//! (`BrowserState::parked`). `Spaces` is the profile's list and which space is current. It is
//! built only by `Spaces::default` and `Spaces::from_parts`, which repair what a file got wrong,
//! so the list is never empty, always has `SpaceId::FIRST` (the home space) and always has its
//! current space in it. It also keeps a high-water mark of ids (`next_space_id`), so a deleted space's
//! id is not given to a new one.

use emblem_blueprint::NewTabSites;
use emblem_primitives::SpaceId;
use serde::{Deserialize, Deserializer, Serialize};

/// The icons a new space can take, in the order a new space takes the first that is not in use.
/// Emoji, because GPUI draws no symbols of its own. The first is the home space's. A symbol that
/// is a text glyph unless asked otherwise (`✈`, `❤`, `🛠`, `🏖`, `🏋`) carries U+FE0F, which asks
/// for the emoji: without it the glyph may come out as a flat black outline.
pub const SPACE_ICONS: [&str; 24] = [
    "🏠",
    "💼",
    "🏢",
    "💻",
    "🧪",
    "🛠\u{FE0F}",
    "✨",
    "🧠",
    "💡",
    "🎮",
    "🏖\u{FE0F}",
    "☕",
    "🎵",
    "🎬",
    "🎨",
    "📷",
    "📚",
    "🎓",
    "🛒",
    "✈\u{FE0F}",
    "🏋\u{FE0F}",
    "🌿",
    "❤\u{FE0F}",
    "🚀",
];

/// The names of the eight accent colours a space can be tinted with, by index (`Space::accent`).
/// Index 0 is the neutral look every space had before accents existed; the home space has it.
pub const SPACE_ACCENT_NAMES: [&str; 8] = [
    "Slate", "Maroon", "Orange", "Olive", "Green", "Teal", "Blue", "Violet",
];

/// The highest accent index: the last of `SPACE_ACCENT_NAMES`. A stored accent above it is clamped.
const MAX_ACCENT: u8 = 7;

/// The longest space or profile name, in characters.
pub const MAX_NAME_CHARS: usize = 40;

/// The most bytes an icon may take: room for a joined sequence such as a person at a laptop, not
/// for a family of four.
const MAX_ICON_BYTES: usize = 16;

/// The most pieces (emoji joined by U+200D) one icon may have. The byte cap is tighter (four pieces
/// of two bytes each with their joiners are 17 bytes); the rule states it anyway so it reads whole.
const MAX_ICON_PIECES: usize = 4;

/// What a space other than the first is called when its stored name is nothing.
const FALLBACK_NAME: &str = "Space";

/// The first space's name.
pub(crate) const HOME_NAME: &str = "Personal";

/// The Agent Space's name when Emblem makes it (ADR-010 decision 4, MCP 3d-ii). The person may
/// rename it afterwards; what makes it the Agent Space is `Space::agent`, not its name.
pub const AGENT_SPACE_NAME: &str = "Agent";

/// The Agent Space's icon when Emblem makes it.
pub const AGENT_SPACE_ICON: &str = "\u{1F916}";

/// One space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub id: SpaceId,
    /// What the person called it: `clean_name` holds for it.
    pub name: String,
    /// One emoji (`valid_icon` holds for it).
    pub icon: String,
    /// Does the space use the profile's cookies and sign-ins (`true`), or has it a store of its
    /// own that starts signed out of everything? A stored space with no such field shares.
    #[serde(default = "yes")]
    pub shares_sign_ins: bool,
    /// Which of the eight accent colours tints the space (`SPACE_ACCENT_NAMES`), 0 to 7. A stored
    /// space with no such field has 0 (the neutral look). It is read leniently (`lenient_accent`):
    /// no stored value fails the document it is in.
    #[serde(default, deserialize_with = "lenient_accent")]
    pub accent: u8,
    /// Is this the profile's Agent Space (ADR-010 decision 4, MCP 3d-ii)? The space an approved
    /// agent session works in by default. At most one space of a profile is, never the home space,
    /// and it never shares the profile's sign-ins, so its own store starts signed out of
    /// everything (`Spaces::from_parts` mends a file that says otherwise). A stored space with no
    /// such field is not; a space that is not is written without it, so a list with no Agent
    /// Space is written as before 3d-ii.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent: bool,
    /// The New Tab page's sites that are this space's own: what is pinned and what was dismissed.
    /// `None` until the person first changes them here, and then the space shows the shared ones
    /// (`Settings::new_tab`; `BrowserState::new_tab` decides). An own set that was emptied is
    /// `Some` of nothing and stays empty. A stored space with no such field has none, and one that
    /// has none is written without it. Read leniently (`lenient_sites`), as `accent` is.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_sites"
    )]
    pub new_tab: Option<NewTabSites>,
}

fn yes() -> bool {
    true
}

/// Reads a stored `accent` so that no value of it can fail the document (the list of spaces is one
/// document: a space the reader refuses takes every other space with it, and the person is left with
/// the default one). A JSON integer is clamped to 0..=7 (300 is 7, -1 is 0); anything else, a float
/// (`3.0`, and an integer too big for 64 bits, which JSON reads as one), a string, `null`, a boolean,
/// an array or an object, is 0, the neutral look. Written back as a plain 0 to 7.
fn lenient_accent<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(accent_of(&value))
}

/// `lenient_accent` for a value already read.
fn accent_of(value: &serde_json::Value) -> u8 {
    let serde_json::Value::Number(n) = value else {
        return 0;
    };
    let clamped = match (n.as_i64(), n.as_u64()) {
        (Some(i), _) => i.clamp(0, i64::from(MAX_ACCENT)),
        // Above i64::MAX: above the last colour.
        (None, Some(_)) => i64::from(MAX_ACCENT),
        // A float is no integer.
        (None, None) => 0,
    };
    u8::try_from(clamped).unwrap_or(0)
}

/// Reads a stored `new_tab` so that no value of it can fail the document (see `lenient_accent`): an
/// object is the space's own sites, cleaned and capped; anything else is no own set, so the space
/// shows the shared one.
fn lenient_sites<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<NewTabSites>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// Characters that draw nothing or change how the text around them is laid out: the one table,
/// `tabs::is_hidden_mark` (the format characters, Cf, among them the zero-width space, joiners,
/// direction marks, embedding, override and isolate controls, the byte-order mark and the soft
/// hyphen; and the line and paragraph separators). In a name they would make it look blank or
/// read the wrong way round, so a name keeps none of them (but for a joiner between two visible
/// characters, `without_format_marks`).
fn is_format_mark(c: char) -> bool {
    crate::tabs::is_hidden_mark(c)
}

/// The two joiners: the zero width non-joiner (U+200C, between letters of some scripts) and the zero
/// width joiner (U+200D, which makes one emoji of several).
fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}')
}

/// `raw` without its format marks (`is_format_mark`), except a joiner that holds two visible
/// characters together (`👩‍💻`, a Persian word): it draws nothing alone, and a name of only such
/// marks has nothing visible, but between two characters it is part of the text. A joiner at an
/// end, next to white space or next to another mark joins nothing and goes with the rest.
fn without_format_marks(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let visible = |c: Option<&char>| {
        c.is_some_and(|c| !c.is_whitespace() && !c.is_control() && !is_format_mark(*c))
    };
    chars
        .iter()
        .enumerate()
        .filter(|(at, c)| {
            !is_format_mark(**c)
                || (is_joiner(**c)
                    && visible(at.checked_sub(1).and_then(|before| chars.get(before)))
                    && visible(chars.get(*at + 1)))
        })
        .map(|(_, c)| *c)
        .collect()
}

/// `raw` as a space or profile name: the zero-width and direction characters taken out
/// (`without_format_marks`), then trimmed, 1 to 40 characters, no control character. `None` for
/// anything else (a name that is nothing but white space or such characters has nothing to show),
/// so a command can refuse it and say why; `repair_name` is what a stored name gets.
pub fn clean_name(raw: &str) -> Option<String> {
    let shown = without_format_marks(raw);
    let name = shown.trim();
    let fits = !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control);
    fits.then(|| name.to_owned())
}

/// `raw` with only what draws: control characters (tabs and line breaks among them) and the
/// invisible ones (`without_format_marks`: direction overrides and isolates, zero-width
/// characters) dropped. Not trimmed. The one rule for text that comes from elsewhere and is shown
/// as a label (a stored name, a menu row's page or bookmark title).
pub fn shown_text(raw: &str) -> String {
    without_format_marks(raw)
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

/// A stored name made fit for use: `shown_text`, trimmed, cut to 40 characters, and `fallback`
/// when nothing is left.
pub(crate) fn repair_name(raw: &str, fallback: &str) -> String {
    let kept = shown_text(raw);
    let name: String = kept.trim().chars().take(MAX_NAME_CHARS).collect();
    // A cut can leave a space at the end.
    let name = name.trim_end();
    if name.is_empty() {
        fallback.to_owned()
    } else {
        name.to_owned()
    }
}

/// Is `s` fit to be a space's icon? A small rule that stands in for "one grapheme cluster" without
/// a Unicode table:
///
/// - at most 16 bytes, and at least one piece;
/// - a *piece* is one scalar that is not ASCII, not white space, not a control or invisible
///   character, followed by at most one variation selector (U+FE0E, U+FE0F) or one skin tone
///   (U+1F3FB to U+1F3FF); or two regional indicators (a flag); or a keycap (a digit, `#` or `*`,
///   an optional U+FE0F, then U+20E3);
/// - one to four pieces, joined by U+200D, and nothing else.
///
/// So a plain ASCII letter or digit, a space, a line break, a word and two emoji side by side are
/// no icon, and an emoji, a symbol, a flag, a person with a skin tone and a person at a laptop
/// are. A letter that is not ASCII (`é`, `中`) is one scalar and is let through.
pub fn valid_icon(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_ICON_BYTES {
        return false;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut at = 0;
    let mut pieces = 0;
    loop {
        let Some(len) = chars.get(at..).and_then(piece_len) else {
            return false;
        };
        at += len;
        pieces += 1;
        if pieces > MAX_ICON_PIECES {
            return false;
        }
        match chars.get(at) {
            None => return true,
            Some('\u{200D}') => at += 1,
            Some(_) => return false,
        }
    }
}

fn is_selector(c: char) -> bool {
    matches!(c, '\u{FE0E}' | '\u{FE0F}')
}

fn is_skin_tone(c: char) -> bool {
    ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
}

fn is_regional_indicator(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

/// Zero-width and direction characters: nothing to see, so no icon.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'
    )
}

/// How many scalars the piece at the start of `chars` has (see `valid_icon`), or `None`.
fn piece_len(chars: &[char]) -> Option<usize> {
    let first = *chars.first()?;
    if is_regional_indicator(first) {
        return chars
            .get(1)
            .is_some_and(|c| is_regional_indicator(*c))
            .then_some(2);
    }
    if matches!(first, '0'..='9' | '#' | '*') {
        let selector = usize::from(chars.get(1) == Some(&'\u{FE0F}'));
        return (chars.get(1 + selector) == Some(&'\u{20E3}')).then_some(2 + selector);
    }
    let base_is_bad = first.is_ascii()
        || first.is_whitespace()
        || first.is_control()
        || is_invisible(first)
        || is_selector(first)
        || is_skin_tone(first)
        || first == '\u{20E3}';
    if base_is_bad {
        return None;
    }
    let tail = chars
        .get(1)
        .is_some_and(|c| is_selector(*c) || is_skin_tone(*c));
    Some(1 + usize::from(tail))
}

/// An icon as a key: the emoji selectors dropped, so a symbol with and without one is one icon.
fn icon_key(icon: &str) -> String {
    icon.chars().filter(|c| !is_selector(*c)).collect()
}

/// The first icon of the palette that none of `used` is.
fn first_free_icon(used: &[String]) -> Option<&'static str> {
    SPACE_ICONS
        .iter()
        .find(|icon| !used.contains(&icon_key(icon)))
        .copied()
}

/// The profile's spaces and which one is current.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spaces {
    /// Never empty; `SpaceId::FIRST` is in it; no id twice.
    list: Vec<Space>,
    /// The id of a space in `list`.
    current: SpaceId,
    /// The id the next space gets (`next_space_id`): above every id in `list`, and above the ids of
    /// the spaces that were deleted (the stored mark). Only grows.
    next: u64,
}

impl Default for Spaces {
    /// One space: `SpaceId::FIRST`, "Personal", 🏠, sharing the profile's sign-ins.
    fn default() -> Spaces {
        Spaces {
            list: vec![home()],
            current: SpaceId::FIRST,
            next: SpaceId::FIRST.get() + 1,
        }
    }
}

/// The first space of a profile.
fn home() -> Space {
    Space {
        id: SpaceId::FIRST,
        name: HOME_NAME.to_owned(),
        icon: SPACE_ICONS[0].to_owned(),
        shares_sign_ins: true,
        accent: 0,
        agent: false,
        new_tab: None,
    }
}

impl Spaces {
    /// The spaces of `list`, the current one `current`, as a stored file or a script may have left
    /// them. What is wrong is mended, nothing is refused:
    ///
    /// - a space whose id an earlier one has is dropped;
    /// - a name is repaired (`repair_name`: control characters dropped, trimmed, cut to 40
    ///   characters; "Personal" for the first space and "Space" for another when nothing is left);
    /// - an icon that is none (`valid_icon`) is replaced by the first palette icon no space has;
    /// - an accent above 7 becomes 7;
    /// - the New Tab sites of its own are cleaned and capped (`NewTabSites::sanitized`);
    /// - the Agent Space (`Space::agent`) never shares sign-ins, the home space is never one, and
    ///   only the first space that says it is one is (a later one keeps its own store and loses
    ///   the mark);
    /// - the first space is added, at the front, when the list has none (and the list is never
    ///   empty);
    /// - a `current` that is in no space becomes the first space.
    ///
    /// The order is the order given.
    pub fn from_parts(list: Vec<Space>, current: SpaceId) -> Spaces {
        let mut kept: Vec<Space> = Vec::with_capacity(list.len() + 1);
        for mut space in list {
            if kept.iter().any(|s| s.id == space.id) {
                continue;
            }
            let fallback = if space.id == SpaceId::FIRST {
                HOME_NAME
            } else {
                FALLBACK_NAME
            };
            space.name = repair_name(&space.name, fallback);
            space.accent = space.accent.min(MAX_ACCENT);
            space.new_tab = space.new_tab.map(NewTabSites::sanitized);
            if space.agent && (space.id == SpaceId::FIRST || kept.iter().any(|s| s.agent)) {
                space.agent = false;
            }
            if space.agent {
                space.shares_sign_ins = false;
            }
            kept.push(space);
        }
        if !kept.iter().any(|s| s.id == SpaceId::FIRST) {
            kept.insert(0, home());
        }
        // The icons that are fine are in use first, so a repaired one takes an icon nobody has.
        let mut used: Vec<String> = kept
            .iter()
            .filter(|s| valid_icon(&s.icon))
            .map(|s| icon_key(&s.icon))
            .collect();
        for space in &mut kept {
            if !valid_icon(&space.icon) {
                let icon = first_free_icon(&used).unwrap_or(SPACE_ICONS[0]);
                used.push(icon_key(icon));
                icon.clone_into(&mut space.icon);
            }
        }
        let current = if kept.iter().any(|s| s.id == current) {
            current
        } else {
            SpaceId::FIRST
        };
        let next = kept
            .iter()
            .map(|s| s.id.get())
            .fold(SpaceId::FIRST.get(), u64::max)
            .saturating_add(1);
        Spaces {
            list: kept,
            current,
            next,
        }
    }

    /// `self` with the high-water mark of space ids raised to at least `next` (never lowered): what a
    /// stored list's `next` is put back with, so an id that was used and deleted is not made again.
    /// A mark below what the list needs changes nothing.
    pub fn with_next(mut self, next: u64) -> Spaces {
        self.next = self.next.max(next);
        self
    }

    /// The id the next space gets: one above every id this profile has ever used that the list or its
    /// stored mark remembers, so the id of a deleted space (and with it the WebKit store named after
    /// it, `StoreKey::Space`) is never given to a new one. Only grows.
    pub fn next_space_id(&self) -> SpaceId {
        SpaceId::from_raw(self.next)
    }

    /// The spaces, in the order the person put them.
    pub fn list(&self) -> &[Space] {
        &self.list
    }

    /// The id of the current space.
    pub fn current(&self) -> SpaceId {
        self.current
    }

    /// The current space.
    pub fn current_space(&self) -> &Space {
        // `list` is never empty and holds `current` (what `from_parts` makes sure of).
        self.get(self.current).unwrap_or(&self.list[0])
    }

    /// The space with this id.
    pub fn get(&self, id: SpaceId) -> Option<&Space> {
        self.list.iter().find(|s| s.id == id)
    }

    /// Where the space with this id is in `list`.
    pub fn index_of(&self, id: SpaceId) -> Option<usize> {
        self.list.iter().position(|s| s.id == id)
    }

    /// The profile's Agent Space (ADR-010 decision 4), if it has one: there is at most one.
    pub fn agent_space(&self) -> Option<&Space> {
        self.list.iter().find(|s| s.agent)
    }

    /// The Agent Space Emblem makes for this profile when it has none (the first approved agent
    /// session, MCP 3d-ii): the next id, "Agent", 🤖, the next free accent, signed out of
    /// everything (a store of its own).
    pub fn new_agent_space(&self) -> Space {
        Space {
            id: self.next_space_id(),
            name: AGENT_SPACE_NAME.to_owned(),
            icon: AGENT_SPACE_ICON.to_owned(),
            shares_sign_ins: false,
            accent: self.next_accent(),
            agent: true,
            new_tab: None,
        }
    }

    /// Is there more than one space? (With one, the sidebar shows no switcher.)
    pub fn several(&self) -> bool {
        self.list.len() > 1
    }

    /// The icon a new space starts with: the first of the palette that no space has (with or
    /// without the emoji selector), and the first one again when they are all taken.
    pub fn next_icon(&self) -> &'static str {
        let used: Vec<String> = self.list.iter().map(|s| icon_key(&s.icon)).collect();
        first_free_icon(&used).unwrap_or(SPACE_ICONS[0])
    }

    /// The accent a new space starts with: the first of the eight that no space has, and 0 when they
    /// are all taken. The home space has 0, so the second space gets 1.
    pub fn next_accent(&self) -> u8 {
        (0..=MAX_ACCENT)
            .find(|accent| !self.list.iter().any(|s| s.accent == *accent))
            .unwrap_or(0)
    }

    /// The space after the current one in the list, wrapping from the last to the first (the
    /// current one itself when there is only one).
    pub fn next_id(&self) -> SpaceId {
        self.step(1)
    }

    /// The space before the current one in the list, wrapping from the first to the last.
    pub fn prev_id(&self) -> SpaceId {
        self.step(self.list.len().saturating_sub(1))
    }

    /// The id `by` places after the current space, wrapping round the list.
    fn step(&self, by: usize) -> SpaceId {
        let at = self.index_of(self.current).unwrap_or(0);
        let len = self.list.len().max(1);
        self.list
            .get((at + by) % len)
            .map_or(SpaceId::FIRST, |s| s.id)
    }

    /// Adds `space` at the end of the list, mended as `from_parts` mends a stored one (name, icon,
    /// accent).
    /// False, and nothing changes, when a space with its id is there already.
    pub(crate) fn add(&mut self, space: Space) -> bool {
        if self.get(space.id).is_some() {
            return false;
        }
        let mut list = std::mem::take(&mut self.list);
        list.push(space);
        // The rebuild counts the ids it has; the mark of the ones that are gone is kept.
        *self = Spaces::from_parts(list, self.current).with_next(self.next);
        true
    }

    /// Calls the space `name` (`clean_name` must accept it). False when there is no such space or
    /// the name is no name.
    pub(crate) fn rename(&mut self, id: SpaceId, name: &str) -> bool {
        let Some(name) = clean_name(name) else {
            return false;
        };
        match self.list.iter_mut().find(|s| s.id == id) {
            Some(space) => {
                space.name = name;
                true
            }
            None => false,
        }
    }

    /// Gives the space the icon `icon` (`valid_icon` must accept it). False when there is no such
    /// space or the icon is none.
    pub(crate) fn set_icon(&mut self, id: SpaceId, icon: &str) -> bool {
        if !valid_icon(icon) {
            return false;
        }
        match self.list.iter_mut().find(|s| s.id == id) {
            Some(space) => {
                icon.clone_into(&mut space.icon);
                true
            }
            None => false,
        }
    }

    /// Gives the space the accent colour `accent`, 0 to 7 (one above 7 becomes 7, as `from_parts`
    /// clamps a stored one). False when there is no such space.
    pub(crate) fn set_accent(&mut self, id: SpaceId, accent: u8) -> bool {
        match self.list.iter_mut().find(|s| s.id == id) {
            Some(space) => {
                space.accent = accent.min(MAX_ACCENT);
                true
            }
            None => false,
        }
    }

    /// Gives the space New Tab sites of its own (cleaned and capped); an empty set is one too. False
    /// when there is no such space.
    pub(crate) fn set_new_tab(&mut self, id: SpaceId, sites: NewTabSites) -> bool {
        match self.list.iter_mut().find(|s| s.id == id) {
            Some(space) => {
                space.new_tab = Some(sites.sanitized());
                true
            }
            None => false,
        }
    }

    /// Moves the space so it ends at index `to` of the list (past the end is the end). The first
    /// space may move: it is the home space by its id, not by its place. False when there is no
    /// such space.
    pub(crate) fn move_to(&mut self, id: SpaceId, to: usize) -> bool {
        let Some(from) = self.index_of(id) else {
            return false;
        };
        let space = self.list.remove(from);
        self.list.insert(to.min(self.list.len()), space);
        true
    }

    /// Takes the space out of the list. Never the first space, and never the current one (the
    /// caller enters another space first); false in both cases, and when there is no such space.
    pub(crate) fn remove(&mut self, id: SpaceId) -> bool {
        if id == SpaceId::FIRST || id == self.current {
            return false;
        }
        match self.index_of(id) {
            Some(at) => {
                self.list.remove(at);
                true
            }
            None => false,
        }
    }

    /// Makes the space the current one. False when there is no such space.
    pub(crate) fn set_current(&mut self, id: SpaceId) -> bool {
        if self.get(id).is_none() {
            return false;
        }
        self.current = id;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(id: u64, name: &str, icon: &str) -> Space {
        Space {
            id: SpaceId::from_raw(id),
            name: name.to_owned(),
            icon: icon.to_owned(),
            shares_sign_ins: true,
            accent: 0,
            agent: false,
            new_tab: None,
        }
    }

    fn with_accent(mut space: Space, accent: u8) -> Space {
        space.accent = accent;
        space
    }

    fn home() -> Space {
        space(1, "Personal", "🏠")
    }

    fn names(spaces: &Spaces) -> Vec<&str> {
        spaces.list().iter().map(|s| s.name.as_str()).collect()
    }

    fn ids(spaces: &Spaces) -> Vec<u64> {
        spaces.list().iter().map(|s| s.id.get()).collect()
    }

    #[test]
    fn the_palette_has_the_24_icons_and_each_is_a_valid_icon() {
        assert_eq!(SPACE_ICONS.len(), 24);
        for icon in SPACE_ICONS {
            assert!(valid_icon(icon), "{icon:?}");
            assert!(icon.len() <= 16, "{icon:?}");
        }
        let mut sorted = SPACE_ICONS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 24, "no icon twice");
        // The 24 of the plan, in its order: the variation selector that makes a symbol an emoji
        // (U+FE0F) is not part of which icon it is.
        let bare: String = SPACE_ICONS
            .iter()
            .map(|icon| icon.replace('\u{FE0F}', ""))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(
            bare,
            "🏠 💼 🏢 💻 🧪 🛠 ✨ 🧠 💡 🎮 🏖 ☕ 🎵 🎬 🎨 📷 📚 🎓 🛒 ✈ 🏋 🌿 ❤ 🚀"
        );
        assert_eq!(SPACE_ICONS[0], "🏠");
    }

    #[test]
    fn a_name_is_trimmed_and_one_to_forty_characters_without_control_characters() {
        assert_eq!(clean_name("Work").as_deref(), Some("Work"));
        assert_eq!(clean_name("  Work \t").as_deref(), Some("Work"));
        assert_eq!(clean_name("a  b").as_deref(), Some("a  b"));
        assert_eq!(clean_name(""), None);
        assert_eq!(clean_name("   \n "), None);
        assert_eq!(clean_name("a\nb"), None);
        assert_eq!(clean_name("a\u{7}"), None);
        assert_eq!(clean_name("a\u{0}b"), None);
        assert_eq!(
            clean_name(&"a".repeat(40)).as_deref(),
            Some("a".repeat(40).as_str())
        );
        assert_eq!(clean_name(&"a".repeat(41)), None);
        // Characters, not bytes: 40 two-byte characters fit.
        assert!(clean_name(&"\u{e9}".repeat(40)).is_some());
        assert_eq!(clean_name(&"\u{e9}".repeat(41)), None);
        // The 40 are counted after the trim.
        assert!(clean_name(&format!("  {}  ", "a".repeat(40))).is_some());
    }

    #[test]
    fn zero_width_and_direction_characters_never_make_a_name_look_blank_or_spoofed() {
        // The ranges of the brief, one by one.
        let invisible: Vec<char> = ('\u{200B}'..='\u{200F}')
            .chain('\u{202A}'..='\u{202E}')
            .chain('\u{2060}'..='\u{2064}')
            .chain('\u{2066}'..='\u{2069}')
            .chain(['\u{FEFF}', '\u{00AD}'])
            .collect();
        for c in &invisible {
            // Alone, or with white space around it, nothing is left to see: refused.
            assert_eq!(clean_name(&c.to_string()), None, "{c:?}");
            assert_eq!(clean_name(&format!(" {c} \t")), None, "{c:?}");
            // Inside a name it is taken out (a joiner between two letters is kept: below).
            if !is_joiner(*c) {
                assert_eq!(
                    clean_name(&format!("Wo{c}rk")).as_deref(),
                    Some("Work"),
                    "{c:?}"
                );
            }
        }
        // A joiner that holds two visible characters together is part of the text (one emoji made of
        // two, a word in a script that uses it) ...
        for kept in [
            "\u{1F469}\u{200D}\u{1F4BB} Dev",
            "\u{645}\u{6CC}\u{200C}\u{62E}\u{648}\u{627}\u{647}\u{645}",
        ] {
            assert_eq!(clean_name(kept).as_deref(), Some(kept), "{kept:?}");
        }
        // ... and one that joins nothing is taken out, with its neighbours' marks.
        for (raw, want) in [
            ("\u{200D}Dev", "Dev"),
            ("Dev\u{200D}", "Dev"),
            ("a \u{200D} b", "a  b"),
            ("a\u{200D} b", "a b"),
            ("a \u{200C}b", "a b"),
            ("a\u{200D}\u{200D}b", "ab"),
            ("a\u{200D}\u{200B}b", "ab"),
        ] {
            assert_eq!(clean_name(raw).as_deref(), Some(want), "{raw:?}");
        }
        // A name of nothing but them, in any number.
        let all: String = invisible.iter().collect();
        assert_eq!(clean_name(&all), None);
        // A right-to-left override at the front cannot turn the name round.
        assert_eq!(clean_name("\u{202E}krow").as_deref(), Some("krow"));
        // What is not in the list stays: a space inside a name, a non-ASCII letter, an emoji.
        assert_eq!(clean_name("a  b").as_deref(), Some("a  b"));
        assert_eq!(
            clean_name("\u{e9}t\u{e9}").as_deref(),
            Some("\u{e9}t\u{e9}")
        );
        assert_eq!(
            clean_name("\u{1F4BC} Work").as_deref(),
            Some("\u{1F4BC} Work")
        );
        // The 40 characters are counted after they are taken out.
        let padded = format!("\u{200B}{}\u{200B}", "a".repeat(40));
        assert_eq!(
            clean_name(&padded).as_deref(),
            Some("a".repeat(40).as_str())
        );
        assert_eq!(clean_name(&format!("{padded}a")), None);
        // A stored name is mended the same way.
        assert_eq!(repair_name("\u{200B}Wo\u{202E}rk", "Fallback"), "Work");
        assert_eq!(repair_name("\u{200B}\u{FEFF}", "Fallback"), "Fallback");
        assert_eq!(repair_name(" \u{00AD} ", "Fallback"), "Fallback");
    }

    #[test]
    fn an_icon_is_one_emoji_or_one_symbol() {
        for good in [
            "🏠",
            "❤",
            "❤\u{FE0F}",
            "✈\u{FE0E}",
            "👍🏽",
            "🇯🇵",
            "👩\u{200D}💻",
            "🏳\u{FE0F}\u{200D}🌈",
            "1\u{FE0F}\u{20E3}",
            "#\u{20E3}",
            "é",
            "中",
        ] {
            assert!(valid_icon(good), "{good:?}");
        }
        for bad in [
            "",
            "a",
            "Z",
            "7",
            "ab",
            "!",
            "#",
            "🏠🏠",
            "🏠a",
            "a🏠",
            " ",
            " 🏠",
            "🏠 ",
            "\n",
            "\u{7}",
            "\u{A0}",
            "\u{200B}",
            "\u{200D}",
            "🏠\u{200D}",
            "\u{200D}🏠",
            "\u{FE0F}",
            "🏠\u{FE0F}\u{FE0F}",
            "a\u{FE0F}",
            "\u{1F3FD}",
            "🇯",
            "🇯🇵🇯",
            "🏠\u{200D}🏠\u{200D}🏠\u{200D}🏠\u{200D}🏠",
            // One cluster, but 25 bytes: over the 16 bytes an icon may take.
            "👨\u{200D}👩\u{200D}👧\u{200D}👦",
        ] {
            assert!(!valid_icon(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_default_is_one_personal_space() {
        let spaces = Spaces::default();
        assert_eq!(spaces.list(), [home()]);
        assert_eq!(spaces.current(), SpaceId::FIRST);
        assert_eq!(spaces.current_space(), &home());
        assert!(!spaces.several());
    }

    #[test]
    fn from_parts_keeps_what_is_right_as_it_is() {
        let list = vec![space(3, "Work", "💼"), home(), space(7, "Fun", "🎮")];
        let spaces = Spaces::from_parts(list.clone(), SpaceId::from_raw(7));
        assert_eq!(spaces.list(), list);
        assert_eq!(spaces.current(), SpaceId::from_raw(7));
        assert_eq!(spaces.current_space().name, "Fun");
        assert!(spaces.several());
        assert_eq!(
            spaces.get(SpaceId::from_raw(3)).map(|s| &*s.name),
            Some("Work")
        );
        assert_eq!(spaces.get(SpaceId::from_raw(4)), None);
        assert_eq!(spaces.index_of(SpaceId::from_raw(3)), Some(0));
        assert_eq!(spaces.index_of(SpaceId::FIRST), Some(1));
        assert_eq!(spaces.index_of(SpaceId::from_raw(4)), None);
        // A space that does not share its sign-ins keeps saying so.
        let mut apart = space(2, "Apart", "🧪");
        apart.shares_sign_ins = false;
        let spaces = Spaces::from_parts(vec![home(), apart.clone()], SpaceId::FIRST);
        assert_eq!(spaces.get(SpaceId::from_raw(2)), Some(&apart));
    }

    #[test]
    fn from_parts_never_leaves_no_space_or_no_first_space() {
        let spaces = Spaces::from_parts(Vec::new(), SpaceId::from_raw(9));
        assert_eq!(spaces, Spaces::default());
        // The first space is put back, at the front, when a file lost it.
        let spaces = Spaces::from_parts(vec![space(2, "Work", "💼")], SpaceId::from_raw(2));
        assert_eq!(ids(&spaces), [1, 2]);
        assert_eq!(spaces.current(), SpaceId::from_raw(2));
        assert_eq!(spaces.list()[0], home());
        // Where the first space is, it stays.
        let spaces = Spaces::from_parts(vec![space(2, "Work", "💼"), home()], SpaceId::FIRST);
        assert_eq!(ids(&spaces), [2, 1]);
    }

    #[test]
    fn from_parts_makes_the_current_space_one_that_exists() {
        let spaces = Spaces::from_parts(vec![home(), space(2, "Work", "💼")], SpaceId::from_raw(9));
        assert_eq!(spaces.current(), SpaceId::FIRST);
        assert_eq!(spaces.current_space().id, SpaceId::FIRST);
    }

    #[test]
    fn from_parts_keeps_the_first_of_two_spaces_with_one_id() {
        let spaces = Spaces::from_parts(
            vec![
                home(),
                space(2, "Work", "💼"),
                space(2, "Other", "🎮"),
                space(1, "Again", "🏢"),
            ],
            SpaceId::FIRST,
        );
        assert_eq!(ids(&spaces), [1, 2]);
        assert_eq!(names(&spaces), ["Personal", "Work"]);
    }

    #[test]
    fn from_parts_cleans_names_and_icons() {
        let spaces = Spaces::from_parts(
            vec![
                space(1, "  Home\n ", "🏠"),
                space(2, "   ", "💼"),
                space(3, &"x".repeat(60), "💻"),
                space(4, "Bad\u{7}icon", "zz"),
                space(5, "", "🏠 "),
            ],
            SpaceId::FIRST,
        );
        let name = |i: usize| spaces.list()[i].name.clone();
        assert_eq!(name(0), "Home");
        // Nothing left of a name: the first space is "Personal", another is "Space".
        assert_eq!(name(1), "Space");
        assert_eq!(name(2), "x".repeat(40));
        assert_eq!(name(3), "Badicon");
        assert_eq!(name(4), "Space");
        assert!(spaces.list().iter().all(|s| clean_name(&s.name).is_some()));
        // An icon that is none is replaced by one the others do not use.
        assert!(spaces.list().iter().all(|s| valid_icon(&s.icon)));
        assert_eq!(spaces.list()[0].icon, "🏠");
        assert_eq!(spaces.list()[1].icon, "💼");
        assert_eq!(spaces.list()[3].icon, "🏢");
        assert_eq!(spaces.list()[4].icon, "🧪");
        let nameless_first = Spaces::from_parts(vec![space(1, "", "")], SpaceId::FIRST);
        assert_eq!(nameless_first.list()[0].name, "Personal");
        assert_eq!(nameless_first.list()[0].icon, "🏠");
    }

    /// A space for each palette icon except the one that, without its emoji selector, is `skip`.
    fn filled_but(skip: &str) -> Vec<Space> {
        SPACE_ICONS
            .iter()
            .filter(|icon| icon.replace('\u{FE0F}', "") != skip)
            .zip(1_u64..)
            .map(|(icon, id)| space(id, "S", icon))
            .collect()
    }

    #[test]
    fn the_next_icon_is_the_first_of_the_palette_that_is_not_in_use() {
        assert_eq!(Spaces::default().next_icon(), "💼");
        let two = Spaces::from_parts(vec![home(), space(2, "W", "💼")], SpaceId::FIRST);
        assert_eq!(two.next_icon(), "🏢");
        // A gap is filled first.
        let gap = Spaces::from_parts(vec![home(), space(2, "W", "🏢")], SpaceId::FIRST);
        assert_eq!(gap.next_icon(), "💼");
        // Only the last icon is free: it is the one.
        let nearly = Spaces::from_parts(filled_but("🚀"), SpaceId::FIRST);
        assert_eq!(nearly.next_icon(), "🚀");
        // An icon a script set counts as in use, with or without the emoji selector.
        let mut list = filled_but("❤");
        assert_eq!(
            Spaces::from_parts(list.clone(), SpaceId::FIRST).next_icon(),
            "❤\u{FE0F}"
        );
        list.push(space(99, "Heart", "❤"));
        let full = Spaces::from_parts(list, SpaceId::FIRST);
        // Every icon of the palette is in use now: it starts over at the first.
        assert_eq!(full.next_icon(), SPACE_ICONS[0]);
    }

    #[test]
    fn a_space_is_json_and_a_missing_sign_in_flag_means_shared() {
        let json = serde_json::to_string(&home()).unwrap();
        assert_eq!(
            json,
            r#"{"id":1,"name":"Personal","icon":"🏠","shares_sign_ins":true,"accent":0}"#
        );
        assert_eq!(serde_json::from_str::<Space>(&json).unwrap(), home());
        let old = r#"{"id":4,"name":"Work","icon":"💼"}"#;
        assert_eq!(
            serde_json::from_str::<Space>(old).unwrap(),
            space(4, "Work", "💼")
        );
        let apart = r#"{"id":4,"name":"Work","icon":"💼","shares_sign_ins":false}"#;
        assert!(
            !serde_json::from_str::<Space>(apart)
                .unwrap()
                .shares_sign_ins
        );
    }

    #[test]
    fn the_eight_accents_have_their_names_in_order() {
        assert_eq!(
            SPACE_ACCENT_NAMES,
            [
                "Slate", "Maroon", "Orange", "Olive", "Green", "Teal", "Blue", "Violet"
            ]
        );
        // The clamp's top is the last name's index.
        assert_eq!(usize::from(MAX_ACCENT) + 1, SPACE_ACCENT_NAMES.len());
    }

    #[test]
    fn a_stored_accent_above_seven_is_clamped_to_seven_and_the_rest_are_kept() {
        let list: Vec<Space> = [0_u8, 1, 4, 7, 8, 9, 200, 255]
            .iter()
            .zip(1_u64..)
            .map(|(accent, id)| with_accent(space(id, "S", "🏠"), *accent))
            .collect();
        let spaces = Spaces::from_parts(list, SpaceId::FIRST);
        let got: Vec<u8> = spaces.list().iter().map(|s| s.accent).collect();
        assert_eq!(got, [0, 1, 4, 7, 7, 7, 7, 7]);
        // `add` mends a new space the same way.
        let mut spaces = Spaces::default();
        assert!(spaces.add(with_accent(space(2, "Work", "💼"), 99)));
        assert_eq!(spaces.get(SpaceId::from_raw(2)).map(|s| s.accent), Some(7));
    }

    #[test]
    fn the_next_accent_is_the_first_that_no_space_has_and_zero_when_all_are_taken() {
        // The home space has 0: a second space takes 1.
        assert_eq!(Spaces::default().next_accent(), 1);
        let two = Spaces::from_parts(
            vec![home(), with_accent(space(2, "W", "💼"), 1)],
            SpaceId::FIRST,
        );
        assert_eq!(two.next_accent(), 2);
        // A gap is filled first.
        let gap = Spaces::from_parts(
            vec![home(), with_accent(space(2, "W", "💼"), 2)],
            SpaceId::FIRST,
        );
        assert_eq!(gap.next_accent(), 1);
        // 0 itself is free when nobody has it.
        let tinted = Spaces::from_parts(vec![with_accent(home(), 3)], SpaceId::FIRST);
        assert_eq!(tinted.next_accent(), 0);
        // Only the last is free: it is the one.
        let list: Vec<Space> = (0_u8..7)
            .zip(1_u64..)
            .map(|(accent, id)| with_accent(space(id, "S", "🏠"), accent))
            .collect();
        let nearly = Spaces::from_parts(list.clone(), SpaceId::FIRST);
        assert_eq!(nearly.next_accent(), 7);
        // All eight are in use: it starts over at 0.
        let mut list = list;
        list.push(with_accent(space(8, "S", "💼"), 7));
        let full = Spaces::from_parts(list, SpaceId::FIRST);
        assert_eq!(full.next_accent(), 0);
    }

    #[test]
    fn a_stored_accent_is_read_leniently_whatever_it_is() {
        let read = |accent: &str| -> u8 {
            let json = format!(
                r#"{{"id":4,"name":"Work","icon":"💼","shares_sign_ins":true,"accent":{accent}}}"#
            );
            serde_json::from_str::<Space>(&json)
                .unwrap_or_else(|e| panic!("`{accent}` failed the space: {e}"))
                .accent
        };
        // Integers: kept inside 0..=7, clamped outside it.
        for (given, want) in [
            ("0", 0),
            ("5", 5),
            ("7", 7),
            ("8", 7),
            ("300", 7),
            ("255", 7),
            ("256", 7),
            ("-1", 0),
            ("-300", 0),
            ("9223372036854775807", 7),
            ("18446744073709551615", 7),
            ("-9223372036854775808", 0),
        ] {
            assert_eq!(read(given), want, "{given}");
        }
        // Anything else is the neutral look: no float, string, null, boolean, array or object.
        for given in [
            "3.0",
            "5.5",
            "-0.0",
            "1e2",
            "\"x\"",
            "\"3\"",
            "null",
            "true",
            "[4]",
            "{\"a\":1}",
            "99999999999999999999999",
        ] {
            assert_eq!(read(given), 0, "{given}");
        }
        // Missing: as before.
        let missing = r#"{"id":4,"name":"Work","icon":"💼"}"#;
        assert_eq!(serde_json::from_str::<Space>(missing).unwrap().accent, 0);
        // And it never touches the space's other fields.
        let odd = r#"{"id":4,"name":"Work","icon":"💼","shares_sign_ins":false,"accent":300}"#;
        let space = serde_json::from_str::<Space>(odd).unwrap();
        assert_eq!(
            (space.name.as_str(), space.shares_sign_ins),
            ("Work", false)
        );
    }

    #[test]
    fn an_accent_is_json_and_a_stored_space_with_none_has_zero() {
        let teal = with_accent(space(4, "Work", "💼"), 5);
        let json = serde_json::to_string(&teal).unwrap();
        assert_eq!(
            json,
            r#"{"id":4,"name":"Work","icon":"💼","shares_sign_ins":true,"accent":5}"#
        );
        assert_eq!(serde_json::from_str::<Space>(&json).unwrap(), teal);
        // A file written before accents existed.
        let old = r#"{"id":4,"name":"Work","icon":"💼","shares_sign_ins":false}"#;
        assert_eq!(serde_json::from_str::<Space>(old).unwrap().accent, 0);
    }

    fn three() -> Spaces {
        Spaces::from_parts(
            vec![home(), space(2, "Work", "💼"), space(3, "Play", "🎮")],
            SpaceId::FIRST,
        )
    }

    #[test]
    fn a_space_is_added_at_the_end_and_never_twice() {
        let mut spaces = Spaces::default();
        assert!(spaces.add(space(2, "  Work  ", "💼")));
        assert_eq!(ids(&spaces), [1, 2]);
        assert_eq!(names(&spaces), ["Personal", "Work"], "its name is cleaned");
        assert_eq!(spaces.current(), SpaceId::FIRST, "adding does not enter");
        assert!(!spaces.add(space(2, "Other", "🎮")));
        assert_eq!(names(&spaces), ["Personal", "Work"]);
        // A bad icon is mended to the first free one, as a stored list is.
        assert!(spaces.add(space(3, "Odd", "abc")));
        assert_eq!(spaces.get(SpaceId::from_raw(3)).unwrap().icon, "🏢");
    }

    #[test]
    fn rename_and_set_icon_refuse_what_the_commands_refuse() {
        let mut spaces = three();
        let two = SpaceId::from_raw(2);
        assert!(spaces.rename(two, " Study "));
        assert_eq!(spaces.get(two).unwrap().name, "Study");
        assert!(!spaces.rename(two, "   "));
        assert!(!spaces.rename(two, "bad\nname"));
        assert!(!spaces.rename(SpaceId::from_raw(9), "Nope"));
        assert_eq!(spaces.get(two).unwrap().name, "Study");
        assert!(spaces.set_icon(two, "🚀"));
        assert_eq!(spaces.get(two).unwrap().icon, "🚀");
        assert!(!spaces.set_icon(two, "word"));
        assert!(!spaces.set_icon(SpaceId::from_raw(9), "🚀"));
        assert_eq!(spaces.get(two).unwrap().icon, "🚀");
    }

    #[test]
    fn a_space_moves_to_an_index_and_the_current_one_stays_current() {
        let mut spaces = three();
        let three_id = SpaceId::from_raw(3);
        assert!(spaces.set_current(three_id));
        assert!(spaces.move_to(three_id, 0));
        assert_eq!(ids(&spaces), [3, 1, 2]);
        assert_eq!(spaces.current(), three_id);
        // Past the end is the end; the first space may move too.
        assert!(spaces.move_to(three_id, 99));
        assert_eq!(ids(&spaces), [1, 2, 3]);
        assert!(spaces.move_to(SpaceId::FIRST, 1));
        assert_eq!(ids(&spaces), [2, 1, 3]);
        assert!(!spaces.move_to(SpaceId::from_raw(9), 0));
    }

    #[test]
    fn the_next_space_id_is_one_above_the_highest_ever_used_and_never_goes_back() {
        // From a list alone (a file written before the mark existed): one above the highest.
        let mut spaces = three();
        assert_eq!(spaces.next_space_id(), SpaceId::from_raw(4));
        assert_eq!(Spaces::default().next_space_id(), SpaceId::from_raw(2));
        // Deleting the highest does not give its id back.
        assert!(spaces.remove(SpaceId::from_raw(3)));
        assert_eq!(ids(&spaces), [1, 2]);
        assert_eq!(spaces.next_space_id(), SpaceId::from_raw(4));
        // Adding a space raises it past that space; deleting again does not lower it.
        assert!(spaces.add(space(4, "New", "🎮")));
        assert!(spaces.remove(SpaceId::from_raw(4)));
        assert_eq!(spaces.next_space_id(), SpaceId::from_raw(5));
        // A space added with an id far above the mark raises it.
        assert!(spaces.add(space(20, "Far", "🚀")));
        assert_eq!(spaces.next_space_id(), SpaceId::from_raw(21));
    }

    #[test]
    fn a_stored_mark_only_raises_the_next_space_id() {
        let spaces = three().with_next(10);
        assert_eq!(spaces.next_space_id(), SpaceId::from_raw(10));
        // Lower than the list needs, or than the mark already is: no change.
        assert_eq!(
            three().with_next(2).next_space_id(),
            SpaceId::from_raw(4),
            "the list has 3"
        );
        assert_eq!(spaces.with_next(5).next_space_id(), SpaceId::from_raw(10));
        assert_eq!(three().with_next(0).next_space_id(), SpaceId::from_raw(4));
        // A repair that rebuilds the list (an add) keeps the mark.
        let mut spaces = three().with_next(10);
        assert!(spaces.add(space(5, "Five", "🎮")));
        assert_eq!(spaces.next_space_id(), SpaceId::from_raw(10));
    }

    #[test]
    fn the_first_space_and_the_current_one_are_never_removed() {
        let mut spaces = three();
        let two = SpaceId::from_raw(2);
        assert!(!spaces.remove(SpaceId::FIRST));
        assert!(spaces.set_current(two));
        assert!(!spaces.remove(two), "the current one: enter another first");
        assert!(spaces.remove(SpaceId::from_raw(3)));
        assert_eq!(ids(&spaces), [1, 2]);
        assert!(!spaces.remove(SpaceId::from_raw(3)));
        assert!(!spaces.set_current(SpaceId::from_raw(3)));
        assert_eq!(spaces.current(), two);
    }

    #[test]
    fn next_and_prev_wrap_round_the_list() {
        let mut spaces = three();
        assert_eq!(spaces.next_id(), SpaceId::from_raw(2));
        assert_eq!(spaces.prev_id(), SpaceId::from_raw(3));
        assert!(spaces.set_current(SpaceId::from_raw(3)));
        assert_eq!(spaces.next_id(), SpaceId::FIRST);
        assert_eq!(spaces.prev_id(), SpaceId::from_raw(2));
        let one = Spaces::default();
        assert_eq!(
            (one.next_id(), one.prev_id()),
            (SpaceId::FIRST, SpaceId::FIRST)
        );
    }

    #[test]
    fn shown_text_and_tab_names_hide_the_same_characters() {
        use crate::tabs::{clean_tab_name, is_hidden_mark};
        // One rule (`tabs::is_hidden_mark`) for both: a menu row's title (`shown_text`) and a
        // tab's name (`clean_tab_name`) drop exactly the same characters.
        let hidden: Vec<char> = ('\u{202A}'..='\u{202E}')
            .chain('\u{2066}'..='\u{2069}')
            .chain(['\u{200E}', '\u{200F}'])
            .chain('\u{200B}'..='\u{200D}')
            .chain(['\u{2060}', '\u{FEFF}', '\u{2028}', '\u{2029}', '\u{061C}'])
            .collect();
        for c in hidden {
            assert!(is_hidden_mark(c), "{:04X}", u32::from(c));
            // Alone, and next to white space, both drop it (a joiner between two visible
            // characters is the one place `shown_text` keeps one: it is part of the text).
            assert_eq!(shown_text(&c.to_string()), "", "{:04X}", u32::from(c));
            assert_eq!(clean_tab_name(&c.to_string()), None, "{:04X}", u32::from(c));
            let raw = format!("a{c} b");
            assert_eq!(shown_text(&raw), "a b", "{:04X}", u32::from(c));
            assert_eq!(
                clean_tab_name(&raw).as_deref(),
                Some("a b"),
                "{:04X}",
                u32::from(c)
            );
        }
        // What draws stays in both: letters, emoji, Thai, Arabic, combining marks.
        for kept in [
            "Work",
            "\u{1F4BC}",
            "\u{2764}\u{FE0F}",
            "\u{0E07}\u{0E32}\u{0E19}",
            "\u{0E01}\u{0E34}\u{0E48}",
            "\u{0645}\u{0631}\u{062D}\u{0628}\u{0627}",
            "e\u{0301}",
            "\u{0628}\u{064E}",
        ] {
            assert_eq!(shown_text(kept), kept, "{kept:?}");
            assert_eq!(clean_tab_name(kept).as_deref(), Some(kept), "{kept:?}");
            for c in kept.chars() {
                assert!(!is_hidden_mark(c), "{:04X}", u32::from(c));
            }
        }
    }

    fn agent(id: u64, shares: bool) -> Space {
        Space {
            agent: true,
            shares_sign_ins: shares,
            ..space(id, "Agent", AGENT_SPACE_ICON)
        }
    }

    /// MCP 3d-ii: the `agent` field reads as false from a document written before it, is written
    /// only when it is true (a list with no Agent Space is written as before), and round-trips.
    #[test]
    fn the_agent_mark_is_serde_defaulted_and_written_only_when_set() {
        let old = r#"{"id":4,"name":"Work","icon":"💼","shares_sign_ins":false,"accent":2}"#;
        let read = serde_json::from_str::<Space>(old).unwrap();
        assert!(!read.agent);
        assert_eq!(
            serde_json::to_string(&read).unwrap(),
            old,
            "written as before"
        );
        let marked = agent(5, false);
        let json = serde_json::to_string(&marked).unwrap();
        assert!(json.ends_with(r#","agent":true}"#), "{json}");
        assert_eq!(serde_json::from_str::<Space>(&json).unwrap(), marked);
        assert!(valid_icon(AGENT_SPACE_ICON));
    }

    /// MCP 3d-ii: a profile has at most one Agent Space, never the home space, and it never shares
    /// sign-ins, whatever a file or an added space says.
    #[test]
    fn one_agent_space_per_profile_and_it_never_shares_sign_ins() {
        let spaces = Spaces::from_parts(
            vec![
                Space {
                    agent: true,
                    ..home()
                },
                agent(2, true),
                agent(3, false),
            ],
            SpaceId::FIRST,
        );
        let marked: Vec<u64> = spaces
            .list()
            .iter()
            .filter(|s| s.agent)
            .map(|s| s.id.get())
            .collect();
        assert_eq!(marked, [2], "the first one that is not home");
        let it = spaces.agent_space().unwrap();
        assert!(!it.shares_sign_ins, "mended to a store of its own");
        assert!(spaces.get(SpaceId::FIRST).unwrap().shares_sign_ins);
        // The later one keeps its own store and loses the mark.
        let third = spaces.get(SpaceId::from_raw(3)).unwrap();
        assert!(!third.agent && !third.shares_sign_ins);
        // Adding a second one keeps one.
        let mut spaces = spaces;
        assert!(spaces.add(agent(9, false)));
        assert_eq!(spaces.list().iter().filter(|s| s.agent).count(), 1);
        assert_eq!(spaces.agent_space().map(|s| s.id.get()), Some(2));
        // No Agent Space: none, and the one Emblem would make.
        let plain = three();
        assert!(plain.agent_space().is_none());
        let made = plain.new_agent_space();
        assert_eq!(
            (made.id.get(), made.name.as_str(), made.icon.as_str()),
            (4, "Agent", AGENT_SPACE_ICON)
        );
        assert!(made.agent && !made.shares_sign_ins);
        assert_eq!(made.accent, plain.next_accent());
        let mut plain = plain;
        assert!(plain.add(made.clone()));
        assert_eq!(plain.agent_space(), Some(&made));
        // Deleted: none, and the next one gets a new id (its old store is never reused).
        assert!(plain.remove(made.id));
        assert!(plain.agent_space().is_none());
        assert_eq!(plain.new_agent_space().id.get(), 5);
    }

    fn sites(host: &str) -> NewTabSites {
        NewTabSites {
            pinned_shortcuts: vec![emblem_blueprint::NewTabShortcut {
                label: host.to_owned(),
                url: format!("https://{host}/"),
            }],
            ..NewTabSites::default()
        }
    }

    /// A space with no New Tab sites of its own is written as before they existed, an own set comes
    /// back as it was, and an emptied one is still an own set.
    #[test]
    fn a_spaces_own_new_tab_sites_are_stored_and_an_emptied_set_is_not_lost() {
        let plain = serde_json::to_string(&home()).unwrap();
        assert!(!plain.contains("new_tab"), "{plain}");
        assert_eq!(serde_json::from_str::<Space>(&plain).unwrap().new_tab, None);
        for own in [sites("own.example"), NewTabSites::default()] {
            let mut space = home();
            space.new_tab = Some(own);
            let json = serde_json::to_string(&space).unwrap();
            assert_eq!(serde_json::from_str::<Space>(&json).unwrap(), space);
        }
    }

    /// The list of spaces is one document: no value of the field may fail it.
    #[test]
    fn a_stored_new_tab_that_is_none_costs_nothing_else() {
        for bad in ["null", "3", "[]", r#""x""#, "true"] {
            let json = format!(r#"{{"id":4,"name":"Work","icon":"💼","new_tab":{bad}}}"#);
            assert_eq!(
                serde_json::from_str::<Space>(&json).unwrap(),
                space(4, "Work", "💼"),
                "{bad}"
            );
        }
    }

    #[test]
    fn from_parts_and_set_new_tab_clean_the_sites() {
        let mut dirty = sites("ok.example");
        dirty
            .pinned_shortcuts
            .push(emblem_blueprint::NewTabShortcut {
                label: "bad".to_owned(),
                url: "javascript:alert(1)".to_owned(),
            });
        let mut stored = home();
        stored.new_tab = Some(dirty.clone());
        let mut spaces = Spaces::from_parts(vec![stored], SpaceId::FIRST);
        assert_eq!(spaces.current_space().new_tab, Some(sites("ok.example")));
        assert!(spaces.add(space(2, "Work", "💼")));
        assert!(spaces.set_new_tab(SpaceId::from_raw(2), dirty.clone()));
        let two = spaces.get(SpaceId::from_raw(2)).unwrap();
        assert_eq!(two.new_tab, Some(sites("ok.example")));
        let before = spaces.clone();
        assert!(!spaces.set_new_tab(SpaceId::from_raw(9), dirty));
        assert_eq!(spaces, before);
    }
}
