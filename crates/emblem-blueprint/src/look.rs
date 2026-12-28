//! How the window is drawn (Settings > Appearance): the style and the strength of the Space's
//! colour in it. Plain data; the colours themselves are the app's (`ui::theme`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The style of the window's chrome (`window_style`). `Classic` is the default: the look Emblem has
/// had, unchanged. The other two change light, depth and colour only: nothing moves or goes away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WindowStyle {
    /// Flat.
    #[default]
    Classic,
    /// The page and the selected tab are raised by soft light and shadow.
    Soft,
    /// `Soft`, and the Space's colour shines down the sidebar from its top.
    Space,
}

impl WindowStyle {
    /// Every style, in the order the page lists them.
    pub const ALL: [WindowStyle; 3] = [WindowStyle::Classic, WindowStyle::Soft, WindowStyle::Space];

    /// The value `settings.set window_style` takes for this style (the serde name).
    pub const fn value(self) -> &'static str {
        match self {
            WindowStyle::Classic => "classic",
            WindowStyle::Soft => "soft",
            WindowStyle::Space => "space",
        }
    }

    /// The name under its picture.
    pub const fn label(self) -> &'static str {
        match self {
            WindowStyle::Classic => "Classic",
            WindowStyle::Soft => "Soft",
            WindowStyle::Space => "Space Light",
        }
    }
}

/// How much of the Space's colour `WindowStyle::Space` shows (`tint_strength`). The other styles do
/// not read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TintStrength {
    Subtle,
    #[default]
    Medium,
    Strong,
}

impl TintStrength {
    /// Every strength, weakest first.
    pub const ALL: [TintStrength; 3] = [
        TintStrength::Subtle,
        TintStrength::Medium,
        TintStrength::Strong,
    ];

    /// The value `settings.set tint_strength` takes for this strength (the serde name).
    pub const fn value(self) -> &'static str {
        match self {
            TintStrength::Subtle => "subtle",
            TintStrength::Medium => "medium",
            TintStrength::Strong => "strong",
        }
    }

    /// The name on its button.
    pub const fn label(self) -> &'static str {
        match self {
            TintStrength::Subtle => "Subtle",
            TintStrength::Medium => "Medium",
            TintStrength::Strong => "Strong",
        }
    }
}
