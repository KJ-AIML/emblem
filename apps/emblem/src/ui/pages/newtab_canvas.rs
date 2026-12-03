//! Pure GPUI backdrop canvases and local profile wallpaper storage for the new-tab page
//! (Atelier Drawer).
//!
//! - **R1:** Everything here draws in GPUI; blank tabs never spawn a web view.
//! - **R2:** Zero network requests; presets are procedural GPUI gradients and custom wallpapers are
//!   strictly local user-picked files copied into `<world_dir>/wallpapers/`.
//! - **R9:** Custom wallpapers live inside the active world's folder, so test worlds never touch a
//!   real profile.

use std::fmt;
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use emblem_blueprint::{NewTabCanvas, NewTabSettings, WallpaperPreset, is_safe_wallpaper_filename};
use gpui::{
    AnyElement, Bounds, Hsla, Image, ImageFormat, ObjectFit, canvas, div, fill, hsla, img,
    linear_color_stop, linear_gradient, point, prelude::*, px, rgba, size,
};

use crate::ui::theme::accent_swatch;

/// Subfolder inside `world_dir` where a user-chosen local wallpaper is stored.
pub const WALLPAPERS_DIR: &str = "wallpapers";
/// Maximum local wallpaper size read from disk (16 MiB).
pub const MAX_WALLPAPER_BYTES: usize = 16 * 1024 * 1024;
/// Maximum decoded wallpaper width or height in pixels (#42 follow-up: prevents a small compressed
/// PNG/WebP from expanding into a multi-hundred-MB GPU texture).
pub const MAX_WALLPAPER_DIM: u32 = 8_192;
/// Prefix used for managed local wallpaper files so cleanup never touches unrelated files.
const MANAGED_PREFIX: &str = "wallpaper-";

/// Why importing a local wallpaper failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WallpaperError {
    TooLarge,
    UnsupportedFormat,
    DimensionsTooLarge { width: u32, height: u32 },
    Io(String),
}

impl fmt::Display for WallpaperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WallpaperError::TooLarge => write!(f, "image is larger than 16 MiB"),
            WallpaperError::UnsupportedFormat => {
                write!(f, "choose a PNG, JPEG, or WebP image")
            }
            WallpaperError::DimensionsTooLarge { width, height } => {
                write!(
                    f,
                    "image is {width}×{height}; maximum is {MAX_WALLPAPER_DIM}×{MAX_WALLPAPER_DIM}"
                )
            }
            WallpaperError::Io(msg) => write!(f, "{msg}"),
        }
    }
}

/// Inspects the leading magic bytes of `bytes` to identify a supported raster format.
pub fn detect_image_format(bytes: &[u8]) -> Option<(ImageFormat, &'static str)> {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.starts_with(&PNG_SIG) {
        return Some((ImageFormat::Png, "png"));
    }
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Some((ImageFormat::Jpeg, "jpg"));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some((ImageFormat::Webp, "webp"));
    }
    None
}

/// Reads `(width, height)` from a PNG, JPEG, or WebP header without decoding pixels.
/// Returns `None` if the header is truncated, malformed, or declares a zero dimension.
pub fn read_image_dimensions(format: ImageFormat, bytes: &[u8]) -> Option<(u32, u32)> {
    let dims = match format {
        ImageFormat::Png => read_png_dimensions(bytes),
        ImageFormat::Jpeg => read_jpeg_dimensions(bytes),
        ImageFormat::Webp => read_webp_dimensions(bytes),
        _ => None,
    }?;
    (dims.0 > 0 && dims.1 > 0).then_some(dims)
}

fn read_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || bytes.get(12..16) != Some(b"IHDR") {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((w, h))
}

fn read_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut i = 2_usize;
    let mut steps = 0_usize;
    while i + 1 < bytes.len() && steps < 4_096 {
        steps += 1;
        // Skip fill 0xFF bytes before a marker.
        if bytes[i] != 0xff {
            return None;
        }
        while i < bytes.len() && bytes[i] == 0xff {
            i += 1;
        }
        let marker = *bytes.get(i)?;
        i += 1;
        // Standalone markers with no payload (TEM, RST0..RST7, SOI, EOI).
        if marker == 0x01 || (0xd0..=0xd9).contains(&marker) {
            if marker == 0xd9 {
                return None;
            }
            continue;
        }
        // Start of Scan: image data follows, no SOF header after it.
        if marker == 0xda {
            return None;
        }
        let seg_len = usize::from(u16::from_be_bytes([*bytes.get(i)?, *bytes.get(i + 1)?]));
        if seg_len < 2 || i.checked_add(seg_len)? > bytes.len() {
            return None;
        }
        // SOF0..SOF15 (excluding DHT=0xC4, JPG=0xC8, DAC=0xCC).
        if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            if seg_len < 7 {
                return None;
            }
            let h = u32::from(u16::from_be_bytes([*bytes.get(i + 3)?, *bytes.get(i + 4)?]));
            let w = u32::from(u16::from_be_bytes([*bytes.get(i + 5)?, *bytes.get(i + 6)?]));
            return Some((w, h));
        }
        i += seg_len;
    }
    None
}

fn read_webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let chunk = bytes.get(12..16)?;
    match chunk {
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let w = 1
                + (u32::from(bytes[24])
                    | (u32::from(bytes[25]) << 8)
                    | (u32::from(bytes[26]) << 16));
            let h = 1
                + (u32::from(bytes[27])
                    | (u32::from(bytes[28]) << 8)
                    | (u32::from(bytes[29]) << 16));
            Some((w, h))
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2f {
                return None;
            }
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = 1 + (bits & 0x3fff);
            let h = 1 + ((bits >> 14) & 0x3fff);
            Some((w, h))
        }
        b"VP8 " => {
            if bytes.len() < 30 || bytes.get(23..26) != Some(&[0x9d, 0x01, 0x2a]) {
                return None;
            }
            let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff);
            let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff);
            Some((w, h))
        }
        _ => None,
    }
}

fn validate_dimensions(format: ImageFormat, bytes: &[u8]) -> Result<(), WallpaperError> {
    let (width, height) =
        read_image_dimensions(format, bytes).ok_or(WallpaperError::UnsupportedFormat)?;
    if width > MAX_WALLPAPER_DIM || height > MAX_WALLPAPER_DIM {
        return Err(WallpaperError::DimensionsTooLarge { width, height });
    }
    Ok(())
}

/// Reads at most `MAX_WALLPAPER_BYTES` bytes from `path`; returns `TooLarge` without reading the
/// rest of an oversized file.
fn read_bounded(path: &Path) -> Result<Vec<u8>, WallpaperError> {
    let file = File::open(path).map_err(|e| WallpaperError::Io(e.to_string()))?;
    let limit = u64::try_from(MAX_WALLPAPER_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|e| WallpaperError::Io(e.to_string()))?;
    if bytes.len() > MAX_WALLPAPER_BYTES {
        return Err(WallpaperError::TooLarge);
    }
    Ok(bytes)
}

/// Validates a user-picked local image at `source`, copies it atomically into
/// `<world_dir>/wallpapers/wallpaper-<stamp_ms>.<ext>`, cleans up older managed wallpapers, and
/// returns `(filename, Arc<Image>)`.
pub fn import_wallpaper(
    source: &Path,
    world_dir: &Path,
    stamp_ms: u64,
) -> Result<(String, Arc<Image>), WallpaperError> {
    let bytes = read_bounded(source)?;
    let (format, ext) = detect_image_format(&bytes).ok_or(WallpaperError::UnsupportedFormat)?;
    validate_dimensions(format, &bytes)?;
    let filename = format!("{MANAGED_PREFIX}{stamp_ms}.{ext}");
    if !is_safe_wallpaper_filename(&filename) {
        return Err(WallpaperError::Io("invalid wallpaper file name".to_owned()));
    }
    let dir = world_dir.join(WALLPAPERS_DIR);
    fs::create_dir_all(&dir).map_err(|e| WallpaperError::Io(e.to_string()))?;
    let tmp = dir.join(format!(".tmp-{stamp_ms}.{ext}"));
    let dest = dir.join(&filename);
    {
        let mut out = File::create(&tmp).map_err(|e| WallpaperError::Io(e.to_string()))?;
        out.write_all(&bytes)
            .map_err(|e| WallpaperError::Io(e.to_string()))?;
        out.sync_all()
            .map_err(|e| WallpaperError::Io(e.to_string()))?;
    }
    if let Err(err) = fs::rename(&tmp, &dest) {
        let _cleaned = fs::remove_file(&tmp);
        return Err(WallpaperError::Io(err.to_string()));
    }
    cleanup_other_wallpapers(&dir, Some(&filename));
    Ok((filename, Arc::new(Image::from_bytes(format, bytes))))
}

/// Loads a previously saved local wallpaper `<world_dir>/wallpapers/<filename>` if it exists and
/// passes safety + format checks. Returns `None` if missing or invalid (graceful fallback).
pub fn load_wallpaper(world_dir: &Path, filename: &str) -> Option<Arc<Image>> {
    if !is_safe_wallpaper_filename(filename) {
        return None;
    }
    let path: PathBuf = world_dir.join(WALLPAPERS_DIR).join(filename);
    let bytes = read_bounded(&path).ok()?;
    let (format, _) = detect_image_format(&bytes)?;
    validate_dimensions(format, &bytes).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// Removes managed `wallpaper-*` files from `<world_dir>/wallpapers/`.
pub fn remove_wallpapers(world_dir: &Path) {
    let dir = world_dir.join(WALLPAPERS_DIR);
    cleanup_other_wallpapers(&dir, None);
}

fn cleanup_other_wallpapers(dir: &Path, keep: Option<&str>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with(MANAGED_PREFIX) {
            continue;
        }
        if keep == Some(name_str) {
            continue;
        }
        let _removed = fs::remove_file(entry.path());
    }
}

// ---- effective contrast & preset visuals ------------------------------------------------------

/// Returns `true` when foreground ink and Emblem's Peel mark on the new-tab canvas should use
/// light (dark-mode) colours: always in dark mode, and also in light mode when a dark wallpaper
/// preset or custom photo sits behind the page.
pub fn effective_dark_surface(cfg: &NewTabSettings, dark: bool, has_custom_image: bool) -> bool {
    if cfg.canvas != NewTabCanvas::Wallpaper {
        return dark;
    }
    if has_custom_image {
        return true;
    }
    if cfg.wallpaper_preset.is_light_friendly() {
        dark
    } else {
        true
    }
}

/// An opaque Hsla from `0xRRGGBB`.
fn hex(rgb: u32) -> Hsla {
    rgba((rgb << 8) | 0xff).into()
}

/// A translucent Hsla from `0xRRGGBB` and 0..=1 alpha.
fn hex_a(rgb: u32, alpha: f32) -> Hsla {
    let mut c: Hsla = rgba((rgb << 8) | 0xff).into();
    c.a = alpha.clamp(0., 1.);
    c
}

/// Draws one of the four built-in local procedural wallpaper presets using layered GPUI gradients.
fn preset_layers(preset: WallpaperPreset) -> AnyElement {
    match preset {
        WallpaperPreset::Kyoto => div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(linear_gradient(
                148.,
                linear_color_stop(hex(0x161423), 0.),
                linear_color_stop(hex(0x281e30), 1.),
            ))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(linear_gradient(
                        132.,
                        linear_color_stop(hex_a(0xdc7246, 0.34), 0.),
                        linear_color_stop(hex_a(0xdc7246, 0.), 0.56),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(linear_gradient(
                        320.,
                        linear_color_stop(hex_a(0x5264be, 0.28), 0.),
                        linear_color_stop(hex_a(0x5264be, 0.), 0.54),
                    )),
            )
            .into_any_element(),
        WallpaperPreset::Nordic => div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(linear_gradient(
                160.,
                linear_color_stop(hex(0x0f181c), 0.),
                linear_color_stop(hex(0x1a2c31), 1.),
            ))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(linear_gradient(
                        128.,
                        linear_color_stop(hex_a(0x3a948c, 0.30), 0.),
                        linear_color_stop(hex_a(0x3a948c, 0.), 0.58),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(linear_gradient(
                        312.,
                        linear_color_stop(hex_a(0x587aa4, 0.24), 0.),
                        linear_color_stop(hex_a(0x587aa4, 0.), 0.55),
                    )),
            )
            .into_any_element(),
        WallpaperPreset::Horizon => div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(linear_gradient(
                180.,
                linear_color_stop(hex(0x0b101b), 0.),
                linear_color_stop(hex(0x142240), 1.),
            ))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(linear_gradient(
                        0.,
                        linear_color_stop(hex_a(0x2c68e6, 0.42), 0.),
                        linear_color_stop(hex_a(0x2c68e6, 0.), 0.56),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(hex_a(0xa8c4ff, 0.14), 0.),
                        linear_color_stop(hex_a(0xa8c4ff, 0.), 0.44),
                    )),
            )
            .into_any_element(),
        WallpaperPreset::Paper => div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(linear_gradient(
                150.,
                linear_color_stop(hex(0xf4f1ea), 0.),
                linear_color_stop(hex(0xe8ecf2), 1.),
            ))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(linear_gradient(
                        135.,
                        linear_color_stop(hex_a(0xecd6c0, 0.50), 0.),
                        linear_color_stop(hex_a(0xecd6c0, 0.), 0.55),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(linear_gradient(
                        315.,
                        linear_color_stop(hex_a(0xc6daf2, 0.46), 0.),
                        linear_color_stop(hex_a(0xc6daf2, 0.), 0.55),
                    )),
            )
            .into_any_element(),
    }
}

/// Converts a `u16` index into `f32` without an `as` cast.
fn idx_f32(n: u16) -> f32 {
    f32::from(n)
}

/// Paints the full-bleed background canvas behind the new-tab page (`z = 0`, non-interactive).
pub fn backdrop(
    cfg: &NewTabSettings,
    accent: u8,
    dark: bool,
    frame_card: Hsla,
    custom_image: Option<Arc<Image>>,
) -> AnyElement {
    let swatch = accent_swatch(accent);
    match cfg.canvas {
        NewTabCanvas::Tint => div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(frame_card)
            .into_any_element(),
        NewTabCanvas::Bloom => {
            let top_alpha = if dark { 0.22 } else { 0.15 };
            let bot_alpha = if dark { 0.14 } else { 0.10 };
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(frame_card)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(linear_gradient(
                            162.,
                            linear_color_stop(swatch.opacity(top_alpha), 0.),
                            linear_color_stop(swatch.opacity(0.), 0.58),
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(linear_gradient(
                            328.,
                            linear_color_stop(swatch.opacity(bot_alpha), 0.),
                            linear_color_stop(swatch.opacity(0.), 0.52),
                        )),
                )
                .into_any_element()
        }
        NewTabCanvas::Dots => {
            let base_alpha = if dark { 0.13 } else { 0.15 };
            let dot_colour = if dark {
                hsla(0., 0., 1., base_alpha)
            } else {
                hsla(0., 0., 0., base_alpha)
            };
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(frame_card)
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, (), window, _| {
                            paint_dot_matrix(bounds, 24., 1.8, dot_colour, true, window);
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .into_any_element()
        }
        NewTabCanvas::Grid => {
            let line_colour = if dark {
                hsla(0., 0., 1., 0.055)
            } else {
                hsla(0., 0., 0., 0.06)
            };
            let wash_alpha = if dark { 0.14 } else { 0.09 };
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(frame_card)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(linear_gradient(
                            170.,
                            linear_color_stop(swatch.opacity(wash_alpha), 0.),
                            linear_color_stop(swatch.opacity(0.), 0.62),
                        )),
                )
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, (), window, _| {
                            paint_grid_lines(bounds, 40., line_colour, window);
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .into_any_element()
        }
        NewTabCanvas::Wallpaper => {
            let has_custom = custom_image.is_some();
            let base: AnyElement = match custom_image {
                Some(image) => img(image)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                None => preset_layers(cfg.wallpaper_preset),
            };
            let scrim_ratio = f32::from(cfg.scrim) / 100.0;
            let scrim_colour = if !has_custom && cfg.wallpaper_preset.is_light_friendly() && !dark {
                hsla(0., 0., 1., scrim_ratio * 0.55)
            } else {
                hex_a(0x080a0e, scrim_ratio)
            };
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .overflow_hidden()
                .bg(frame_card)
                .child(base)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(scrim_colour),
                )
                .into_any_element()
        }
    }
}

/// Miniature style preview thumbnail rendered inside each Canvas Style card of the Atelier Drawer.
pub fn style_thumb(
    style: NewTabCanvas,
    preset: WallpaperPreset,
    accent: u8,
    dark: bool,
    frame_card: Hsla,
    custom_image: Option<Arc<Image>>,
) -> AnyElement {
    let swatch = accent_swatch(accent);
    let inner: AnyElement = match style {
        NewTabCanvas::Tint => div().size_full().bg(frame_card).into_any_element(),
        NewTabCanvas::Bloom => div()
            .size_full()
            .bg(frame_card)
            .child(div().size_full().bg(linear_gradient(
                145.,
                linear_color_stop(swatch.opacity(0.45), 0.),
                linear_color_stop(swatch.opacity(0.), 0.78),
            )))
            .into_any_element(),
        NewTabCanvas::Dots => {
            let dot = if dark {
                hsla(0., 0., 1., 0.34)
            } else {
                hsla(0., 0., 0., 0.30)
            };
            div()
                .relative()
                .size_full()
                .bg(frame_card)
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, (), window, _| {
                            paint_dot_matrix(bounds, 8., 1.4, dot, false, window);
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .into_any_element()
        }
        NewTabCanvas::Grid => {
            let line = if dark {
                hsla(0., 0., 1., 0.16)
            } else {
                hsla(0., 0., 0., 0.16)
            };
            div()
                .relative()
                .size_full()
                .bg(frame_card)
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, (), window, _| {
                            paint_grid_lines(bounds, 12., line, window);
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .into_any_element()
        }
        NewTabCanvas::Wallpaper => match custom_image {
            Some(image) => img(image)
                .size_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .relative()
                .size_full()
                .child(preset_layers(preset))
                .into_any_element(),
        },
    };
    div()
        .relative()
        .w_full()
        .h(px(34.))
        .rounded(px(6.))
        .overflow_hidden()
        .child(inner)
        .into_any_element()
}

/// Miniature preset swatch inside the Wallpaper section of the Atelier Drawer.
pub fn preset_thumb(preset: WallpaperPreset) -> AnyElement {
    div()
        .relative()
        .w_full()
        .h(px(28.))
        .rounded(px(5.))
        .overflow_hidden()
        .child(preset_layers(preset))
        .into_any_element()
}

/// Paints a bounded architectural dot matrix inside `bounds`.
fn paint_dot_matrix(
    bounds: Bounds<gpui::Pixels>,
    spacing: f32,
    dot_size: f32,
    colour: Hsla,
    vignette: bool,
    window: &mut gpui::Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 0. || h <= 0. || spacing <= 1. {
        return;
    }
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let half_w = (w * 0.5).max(1.);
    let half_h = (h * 0.5).max(1.);
    let cx = half_w;
    let cy = h * 0.46;
    let max_cols = 120_u16;
    let max_rows = 80_u16;
    let start = spacing * 0.5;
    let mut row = 0_u16;
    while row < max_rows {
        let y = start + idx_f32(row) * spacing;
        if y >= h {
            break;
        }
        let dy = (y - cy) / half_h;
        let mut col = 0_u16;
        while col < max_cols {
            let x = start + idx_f32(col) * spacing;
            if x >= w {
                break;
            }
            let alpha_mul = if vignette {
                let dx = (x - cx) / half_w;
                let dist = (dx * dx + dy * dy).sqrt();
                (1.15 - dist * 0.72).clamp(0.18, 1.0)
            } else {
                1.0
            };
            let dot_bounds = Bounds::new(
                point(px(ox + x), px(oy + y)),
                size(px(dot_size), px(dot_size)),
            );
            window.paint_quad(
                fill(dot_bounds, colour.opacity(alpha_mul)).corner_radii(px(dot_size * 0.5)),
            );
            col = col.saturating_add(1);
        }
        row = row.saturating_add(1);
    }
}

/// Paints subtle vertical & horizontal blueprint hairlines inside `bounds`.
fn paint_grid_lines(
    bounds: Bounds<gpui::Pixels>,
    spacing: f32,
    colour: Hsla,
    window: &mut gpui::Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 0. || h <= 0. || spacing <= 2. {
        return;
    }
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let mut col = 1_u16;
    while col < 120 {
        let x = idx_f32(col) * spacing;
        if x >= w {
            break;
        }
        let line = Bounds::new(point(px(ox + x), px(oy)), size(px(1.), px(h)));
        window.paint_quad(fill(line, colour));
        col = col.saturating_add(1);
    }
    let mut row = 1_u16;
    while row < 80 {
        let y = idx_f32(row) * spacing;
        if y >= h {
            break;
        }
        let line = Bounds::new(point(px(ox), px(oy + y)), size(px(w), px(1.)));
        window.paint_quad(fill(line, colour));
        row = row.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_bytes_identify_png_jpeg_webp_and_reject_other_formats() {
        assert_eq!(
            detect_image_format(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00]),
            Some((ImageFormat::Png, "png"))
        );
        assert_eq!(
            detect_image_format(&[0xff, 0xd8, 0xff, 0xe0]),
            Some((ImageFormat::Jpeg, "jpg"))
        );
        assert_eq!(
            detect_image_format(b"RIFF\x24\x00\x00\x00WEBPextra"),
            Some((ImageFormat::Webp, "webp"))
        );
        for bad in [&b""[..], b"<svg></svg>", b"GIF89a", b"RIFF1234AVI "] {
            assert_eq!(detect_image_format(bad), None);
        }
    }

    fn png_header(w: u32, h: u32) -> Vec<u8> {
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        out.extend_from_slice(&13_u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0]);
        out
    }

    fn jpeg_header(w: u16, h: u16) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00];
        // SOF0 marker (0xFF 0xC0), length 11, precision 8, height, width, 1 component
        out.extend_from_slice(&[0xff, 0xc0, 0x00, 0x0b, 0x08]);
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&[0x01, 0x01, 0x11, 0x00]);
        out
    }

    fn webp_vp8x_header(w: u32, h: u32) -> Vec<u8> {
        let mut out = b"RIFF\x20\x00\x00\x00WEBPVP8X".to_vec();
        out.extend_from_slice(&10_u32.to_le_bytes()); // chunk size
        out.extend_from_slice(&[0, 0, 0, 0]); // flags
        let wb = (w - 1).to_le_bytes();
        let hb = (h - 1).to_le_bytes();
        out.extend_from_slice(&wb[..3]);
        out.extend_from_slice(&hb[..3]);
        out
    }

    #[test]
    fn import_load_replace_and_reject_path_traversal() {
        let world = tempfile::tempdir().unwrap();
        let src_dir = tempfile::tempdir().unwrap();
        let png_bytes = png_header(1920, 1080);
        let src1 = src_dir.path().join("first.png");
        fs::write(&src1, &png_bytes).unwrap();

        let (name1, img1) = import_wallpaper(&src1, world.path(), 1_000).unwrap();
        assert_eq!(name1, "wallpaper-1000.png");
        assert_eq!(img1.bytes, png_bytes);
        assert!(load_wallpaper(world.path(), &name1).is_some());
        // Path traversal is refused even if a file exists outside wallpapers/.
        assert!(load_wallpaper(world.path(), "../first.png").is_none());

        // Importing a second wallpaper cleans up the first managed file.
        let jpg_bytes = jpeg_header(1280, 720);
        let src2 = src_dir.path().join("second.jpg");
        fs::write(&src2, &jpg_bytes).unwrap();
        let (name2, _) = import_wallpaper(&src2, world.path(), 2_000).unwrap();
        assert_eq!(name2, "wallpaper-2000.jpg");
        assert!(!world.path().join(WALLPAPERS_DIR).join(&name1).exists());
        assert!(world.path().join(WALLPAPERS_DIR).join(&name2).exists());

        // Oversized decoded dimensions (> 8192 px) are refused before writing (#42 follow-up).
        let huge_png = src_dir.path().join("huge.png");
        fs::write(&huge_png, png_header(MAX_WALLPAPER_DIM + 1, 100)).unwrap();
        assert_eq!(
            import_wallpaper(&huge_png, world.path(), 2_500).unwrap_err(),
            WallpaperError::DimensionsTooLarge {
                width: MAX_WALLPAPER_DIM + 1,
                height: 100
            }
        );

        // Invalid image format fails cleanly.
        let bad = src_dir.path().join("not-image.png");
        fs::write(&bad, b"<html>nope</html>").unwrap();
        assert_eq!(
            import_wallpaper(&bad, world.path(), 3_000).unwrap_err(),
            WallpaperError::UnsupportedFormat
        );

        remove_wallpapers(world.path());
        assert!(!world.path().join(WALLPAPERS_DIR).join(&name2).exists());
    }

    #[test]
    fn dimension_reader_handles_png_jpeg_webp_and_rejects_oversized_or_corrupt() {
        assert_eq!(
            read_image_dimensions(ImageFormat::Png, &png_header(3840, 2160)),
            Some((3840, 2160))
        );
        assert_eq!(
            read_image_dimensions(ImageFormat::Jpeg, &jpeg_header(2560, 1440)),
            Some((2560, 1440))
        );
        assert_eq!(
            read_image_dimensions(ImageFormat::Webp, &webp_vp8x_header(4096, 2048)),
            Some((4096, 2048))
        );
        // Zero dimension and truncated headers are rejected.
        assert_eq!(
            read_image_dimensions(ImageFormat::Png, &png_header(0, 100)),
            None
        );
        assert_eq!(
            read_image_dimensions(ImageFormat::Png, &[0x89, b'P', b'N', b'G']),
            None
        );
        assert_eq!(
            read_image_dimensions(ImageFormat::Jpeg, &[0xff, 0xd8, 0xff, 0xd9]),
            None
        );
        // Oversized WebP is rejected by validate_dimensions.
        assert_eq!(
            validate_dimensions(ImageFormat::Webp, &webp_vp8x_header(100, 9000)),
            Err(WallpaperError::DimensionsTooLarge {
                width: 100,
                height: 9000
            })
        );
    }

    #[test]
    fn effective_dark_surface_keeps_ink_readable_on_dark_wallpapers_in_light_mode() {
        let mut cfg = NewTabSettings::default();
        assert!(!effective_dark_surface(&cfg, false, false));
        assert!(effective_dark_surface(&cfg, true, false));

        cfg.canvas = NewTabCanvas::Wallpaper;
        cfg.wallpaper_preset = WallpaperPreset::Kyoto;
        assert!(effective_dark_surface(&cfg, false, false));

        cfg.wallpaper_preset = WallpaperPreset::Paper;
        assert!(!effective_dark_surface(&cfg, false, false));
        assert!(effective_dark_surface(&cfg, true, false));
        // Custom photo uses dark scrim + light ink even in light mode.
        assert!(effective_dark_surface(&cfg, false, true));
    }
}
