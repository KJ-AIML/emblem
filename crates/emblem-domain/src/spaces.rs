//! Spaces: named sets of tabs inside a profile (P5).
//!
//! A space is metadata only: an id, a name, an icon and whether it shares the profile's sign-ins.
//! The tabs of the current space are `BrowserState::strip`; those of the others are parked
//! (`BrowserState::parked`). `Spaces` is the profile's list and which space is current. It is
//! built only by `Spaces::default` and `Spaces::from_parts`, which repair what a file got wrong,
//! so the list is never empty, always has `SpaceId::FIRST` (the home space) and always has its
//! current space in it.

use emblem_primitives::SpaceId;
use serde::{Deserialize, Serialize};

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
}

fn yes() -> bool {
    true
}

/// `raw` as a space or profile name: trimmed, 1 to 40 characters, no control character. `None` for
/// anything else, so a command can refuse it and say why; `repair_name` is what a stored name gets.
pub fn clean_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    let fits = !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control);
    fits.then(|| name.to_owned())
}

/// A stored name made fit for use: control characters dropped, trimmed, cut to 40 characters, and
/// `fallback` when nothing is left.
pub(crate) fn repair_name(raw: &str, fallback: &str) -> String {
    let kept: String = raw.chars().filter(|c| !c.is_control()).collect();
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
}

impl Default for Spaces {
    /// One space: `SpaceId::FIRST`, "Personal", 🏠, sharing the profile's sign-ins.
    fn default() -> Spaces {
        Spaces {
            list: vec![home()],
            current: SpaceId::FIRST,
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
        Spaces {
            list: kept,
            current,
        }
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
        }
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
            r#"{"id":1,"name":"Personal","icon":"🏠","shares_sign_ins":true}"#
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
}
