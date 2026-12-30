//! The window's icons (P6 + P7 S4): the outline SVGs embedded in the binary and drawn by GPUI's
//! `svg()` element, tinted by the text colour.
//!
//! The files are under `apps/emblem/assets/icons/`: a 16 pt grid, a 1.5 pt stroke, round caps and
//! joins, `currentColor` for the stroke (only the shape's alpha is used; GPUI paints it in the
//! colour `icon` is given). They are drawn for Emblem, not copied from an icon set. `Assets` is the
//! `AssetSource` the application is created with (`main.rs`): a path outside the set loads as
//! nothing, so GPUI draws no icon rather than reading a file off the disk.

use std::borrow::Cow;

use gpui::{AssetSource, Hsla, IntoElement, Pixels, SharedString, Styled as _, svg};

/// One of the window's icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Sidebar,
    Back,
    Forward,
    Reload,
    /// The toolbar's stop button, drawn once the engine has a `tab.stop` (`toolbar.rs` names it in
    /// its reload slot; no button reaches it today). The compiler sees it used, so it needs no `allow`.
    Stop,
    Plus,
    Close,
    ChevronDown,
    Download,
    Search,
    Lock,
    Folder,
    Globe,
    Settings,
    /// A split pair taken apart: two panes with a gap (the sidebar's pair row, split view #28).
    Unsplit,
    /// Left and right trade places (the toolbar's Swap Pages while a split is on screen, #28).
    Swap,
    /// Flip split view between side-by-side and stacked (the toolbar's Rotate Split, #28).
    RotateSplit,
    /// A page asks for the camera (the asking pill, `ask_bar`).
    Camera,
    /// A page captures the screen or a window (`capture`).
    Screen,
    /// A page asks for the microphone.
    Microphone,
    /// A warning: a connection that is not private.
    Alert,
    /// The card that edits a bookmark (the asking pill, issue #7).
    Bookmark,
    /// A tab that plays sound; a press mutes it (`tab_row::speaker`, #6).
    Speaker,
    /// A muted tab.
    SpeakerOff,
}

impl Icon {
    /// Every icon, in the order of the enum.
    pub const ALL: [Icon; 24] = [
        Icon::Sidebar,
        Icon::Back,
        Icon::Forward,
        Icon::Reload,
        Icon::Stop,
        Icon::Plus,
        Icon::Close,
        Icon::ChevronDown,
        Icon::Download,
        Icon::Search,
        Icon::Lock,
        Icon::Folder,
        Icon::Globe,
        Icon::Settings,
        Icon::Unsplit,
        Icon::Swap,
        Icon::RotateSplit,
        Icon::Camera,
        Icon::Screen,
        Icon::Microphone,
        Icon::Alert,
        Icon::Bookmark,
        Icon::Speaker,
        Icon::SpeakerOff,
    ];

    /// The asset path GPUI loads the icon by (`Assets::load`).
    pub const fn path(self) -> &'static str {
        match self {
            Icon::Sidebar => "icons/sidebar.svg",
            Icon::Back => "icons/back.svg",
            Icon::Forward => "icons/forward.svg",
            Icon::Reload => "icons/reload.svg",
            Icon::Stop => "icons/stop.svg",
            Icon::Plus => "icons/plus.svg",
            Icon::Close => "icons/close.svg",
            Icon::ChevronDown => "icons/chevron-down.svg",
            Icon::Download => "icons/download.svg",
            Icon::Search => "icons/search.svg",
            Icon::Lock => "icons/lock.svg",
            Icon::Folder => "icons/folder.svg",
            Icon::Globe => "icons/globe.svg",
            Icon::Settings => "icons/settings.svg",
            Icon::Unsplit => "icons/unsplit.svg",
            Icon::Swap => "icons/swap.svg",
            Icon::RotateSplit => "icons/rotate_split.svg",
            Icon::Camera => "icons/camera.svg",
            Icon::Screen => "icons/screen.svg",
            Icon::Microphone => "icons/microphone.svg",
            Icon::Alert => "icons/alert.svg",
            Icon::Bookmark => "icons/bookmark.svg",
            Icon::Speaker => "icons/speaker.svg",
            Icon::SpeakerOff => "icons/speaker-off.svg",
        }
    }

    /// The SVG source, embedded in the binary.
    pub const fn svg(self) -> &'static [u8] {
        match self {
            Icon::Sidebar => include_bytes!("../../assets/icons/sidebar.svg"),
            Icon::Back => include_bytes!("../../assets/icons/back.svg"),
            Icon::Forward => include_bytes!("../../assets/icons/forward.svg"),
            Icon::Reload => include_bytes!("../../assets/icons/reload.svg"),
            Icon::Stop => include_bytes!("../../assets/icons/stop.svg"),
            Icon::Plus => include_bytes!("../../assets/icons/plus.svg"),
            Icon::Close => include_bytes!("../../assets/icons/close.svg"),
            Icon::ChevronDown => include_bytes!("../../assets/icons/chevron-down.svg"),
            Icon::Download => include_bytes!("../../assets/icons/download.svg"),
            Icon::Search => include_bytes!("../../assets/icons/search.svg"),
            Icon::Lock => include_bytes!("../../assets/icons/lock.svg"),
            Icon::Folder => include_bytes!("../../assets/icons/folder.svg"),
            Icon::Globe => include_bytes!("../../assets/icons/globe.svg"),
            Icon::Settings => include_bytes!("../../assets/icons/settings.svg"),
            Icon::Unsplit => include_bytes!("../../assets/icons/unsplit.svg"),
            Icon::Swap => include_bytes!("../../assets/icons/swap.svg"),
            Icon::RotateSplit => include_bytes!("../../assets/icons/rotate_split.svg"),
            Icon::Camera => include_bytes!("../../assets/icons/camera.svg"),
            Icon::Screen => include_bytes!("../../assets/icons/screen.svg"),
            Icon::Microphone => include_bytes!("../../assets/icons/microphone.svg"),
            Icon::Alert => include_bytes!("../../assets/icons/alert.svg"),
            Icon::Bookmark => include_bytes!("../../assets/icons/bookmark.svg"),
            Icon::Speaker => include_bytes!("../../assets/icons/speaker.svg"),
            Icon::SpeakerOff => include_bytes!("../../assets/icons/speaker-off.svg"),
        }
    }

    /// The icon whose asset path is `path`; `None` for any other path.
    pub fn from_path(path: &str) -> Option<Icon> {
        Icon::ALL.into_iter().find(|icon| icon.path() == path)
    }
}

/// An icon as a GPUI element: a square `size` wide, drawn in `colour` (the SVG's alpha is the
/// shape, so the tint is the element's text colour). It does not shrink in a flex row.
pub fn icon(i: Icon, size: Pixels, colour: Hsla) -> impl IntoElement {
    svg()
        .path(i.path())
        .size(size)
        .flex_none()
        .text_color(colour)
}

/// The application's asset source (`gpui::Application::with_assets`): the icons above, by path.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(Icon::from_path(path).map(|icon| Cow::Borrowed(icon.svg())))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .iter()
            .map(|icon| icon.path())
            .filter(|asset| asset.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::Arc;

    fn text(icon: Icon) -> &'static str {
        std::str::from_utf8(icon.svg()).unwrap_or("")
    }

    #[test]
    fn every_icon_has_an_svg_with_a_view_box_and_no_script() {
        assert_eq!(Icon::ALL.len(), 24);
        for icon in Icon::ALL {
            let svg = text(icon);
            assert!(!svg.is_empty(), "{icon:?}: not UTF-8 or empty");
            assert!(svg.trim_start().starts_with("<svg"), "{icon:?}");
            assert!(
                svg.contains("viewBox=\"0 0 16 16\""),
                "{icon:?}: the 16 pt grid"
            );
            assert!(svg.contains("stroke=\"currentColor\""), "{icon:?}");
            assert!(svg.contains("stroke-width=\"1.5\""), "{icon:?}");
            assert!(!svg.to_ascii_lowercase().contains("<script"), "{icon:?}");
            assert!(
                !svg.contains("href") && !svg.contains("<image"),
                "{icon:?}: an icon reads nothing outside itself"
            );
        }
    }

    #[test]
    fn each_icon_has_its_own_path_and_its_own_file() {
        let paths: BTreeSet<&str> = Icon::ALL.iter().map(|i| i.path()).collect();
        assert_eq!(paths.len(), 24, "no path twice");
        let sources: BTreeSet<&[u8]> = Icon::ALL.iter().map(|i| i.svg()).collect();
        assert_eq!(sources.len(), 24, "no two icons draw the same");
        for icon in Icon::ALL {
            assert!(icon.path().starts_with("icons/"), "{icon:?}");
            assert!(icon.path().ends_with(".svg"), "{icon:?}");
            assert_eq!(Icon::from_path(icon.path()), Some(icon));
        }
    }

    #[test]
    fn a_path_outside_the_set_is_no_icon_and_loads_as_nothing() {
        for path in [
            "",
            "icons",
            "icons/",
            "icons/nope.svg",
            "icons/Back.svg",
            "icons/back.svg/",
            "icons/back.svg ",
            "icons//back.svg",
            "../icons/back.svg",
            "icons/../icons/back.svg",
            "/icons/back.svg",
            "back.svg",
            "fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf",
        ] {
            assert_eq!(Icon::from_path(path), None, "{path:?}");
            assert!(matches!(Assets.load(path), Ok(None)), "{path:?}");
        }
    }

    #[test]
    fn the_asset_source_loads_every_icon_and_lists_them() {
        for icon in Icon::ALL {
            match Assets.load(icon.path()) {
                Ok(Some(bytes)) => assert_eq!(&*bytes, icon.svg(), "{icon:?}"),
                other => panic!("{icon:?}: {:?}", other.map(|o| o.map(|b| b.len()))),
            }
        }
        let listed = |dir: &str| Assets.list(dir).map(|l| l.len()).unwrap_or(usize::MAX);
        assert_eq!(listed("icons"), 24);
        assert_eq!(listed("icons/"), 24);
        assert_eq!(listed(""), 24);
        assert_eq!(listed("icons/c"), 3, "camera, chevron-down, close");
        assert_eq!(listed("fonts"), 0);
    }

    /// The folder holds the files the enum names and nothing else: a file nobody draws
    /// would ship (or be forgotten) without a test noticing.
    #[test]
    fn the_icons_folder_holds_exactly_the_files_of_the_set() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        let on_disk: BTreeSet<String> = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|e| format!("icons/{}", e.file_name().to_string_lossy()))
                    .collect()
            })
            .unwrap_or_default();
        let named: BTreeSet<String> = Icon::ALL.iter().map(|i| i.path().to_owned()).collect();
        assert_eq!(on_disk, named);
    }

    /// The same parser and rasteriser that draw an icon in the window (GPUI's `SvgRenderer`, on
    /// resvg) accept every file, and each one draws something that is neither empty nor a filled
    /// block: its stroke covers some of the 64 pt square and leaves most of it clear.
    #[test]
    fn every_icon_rasterises_to_a_stroke_and_not_to_nothing_or_a_block() {
        let renderer = gpui::SvgRenderer::new(Arc::new(Assets));
        for icon in Icon::ALL {
            let image = renderer
                .render_single_frame(icon.svg(), 4.0)
                .unwrap_or_else(|_| panic!("{icon:?} does not parse"));
            let pixels = image.as_bytes(0).unwrap_or(&[]);
            assert!(!pixels.is_empty(), "{icon:?}");
            // BGRA, four bytes a pixel: the alpha is every fourth byte.
            let total = pixels.len() / 4;
            let inked = pixels
                .iter()
                .skip(3)
                .step_by(4)
                .filter(|alpha| **alpha > 127)
                .count();
            assert!(
                inked * 100 >= total * 3,
                "{icon:?} draws next to nothing: {inked} of {total}"
            );
            assert!(
                inked * 100 <= total * 40,
                "{icon:?} is a block: {inked} of {total}"
            );
        }
    }

    /// P6 review L8: no icon ships that nothing draws (`ChevronRight` did: 420 bytes of SVG and a
    /// variant for nothing). Every icon of the set is named in the production half of a view that
    /// draws one. `Stop` is drawn by the toolbar's reload slot once the engine has a `tab.stop`
    /// (`toolbar.rs` names it now: there is no button for it yet), so it is the one allowed to be
    /// unreachable at run time, not unnamed.
    #[test]
    fn every_icon_of_the_set_is_drawn_by_a_view() {
        let views = [
            ("agent_sheet.rs", include_str!("agent_sheet.rs")),
            ("bookmark_card.rs", include_str!("bookmark_card.rs")),
            ("capture.rs", include_str!("capture.rs")),
            ("dialog_banner.rs", include_str!("dialog_banner.rs")),
            ("field.rs", include_str!("field.rs")),
            ("foot.rs", include_str!("foot.rs")),
            ("pages/newtab.rs", include_str!("pages/newtab.rs")),
            ("sidebar.rs", include_str!("sidebar.rs")),
            ("tab_row.rs", include_str!("tab_row.rs")),
            ("toolbar.rs", include_str!("toolbar.rs")),
        ];
        for icon in Icon::ALL {
            let name = format!("Icon::{icon:?}");
            let drawn = views.iter().any(|(_, source)| {
                source[..source.find("#[cfg(test)]").unwrap_or(source.len())].contains(&name)
            });
            assert!(
                drawn,
                "`{name}` is drawn by no view: remove it and its file"
            );
        }
    }
}
