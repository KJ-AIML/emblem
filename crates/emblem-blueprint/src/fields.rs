//! What the Settings page knows of each setting: its words, its place and the kind of control it
//! needs (ADR-001 F11, R6). The page is generated from `Settings::fields()` and `Flags::fields()`,
//! and `settings.set` validates a value against the same entry, so a setting cannot exist without
//! a switch, a picker, a stepper or a list editor.
//!
//! The entries are plain data. A test in `settings.rs` and one in `flags.rs` tie them to the
//! structs: every serialised key has exactly one entry and the other way round, and each entry's
//! kind fits the value its default serialises to. A field added without metadata fails them, and
//! the `commands-complete` gate says the same for a flag.

/// The prefix of a flag's key: the flag `easylist` is the field `flags.easylist` (the path of its
/// value in the serialised `Settings`), so a flag and a setting can never share a key.
pub const FLAG_PREFIX: &str = "flags.";

/// The headings of the Settings page, in the order it lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    /// How the window looks: the style, the Space's colour (the page's own row), its strength.
    Appearance,
    General,
    Tabs,
    Privacy,
    Search,
    /// The updater: the page shows its own lines (the running version, the state, Check now)
    /// above this section's fields.
    Updates,
    Advanced,
}

impl Section {
    /// Every section, in the page's order.
    pub const ALL: [Section; 7] = [
        Section::Appearance,
        Section::General,
        Section::Tabs,
        Section::Privacy,
        Section::Search,
        Section::Updates,
        Section::Advanced,
    ];

    /// The heading.
    pub fn title(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::General => "General",
            Section::Tabs => "Tabs",
            Section::Privacy => "Privacy",
            Section::Search => "Search",
            Section::Updates => "Updates",
            Section::Advanced => "Advanced",
        }
    }
}

/// The control a field needs, and what `settings.set` accepts for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// A switch: `true` or `false`.
    Bool,
    /// A picker: one of these `(value, label)` pairs; the value is what is stored.
    Choice(&'static [(&'static str, &'static str)]),
    /// A stepper over a time in milliseconds: a whole number from `min_ms` to `max_ms`, moved by
    /// `step_ms` a click.
    Duration {
        min_ms: u64,
        max_ms: u64,
        step_ms: u64,
    },
    /// A list of host names the person edits: at most `HOST_SET_MAX`.
    HostSet,
}

/// The most hosts one host set holds.
pub const HOST_SET_MAX: usize = 200;

/// Is the feature behind a field built?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// It works: the page shows a control and `settings.set` takes a value.
    Available,
    /// The feature is not built yet. The page shows the field dimmed, "Not available yet", with no
    /// control, and `settings.set` refuses it (`Unavailable`). Nothing is a setting before it is a
    /// feature (R6).
    NotYet,
}

/// One setting, as the Settings page and `settings.set` see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldMeta {
    /// The path of the value in the serialised `Settings`: the field's name (`shield`), or
    /// `flags.<name>` for a flag.
    pub key: &'static str,
    pub section: Section,
    /// The name the page shows.
    pub label: &'static str,
    /// One sentence under the label.
    pub help: &'static str,
    pub kind: FieldKind,
    pub status: Status,
    /// The setting is read once, at launch: a change is saved at once but takes effect after
    /// Emblem restarts (the script socket, R9). The page says so.
    pub needs_restart: bool,
    /// A line the page shows in the warning colour: what turning it on lets happen.
    pub warning: Option<&'static str>,
}

impl FieldMeta {
    /// An available field with no restart and no warning: the common case, so each entry names
    /// only what is particular to it (`..` is not usable in a `const`).
    pub const fn new(
        key: &'static str,
        section: Section,
        label: &'static str,
        help: &'static str,
        kind: FieldKind,
    ) -> FieldMeta {
        FieldMeta {
            key,
            section,
            label,
            help,
            kind,
            status: Status::Available,
            needs_restart: false,
            warning: None,
        }
    }

    /// The same field, for a feature that is not built yet.
    pub const fn not_yet(mut self) -> FieldMeta {
        self.status = Status::NotYet;
        self
    }

    /// The same field, read only at launch.
    pub const fn restart(mut self) -> FieldMeta {
        self.needs_restart = true;
        self
    }

    /// The same field, with a warning line.
    pub const fn warns(mut self, warning: &'static str) -> FieldMeta {
        self.warning = Some(warning);
        self
    }

    /// Is this field a flag (its key starts with `FLAG_PREFIX`)?
    pub fn is_flag(&self) -> bool {
        self.key.starts_with(FLAG_PREFIX)
    }
}

/// A time for a person: "15 minutes", "1 hour", "1 hour 30 minutes", "45 seconds". Falls back to
/// milliseconds for a time that is not a whole number of seconds. Used by the page and by the
/// words `settings.set` refuses a value with.
pub fn duration_text(ms: u64) -> String {
    const SECOND: u64 = 1_000;
    const MINUTE: u64 = 60 * SECOND;
    const HOUR: u64 = 60 * MINUTE;
    let unit = |n: u64, name: &str| format!("{n} {name}{}", if n == 1 { "" } else { "s" });
    if ms != 0 && ms.is_multiple_of(HOUR) {
        unit(ms / HOUR, "hour")
    } else if ms >= HOUR && ms.is_multiple_of(MINUTE) {
        format!(
            "{} {}",
            unit(ms / HOUR, "hour"),
            unit(ms % HOUR / MINUTE, "minute")
        )
    } else if ms != 0 && ms.is_multiple_of(MINUTE) {
        unit(ms / MINUTE, "minute")
    } else if ms.is_multiple_of(SECOND) {
        unit(ms / SECOND, "second")
    } else {
        format!("{ms} ms")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_a_person_says_them() {
        for (ms, text) in [
            (60_000, "1 minute"),
            (300_000, "5 minutes"),
            (900_000, "15 minutes"),
            (3_600_000, "1 hour"),
            (5_400_000, "1 hour 30 minutes"),
            (7_260_000, "2 hours 1 minute"),
            (86_400_000, "24 hours"),
            (45_000, "45 seconds"),
            (1_000, "1 second"),
            (0, "0 seconds"),
            (1_500, "1500 ms"),
        ] {
            assert_eq!(duration_text(ms), text, "{ms}");
        }
    }

    #[test]
    fn a_flag_is_known_by_its_prefix() {
        let flag = FieldMeta::new("flags.x", Section::General, "X", "Help.", FieldKind::Bool);
        let setting = FieldMeta::new("x", Section::General, "X", "Help.", FieldKind::Bool);
        assert!(flag.is_flag() && !setting.is_flag());
        assert_eq!(setting.status, Status::Available);
        assert_eq!(setting.not_yet().status, Status::NotYet);
        assert!(setting.restart().needs_restart);
        assert_eq!(setting.warns("Careful.").warning, Some("Careful."));
    }
}
