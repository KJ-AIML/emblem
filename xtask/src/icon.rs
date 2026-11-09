//! `cargo xtask icon`: the placeholder app icon, drawn from a few shapes, so it can be rebuilt
//! the same every time. `assets/Emblem.icns` is the committed result; `cargo xtask bundle` only
//! copies it.
//!
//! The mark: a rounded square (the shape the Dock expects, with its margin), a bold off-white
//! ring and a solid diamond in the middle. Each size is drawn on its own from the shapes (no
//! scaling of a big picture), with one pixel of anti-aliasing at the edges, in floating point and
//! converted to 8 bits by the `image` crate.
//!
//! `cargo xtask icon` writes `target/icon/Emblem.iconset` (a PNG for each size macOS asks for)
//! and runs `iconutil -c icns` on it. Nothing else reads the iconset.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use image::{DynamicImage, Rgba, Rgba32FImage, RgbaImage};

/// The files of the `.iconset` and the pixel size of each: 16, 32, 64, 128, 256, 512 and
/// 1024 px, where a name with `@2x` has twice the pixels of the size it carries.
pub const ICONSET: [(&str, u32); 10] = [
    ("icon_16x16.png", 16),
    ("icon_16x16@2x.png", 32),
    ("icon_32x32.png", 32),
    ("icon_32x32@2x.png", 64),
    ("icon_128x128.png", 128),
    ("icon_128x128@2x.png", 256),
    ("icon_256x256.png", 256),
    ("icon_256x256@2x.png", 512),
    ("icon_512x512.png", 512),
    ("icon_512x512@2x.png", 1024),
];

// The drawing, in a 1024 x 1024 design space. The body is Apple's 824 px rounded square with a
// 100 px margin on every side.
const SPACE: f32 = 1024.0;
const CENTER: f32 = SPACE / 2.0;
const BODY_HALF: f32 = 412.0;
const BODY_RADIUS: f32 = 185.0;
/// The ring: its middle radius and its thickness.
const RING_RADIUS: f32 = 236.0;
const RING_THICKNESS: f32 = 66.0;
/// The diamond: the reach of its points from the centre, and the rounding of its corners.
const DIAMOND_REACH: f32 = 150.0;
const DIAMOND_ROUNDING: f32 = 14.0;

/// Charcoal body, top to bottom.
const BODY_TOP: [f32; 3] = [0.133, 0.137, 0.149];
const BODY_BOTTOM: [f32; 3] = [0.063, 0.065, 0.071];
const RING: [f32; 3] = [0.953, 0.937, 0.906];
const DIAMOND: [f32; 3] = [1.0, 0.42, 0.17];

/// A pixel index or a size as a float. Icon sizes are far below `u16::MAX`.
fn fl(n: u32) -> f32 {
    f32::from(u16::try_from(n).unwrap_or(u16::MAX))
}

/// Signed distance to a rounded square of half-size `half` and corner `radius` around the
/// origin: negative inside, positive outside.
fn rounded_square(x: f32, y: f32, half: f32, radius: f32) -> f32 {
    let qx = x.abs() - (half - radius);
    let qy = y.abs() - (half - radius);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

/// Signed distance to a ring of the given middle radius and thickness around the origin.
fn ring(x: f32, y: f32, radius: f32, thickness: f32) -> f32 {
    (x.hypot(y) - radius).abs() - thickness / 2.0
}

/// Signed distance to a square turned 45 degrees (a diamond whose points are `reach` from the
/// origin), with rounded corners.
fn diamond(x: f32, y: f32, reach: f32, rounding: f32) -> f32 {
    // The edge of |x| + |y| = k is k / sqrt(2) away from the origin: the distance of a point to
    // the diamond is how far it is past that edge, over the sqrt(2) of the slope.
    let edge = (x.abs() + y.abs() - (reach - rounding * std::f32::consts::SQRT_2))
        / std::f32::consts::SQRT_2;
    edge - rounding
}

/// How much of the pixel the shape covers, from its signed distance in design units: one pixel
/// of ramp across the edge.
fn coverage(distance: f32, units_per_pixel: f32) -> f32 {
    (0.5 - distance / units_per_pixel).clamp(0.0, 1.0)
}

/// `top` over `below`, both straight (not premultiplied) RGBA.
fn over(below: [f32; 4], rgb: [f32; 3], alpha: f32) -> [f32; 4] {
    let out_alpha = alpha + below[3] * (1.0 - alpha);
    if out_alpha <= 0.0 {
        return [0.0; 4];
    }
    let mix = |top: f32, bottom: f32| (top * alpha + bottom * below[3] * (1.0 - alpha)) / out_alpha;
    [
        mix(rgb[0], below[0]),
        mix(rgb[1], below[1]),
        mix(rgb[2], below[2]),
        out_alpha,
    ]
}

/// The icon at `size` x `size` pixels.
pub fn draw(size: u32) -> RgbaImage {
    let units_per_pixel = SPACE / fl(size.max(1));
    let mut img = Rgba32FImage::new(size, size);
    for py in 0..size {
        for px in 0..size {
            let x = (fl(px) + 0.5) * units_per_pixel - CENTER;
            let y = (fl(py) + 0.5) * units_per_pixel - CENTER;
            // the body, in a gradient from its top edge to its bottom edge
            let t = ((y + BODY_HALF) / (2.0 * BODY_HALF)).clamp(0.0, 1.0);
            let body = [0, 1, 2].map(|i| BODY_TOP[i] + (BODY_BOTTOM[i] - BODY_TOP[i]) * t);
            let mut pixel = over(
                [0.0; 4],
                body,
                coverage(
                    rounded_square(x, y, BODY_HALF, BODY_RADIUS),
                    units_per_pixel,
                ),
            );
            pixel = over(
                pixel,
                RING,
                coverage(ring(x, y, RING_RADIUS, RING_THICKNESS), units_per_pixel),
            );
            pixel = over(
                pixel,
                DIAMOND,
                coverage(
                    diamond(x, y, DIAMOND_REACH, DIAMOND_ROUNDING),
                    units_per_pixel,
                ),
            );
            img.put_pixel(px, py, Rgba(pixel));
        }
    }
    DynamicImage::ImageRgba32F(img).to_rgba8()
}

/// Writes every PNG of `ICONSET` into `dir` (created). A size used twice is drawn once.
pub fn write_iconset(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut drawn: Vec<(u32, RgbaImage)> = Vec::new();
    for (name, size) in ICONSET {
        if !drawn.iter().any(|(s, _)| *s == size) {
            drawn.push((size, draw(size)));
        }
        let Some((_, img)) = drawn.iter().find(|(s, _)| *s == size) else {
            return Err(format!("{name}: no drawing of {size} px"));
        };
        let file = dir.join(name);
        img.save(&file)
            .map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(())
}

/// `target/icon/Emblem.iconset`.
fn iconset_dir(root: &Path) -> PathBuf {
    root.join("target").join("icon").join("Emblem.iconset")
}

/// `cargo xtask icon`: draws the iconset and has `iconutil` build `assets/Emblem.icns`.
pub fn run(root: &Path, args: &[String]) -> ExitCode {
    if let Some(extra) = args.first() {
        eprintln!("icon: unexpected argument `{extra}`");
        return ExitCode::from(2);
    }
    match make_icns(root) {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("icon: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `iconutil -c icns -o <icns> <set>`.
pub fn run_iconutil(set: &Path, icns: &Path) -> Result<(), String> {
    let status = Command::new("/usr/bin/iconutil")
        .args(["-c", "icns", "-o"])
        .arg(icns)
        .arg(set)
        .status()
        .map_err(|e| format!("iconutil: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("iconutil failed ({status})"))
    }
}

fn make_icns(root: &Path) -> Result<String, String> {
    let set = iconset_dir(root);
    write_iconset(&set)?;
    let icns = root.join(crate::bundle::ICON_REL);
    if let Some(dir) = icns.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    run_iconutil(&set, &icns)?;
    let bytes = std::fs::metadata(&icns)
        .map_err(|e| format!("{}: {e}", icns.display()))?
        .len();
    Ok(format!(
        "icon: {} ({bytes} bytes) from {} PNGs",
        crate::bundle::ICON_REL,
        ICONSET.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TempDir;
    use std::collections::BTreeSet;

    /// The nominal size in a name `icon_<n>x<n>[@2x].png`, times its scale.
    fn pixels_of(name: &str) -> u32 {
        let stem = name.strip_suffix(".png").unwrap();
        let (base, scale) = match stem.strip_suffix("@2x") {
            Some(base) => (base, 2),
            None => (stem, 1),
        };
        let n = base.strip_prefix("icon_").unwrap();
        let (w, h) = n.split_once('x').unwrap();
        assert_eq!(w, h, "{name}: a square icon");
        w.parse::<u32>().unwrap() * scale
    }

    #[test]
    fn icon_generator_makes_all_sizes() {
        let dir = TempDir::new("iconset");
        let set = dir.path().join("Emblem.iconset");
        write_iconset(&set).unwrap();

        // every file iconutil expects, and nothing else
        let mut found: Vec<String> = std::fs::read_dir(&set)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        found.sort();
        let mut want: Vec<String> = [
            "icon_16x16.png",
            "icon_16x16@2x.png",
            "icon_32x32.png",
            "icon_32x32@2x.png",
            "icon_128x128.png",
            "icon_128x128@2x.png",
            "icon_256x256.png",
            "icon_256x256@2x.png",
            "icon_512x512.png",
            "icon_512x512@2x.png",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        want.sort();
        assert_eq!(found, want);
        assert_eq!(ICONSET.len(), want.len());

        // the pixel sizes: 16, 32, 64, 128, 256, 512 and 1024, and each file is as large as its
        // name says (the @2x of a size is twice the pixels)
        let sizes: BTreeSet<u32> = ICONSET.iter().map(|(_, px)| *px).collect();
        assert_eq!(
            sizes.into_iter().collect::<Vec<_>>(),
            [16, 32, 64, 128, 256, 512, 1024]
        );
        for name in &want {
            let (w, h) = image::image_dimensions(set.join(name)).unwrap();
            let px = pixels_of(name);
            assert_eq!((w, h), (px, px), "{name}");
        }
        for (name, px) in ICONSET {
            assert_eq!(
                px,
                pixels_of(name),
                "{name}: the table agrees with the name"
            );
        }
    }

    #[test]
    fn the_icon_is_a_rounded_square_with_a_mark_and_is_reproducible() {
        let img = draw(256);
        assert_eq!((img.width(), img.height()), (256, 256));
        // the corner is outside the rounded square: transparent
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
        // inside the body: opaque; the centre (the mark) and the body differ
        let body = *img.get_pixel(40, 128);
        let mark = *img.get_pixel(128, 128);
        assert_eq!((body.0[3], mark.0[3]), (255, 255));
        assert_ne!(body, mark);
        // the same pixels every time, so the committed .icns can be rebuilt
        assert_eq!(draw(64), draw(64));
        let a = TempDir::new("iconset-a");
        let b = TempDir::new("iconset-b");
        write_iconset(a.path()).unwrap();
        write_iconset(b.path()).unwrap();
        for (name, _) in ICONSET {
            assert_eq!(
                std::fs::read(a.path().join(name)).unwrap(),
                std::fs::read(b.path().join(name)).unwrap(),
                "{name}"
            );
        }
    }

    /// The committed `.icns` is what the generator and `iconutil` make today: the iconset is
    /// drawn again, `iconutil` builds an `.icns` in a temp folder, and the bytes are the
    /// committed file's. (A different `iconutil` would show here: run `cargo xtask icon` and
    /// commit the result.)
    #[test]
    #[cfg(target_os = "macos")]
    fn committed_icns_is_what_the_generator_makes() {
        let committed = std::fs::read(crate::repo_root().join(crate::bundle::ICON_REL)).unwrap();
        let dir = TempDir::new("icns-regen");
        let set = dir.path().join("Emblem.iconset");
        let icns = dir.path().join("Emblem.icns");
        write_iconset(&set).unwrap();
        run_iconutil(&set, &icns).unwrap();
        let made = std::fs::read(&icns).unwrap();
        assert_eq!(
            made.len(),
            committed.len(),
            "the .icns is not what `cargo xtask icon` makes now: rebuild and commit it"
        );
        assert!(
            made == committed,
            "the .icns has the same size but other bytes than `cargo xtask icon` makes now"
        );
    }

    /// The committed file is an `icns` container with the sizes the Dock and Finder ask for.
    #[test]
    fn committed_icns_is_an_icns_file() {
        let bytes = std::fs::read(crate::repo_root().join(crate::bundle::ICON_REL)).unwrap();
        assert_eq!(bytes.get(..4), Some(&b"icns"[..]));
        let total = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(usize::try_from(total).unwrap(), bytes.len());
        let mut types = Vec::new();
        let mut at = 8;
        while at + 8 <= bytes.len() {
            types.push(String::from_utf8_lossy(&bytes[at..at + 4]).into_owned());
            let len = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap());
            at += usize::try_from(len).unwrap().max(8);
        }
        assert_eq!(at, bytes.len(), "the chunks fill the file");
        // one chunk for each file of the iconset (what `iconutil` writes for them): 16, 32,
        // 16@2x, 32@2x, 128, 128@2x, 256, 256@2x, 512 and 512@2x
        for ty in [
            "ic04", "ic05", "ic11", "ic12", "ic07", "ic13", "ic08", "ic14", "ic09", "ic10",
        ] {
            assert!(types.iter().any(|t| t == ty), "{ty} in {types:?}");
        }
    }
}
