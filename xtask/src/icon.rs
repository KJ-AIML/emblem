//! `cargo xtask icon`: the Emblem app icon, "Peel", drawn from a few shapes so it can be rebuilt
//! the same every time. `assets/Emblem.icns` is the committed result; `cargo xtask bundle` only
//! copies it. The reference picture is `docs/emblem/design/peel/icon.svg`.
//!
//! The picture: a cobalt rounded square (the shape the Dock expects, with its margin) with a soft
//! light in its top left, and a round cream sticker on it whose bottom-right edge is peeled up.
//! The cap past a chord is gone (the tile shows through) and the flap, the sticker's pale-blue
//! back, lies between the chord and a quadratic curve that bows toward the sticker's middle. A
//! soft shadow lies under the sticker and a smaller one under the flap.
//!
//! Each size is drawn on its own from signed distances to the shapes (no scaling of a big
//! picture), with about one pixel of anti-aliasing at the edges, in floating point and converted
//! to 8 bits by the `image` crate. The SVG's blurs are drawn as a smooth step across the shape's
//! edge (the profile a Gaussian blur gives a straight edge), so there is no filter pass. The two
//! small sizes are tuned by hand (`tune`) so the peel edge stays crisp and the sticker reads.
//!
//! `cargo xtask icon` writes `target/icon/Emblem.iconset` (a PNG for each size macOS asks for)
//! and runs `iconutil -c icns` on it. Nothing else reads the iconset.

use std::f32::consts::SQRT_2;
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

// The drawing, in the 1024 x 1024 design space of `icon.svg`.
const SPACE: f32 = 1024.0;
const CENTER: f32 = SPACE / 2.0;
/// The tile: Apple's 824 px rounded square with a 100 px margin on every side.
const TILE_HALF: f32 = 412.0;
const TILE_RADIUS: f32 = 185.0;
const TILE_LEFT: f32 = CENTER - TILE_HALF;
/// The sticker's centre, on the diagonal (12 units right of and below the middle), and radius.
const STICKER_AT: f32 = 524.0;
const STICKER_RADIUS: f32 = 305.0;
/// The chord: its distance from the sticker's centre along the peel axis (the diagonal toward
/// the bottom right). The cap past it is the part peeled off.
const CUT: f32 = 160.0;
/// The flap's curve is a quadratic from one end of the chord to the other whose control point
/// is this far from the chord, toward the centre; the curve's tip is half of it from the chord.
const FLAP_BOW: f32 = 246.5;

/// Tile: a linear gradient from the top-left corner to the bottom-right one.
const TILE_STOPS: [(f32, u32); 3] = [(0.0, 0x3D_64F5), (0.55, 0x26_47D8), (1.0, 0x1A_2E9E)];
/// The light on the tile: a radial fade from `GLOW_ALPHA` at its centre (a fraction of the
/// tile's side from its top-left corner) to nothing at `GLOW_REACH` of the side.
const GLOW: u32 = 0x7F_A0FF;
const GLOW_ALPHA: f32 = 0.55;
const GLOW_AT: (f32, f32) = (0.28, 0.2);
const GLOW_REACH: f32 = 0.75;
/// Paper: a linear gradient across the sticker's box, top left to bottom right (before the turn).
const PAPER_STOPS: [(f32, u32); 2] = [(0.0, 0xFF_F8EA), (1.0, 0xEB_DDC2)];
/// The flap: a vertical gradient, darker at `FLAP_DARK_Y` and paler up to `FLAP_LIGHT_Y`.
/// (`icon.svg` gives it the sticker's 45-degree turn both on the path and in its
/// `gradientTransform`, so it runs straight up the screen; the picture the owner approved is
/// drawn that way, and so is this.)
const FLAP_STOPS: [(f32, u32); 3] = [(0.0, 0x5B_82FF), (0.6, 0x93_B0FF), (1.0, 0xB4_C8FF)];
const FLAP_DARK_Y: f32 = 700.97;
const FLAP_LIGHT_Y: f32 = 577.72;
/// The shadow under the sticker: the sticker's shape moved down, its edge blurred.
const SHADOW: u32 = 0x0B_1660;
const SHADOW_ALPHA: f32 = 0.35;
const SHADOW_DROP: f32 = 18.0;
const SHADOW_BLUR: f32 = 14.0;
/// The shadow the flap casts on the paper: the flap's shape moved left and down, blurred.
const FLAP_SHADOW: u32 = 0x5A_4A2E;
const FLAP_SHADOW_ALPHA: f32 = 0.42;
const FLAP_SHADOW_SHIFT: (f32, f32) = (-10.0, 8.0);
const FLAP_SHADOW_BLUR: f32 = 4.0;
/// The line along the chord (the flap's cut edge).
const HINGE: u32 = 0x2A_49D0;
const HINGE_ALPHA: f32 = 0.6;
const HINGE_WIDTH: f32 = 5.0;

/// What changes with the size. The large sizes draw the design as it is; the two small ones
/// are tuned by hand against the reference so the peel stays a clear shape.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tune {
    /// The chord's distance from the sticker's centre (`CUT` in the design).
    cut: f32,
    /// The flap's bow (`FLAP_BOW` in the design).
    bow: f32,
    /// How far up its gradient the flap may go (1 in the design). Below 1 the flap's top stops
    /// at a mid blue instead of the palest one, which next to the cream paper is too close in
    /// tone to see at a few pixels: paper, flap and tile then read as three tones.
    flap_light: f32,
}

/// The design as drawn in `icon.svg`.
const DESIGN: Tune = Tune {
    cut: CUT,
    bow: FLAP_BOW,
    flap_light: 1.0,
};

/// 16 px (one design unit is 1/64 px). The chord is moved out 4 units so the 45-degree edge
/// runs through pixel corners (x + y = 20 px): one row of half-covered pixels instead of two
/// rows of partly covered ones, the crispest a diagonal can be. The bow grows by a fifth so the
/// flap is about 2.3 px deep instead of 1.9, and its top stops at a mid blue (about `#7C9DFF`).
const AT_16: Tune = Tune {
    cut: 164.0,
    bow: 296.0,
    flap_light: 0.35,
};

/// 32 px (one design unit is 1/32 px): the chord on pixel corners (x + y = 40 px), the bow a
/// tenth deeper, the flap's top at the gradient's middle stop (`#93B0FF`).
const AT_32: Tune = Tune {
    cut: 164.0,
    bow: 271.0,
    flap_light: 0.6,
};

/// The tuning for a size in pixels.
fn tune(size: u32) -> Tune {
    match size {
        0..=16 => AT_16,
        17..=32 => AT_32,
        _ => DESIGN,
    }
}

/// A pixel index or a size as a float. Icon sizes are far below `u16::MAX`.
fn fl(n: u32) -> f32 {
    f32::from(u16::try_from(n).unwrap_or(u16::MAX))
}

/// `0xRRGGBB` as three channels from 0 to 1.
fn rgb(hex: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| f32::from(u8::try_from((hex >> shift) & 0xFF).unwrap_or(0)) / 255.0)
}

/// `a` mixed toward `b` by `t`.
fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

/// The colour of a gradient with these stops at `t` (clamped to 0..1).
fn gradient(stops: &[(f32, u32)], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    let mut color = stops.first().map_or([0.0; 3], |(_, hex)| rgb(*hex));
    for pair in stops.windows(2) {
        if let [(t0, c0), (t1, c1)] = pair
            && t >= *t0
        {
            let span = (t1 - t0).max(f32::EPSILON);
            color = mix(rgb(*c0), rgb(*c1), ((t - t0) / span).clamp(0.0, 1.0));
        }
    }
    color
}

/// Signed distance to a rounded square of half-size `half` and corner `radius` around the
/// origin: negative inside, positive outside.
fn rounded_square(x: f32, y: f32, half: f32, radius: f32) -> f32 {
    let qx = x.abs() - (half - radius);
    let qy = y.abs() - (half - radius);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

/// A design point in the sticker's own frame: `a` along the peel axis (toward the bottom
/// right), `b` across it (toward the bottom left), both from the sticker's centre.
fn sticker_frame(x: f32, y: f32) -> (f32, f32) {
    let dx = x - STICKER_AT;
    let dy = y - STICKER_AT;
    ((dx + dy) / SQRT_2, (dy - dx) / SQRT_2)
}

/// Half the chord's length for a cut at `cut`.
fn chord_half(cut: f32) -> f32 {
    (STICKER_RADIUS * STICKER_RADIUS - cut * cut)
        .max(1.0)
        .sqrt()
}

/// Signed distance to the sticker in its frame: the circle without the cap past the chord.
fn sticker_distance(a: f32, b: f32, cut: f32) -> f32 {
    (a.hypot(b) - STICKER_RADIUS).max(a - cut)
}

/// Signed distance to the flap in the sticker's frame: the region between the chord and the
/// quadratic from one end of the chord to the other with its control point `bow` toward the
/// centre. Along the chord the curve is `cut - 2 bow t (1 - t)` at `t` from 0 to 1, a
/// parabola; the distance to it is its offset over the length of its gradient (exact on the
/// axis, a close bound elsewhere, which is all one pixel of anti-aliasing needs).
fn flap_distance(a: f32, b: f32, cut: f32, bow: f32) -> f32 {
    let half = chord_half(cut);
    let t = (b + half) / (2.0 * half);
    let curve = cut - 2.0 * bow * t * (1.0 - t);
    let slope = -bow * (1.0 - 2.0 * t) / half;
    let to_curve = (curve - a) / slope.hypot(1.0);
    (a - cut).max(to_curve)
}

/// How much of the pixel the shape covers, from its signed distance in design units: one pixel
/// of ramp across the edge.
fn coverage(distance: f32, units_per_pixel: f32) -> f32 {
    (0.5 - distance / units_per_pixel).clamp(0.0, 1.0)
}

/// How much of a shape blurred by a Gaussian of `sigma` design units covers a point at signed
/// distance `distance` (the logistic form of the normal curve's integral).
fn blurred(distance: f32, sigma: f32) -> f32 {
    1.0 / (1.0 + (1.702 * distance / sigma.max(f32::EPSILON)).exp())
}

/// `rgb` at `alpha` over `below`, both straight (not premultiplied) RGBA.
fn over(below: [f32; 4], rgb: [f32; 3], alpha: f32) -> [f32; 4] {
    let alpha = alpha.clamp(0.0, 1.0);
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

/// One pixel of the icon whose centre is at the design point (`x`, `y`).
fn shade(x: f32, y: f32, units_per_pixel: f32, tune: Tune) -> [f32; 4] {
    let cover = |distance: f32| coverage(distance, units_per_pixel);
    // a blur never narrower than the pixel ramp, so a small size gets a smooth shadow too
    let soft = |distance: f32, sigma: f32| blurred(distance, sigma.max(0.5 * units_per_pixel));

    // the tile and its light
    let tile = cover(rounded_square(
        x - CENTER,
        y - CENTER,
        TILE_HALF,
        TILE_RADIUS,
    ));
    let along = ((x - TILE_LEFT) + (y - TILE_LEFT)) / (4.0 * TILE_HALF);
    let side = 2.0 * TILE_HALF;
    let glow_x = TILE_LEFT + GLOW_AT.0 * side;
    let glow_y = TILE_LEFT + GLOW_AT.1 * side;
    let glow = GLOW_ALPHA * (1.0 - (x - glow_x).hypot(y - glow_y) / (GLOW_REACH * side)).max(0.0);
    let mut pixel = over(
        [0.0; 4],
        mix(gradient(&TILE_STOPS, along), rgb(GLOW), glow),
        tile,
    );

    // everything else lies on the tile and is clipped to it
    let (a, b) = sticker_frame(x, y);
    let (sa, sb) = sticker_frame(x, y - SHADOW_DROP);
    let shadow = soft(sticker_distance(sa, sb, tune.cut), SHADOW_BLUR);
    pixel = over(pixel, rgb(SHADOW), SHADOW_ALPHA * shadow * tile);

    // the paper: its gradient runs across the sticker's box in its own frame
    let sticker = cover(sticker_distance(a, b, tune.cut)) * tile;
    let u = (a + STICKER_RADIUS) / (STICKER_RADIUS + tune.cut);
    let v = (b + STICKER_RADIUS) / (2.0 * STICKER_RADIUS);
    pixel = over(pixel, gradient(&PAPER_STOPS, (u + v) / 2.0), sticker);

    // the flap's shadow on the paper, then the flap
    let (fa, fb) = sticker_frame(x - FLAP_SHADOW_SHIFT.0, y - FLAP_SHADOW_SHIFT.1);
    let flap_shadow = soft(flap_distance(fa, fb, tune.cut, tune.bow), FLAP_SHADOW_BLUR);
    pixel = over(
        pixel,
        rgb(FLAP_SHADOW),
        FLAP_SHADOW_ALPHA * flap_shadow * sticker,
    );
    let flap = cover(flap_distance(a, b, tune.cut, tune.bow)) * tile;
    let rise = (FLAP_DARK_Y - y) / (FLAP_DARK_Y - FLAP_LIGHT_Y);
    pixel = over(
        pixel,
        gradient(&FLAP_STOPS, rise.min(tune.flap_light)),
        flap,
    );

    // the hinge: a thin line along the chord, as much of the pixel as the line's width covers
    // (a line thinner than a pixel only tints it)
    let width = HINGE_WIDTH;
    let across = ((width + units_per_pixel) / 2.0 - (a - tune.cut).abs())
        .clamp(0.0, width.min(units_per_pixel))
        / units_per_pixel;
    let hinge = across * cover(b.abs() - chord_half(tune.cut));
    over(pixel, rgb(HINGE), HINGE_ALPHA * hinge * tile)
}

/// The icon at `size` x `size` pixels.
pub fn draw(size: u32) -> RgbaImage {
    let units_per_pixel = SPACE / fl(size.max(1));
    let tune = tune(size);
    let mut img = Rgba32FImage::new(size, size);
    for py in 0..size {
        for px in 0..size {
            let x = (fl(px) + 0.5) * units_per_pixel;
            let y = (fl(py) + 0.5) * units_per_pixel;
            img.put_pixel(px, py, Rgba(shade(x, y, units_per_pixel, tune)));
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

    /// The pixel on the sticker's peel axis (the diagonal from the top left to the bottom right,
    /// through the sticker's centre) that holds the point `along` design units from the centre,
    /// toward the peel.
    fn on_the_axis(size: u32, along: f32) -> (u32, u32) {
        let design = 524.0 + along / std::f32::consts::SQRT_2;
        let p = pixel_holding(design * fl(size) / 1024.0, size);
        (p, p)
    }

    /// The index of the pixel that holds the position `x` (in pixels) on a row of `size`.
    fn pixel_holding(x: f32, size: u32) -> u32 {
        (0..size).find(|&p| fl(p + 1) > x).unwrap_or(size - 1)
    }

    /// The flap's colours: a light blue, never the tile's cobalt or the paper's cream.
    fn is_flap(px: Rgba<u8>) -> bool {
        let [r, g, b, a] = px.0;
        a == 255 && r >= 80 && b >= 200 && b > r.saturating_add(40) && g > r
    }

    /// The paper: a warm cream.
    fn is_paper(px: Rgba<u8>) -> bool {
        let [r, g, b, a] = px.0;
        a == 255 && r >= 200 && g >= 190 && b >= 150 && r >= b
    }

    /// The tile: cobalt.
    fn is_tile(px: Rgba<u8>) -> bool {
        let [r, _, b, a] = px.0;
        a == 255 && b >= 140 && b > r.saturating_add(80) && r < 90
    }

    /// The key pixels of the peel at 16, 32 and 1024 px: the corner of the tile is clear, a pixel
    /// just inside the sticker's top-left edge is paper, the middle of the flap (between the
    /// chord's midpoint and the tip of the curve) is the flap's light blue, and the cap the peel
    /// took off (past the chord) shows the cobalt tile.
    #[test]
    fn the_peel_edge_is_where_the_design_puts_it() {
        for size in [16, 32, 1024] {
            let img = draw(size);
            assert_eq!(
                img.get_pixel(0, 0).0[3],
                0,
                "{size}: the tile corner is clear"
            );

            // one pixel inside the top-left edge of the sticker (305 units from its centre)
            let edge = (524.0 - 305.0 / std::f32::consts::SQRT_2) * fl(size) / 1024.0;
            // the first pixel wholly past the edge, then one more
            let p = pixel_holding(edge, size) + 2;
            let paper = *img.get_pixel(p, p);
            assert!(is_paper(paper), "{size}: paper at ({p}, {p}) is {paper:?}");

            // the flap: the chord is 160 units from the centre, the curve's tip 36.75
            let (fx, fy) = on_the_axis(size, 100.0);
            let flap = *img.get_pixel(fx, fy);
            assert!(is_flap(flap), "{size}: flap at ({fx}, {fy}) is {flap:?}");

            // the peeled-off cap: between the chord (160) and the circle (305)
            let (tx, ty) = on_the_axis(size, 232.0);
            let tile = *img.get_pixel(tx, ty);
            assert!(is_tile(tile), "{size}: tile at ({tx}, {ty}) is {tile:?}");
        }
    }

    #[test]
    fn iconset_has_ten_files_of_the_right_sizes() {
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
    fn the_icon_is_a_rounded_square_with_a_sticker_and_is_reproducible() {
        let img = draw(256);
        assert_eq!((img.width(), img.height()), (256, 256));
        // the corner is outside the rounded square: transparent
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
        // the tile at its left edge is cobalt; the centre (the sticker) is paper
        let tile = *img.get_pixel(40, 128);
        let sticker = *img.get_pixel(128, 128);
        assert!(is_tile(tile), "{tile:?}");
        assert!(is_paper(sticker), "{sticker:?}");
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
