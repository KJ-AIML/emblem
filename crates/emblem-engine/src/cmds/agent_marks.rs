//! Host-drawn set-of-marks PNG renderer and element cropper (ADR-009 Slice 1f).
//!
//! Renders bounding boxes and ref-id badges directly onto PNG bytes in Rust using a built-in 5x7
//! pixel bitmap font (`0-9`, `e`, `f`, `:`). Nothing is ever injected into the page DOM.

use std::io::Cursor;

use image::{ImageError, ImageFormat, ImageReader, Limits, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

const AGENT_MARKS_JS: &str = include_str!("agent_marks.js");

/// Hard cap on marks drawn onto one screenshot (R1).
pub const MAX_SCREENSHOT_MARKS: usize = 200;

/// Maximum decoded PNG width in pixels (R1).
pub const MAX_DECODE_WIDTH: u32 = 8_192;

/// Maximum decoded PNG height in pixels (R1).
pub const MAX_DECODE_HEIGHT: u32 = 16_384;

/// Maximum decoded PNG buffer allocation in bytes (192 MiB, R1).
pub const MAX_DECODE_ALLOC_BYTES: u64 = 192 * 1024 * 1024;

/// Error message returned when a screenshot exceeds the bounded PNG decode limits.
pub const SCREENSHOT_TOO_LARGE_MESSAGE: &str =
    "screenshot too large to mark; use ref_id or a smaller viewport";

/// High-contrast border and badge background color (`#DC2626`, red-600).
pub const MARK_COLOR: Rgba<u8> = Rgba([220, 38, 38, 255]);

/// High-contrast label text color (pure white).
pub const MARK_TEXT_COLOR: Rgba<u8> = Rgba([255, 255, 255, 255]);

/// Bounding rectangle of one snapshot ref in CSS viewport coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkRect {
    pub ref_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Parsed payload returned by `agent_marks_script`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarksPayload {
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub marks: Vec<MarkRect>,
    pub target: Option<MarkRect>,
}

/// Builds the isolated-world JavaScript invocation that collects visible ref bounding boxes
/// (and/or a single target element's rect) without mutating the DOM.
pub fn agent_marks_script(marks: bool, ref_id: Option<&str>) -> String {
    let opts = serde_json::json!({
        "marks": marks,
        "refId": ref_id,
    });
    format!("({AGENT_MARKS_JS})({opts})")
}

/// Parses the JSON string returned by `agent_marks_script`.
pub fn parse_agent_marks_payload(raw: &str) -> Result<MarksPayload, String> {
    #[derive(Deserialize)]
    struct ErrPayload {
        error: String,
    }
    if let Ok(e) = serde_json::from_str::<ErrPayload>(raw) {
        return Err(e.error);
    }
    serde_json::from_str::<MarksPayload>(raw).map_err(|e| format!("invalid marks payload: {e}"))
}

fn decode_png_bounded(png_bytes: &[u8]) -> Result<RgbaImage, String> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_WIDTH);
    limits.max_image_height = Some(MAX_DECODE_HEIGHT);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);

    let mut reader = ImageReader::with_format(Cursor::new(png_bytes), ImageFormat::Png);
    reader.limits(limits);
    let dyn_img = reader.decode().map_err(|e| match e {
        ImageError::Limits(_) => SCREENSHOT_TOO_LARGE_MESSAGE.to_owned(),
        other => format!("decode png: {other}"),
    })?;
    Ok(dyn_img.to_rgba8())
}

/// Renders set-of-marks bounding boxes and ref-id badges onto `png_bytes` in Rust.
pub fn render_marks_on_png(
    png_bytes: &[u8],
    marks: &[MarkRect],
    viewport_width: f64,
    viewport_height: f64,
) -> Result<Vec<u8>, String> {
    let mut img = decode_png_bounded(png_bytes)?;
    draw_marks(&mut img, marks, viewport_width, viewport_height);
    encode_png(&img)
}

/// Crops `png_bytes` to the CSS viewport rectangle `rect`, scaling for Retina/HiDPI DPR.
pub fn crop_png_to_rect(
    png_bytes: &[u8],
    rect: &MarkRect,
    viewport_width: f64,
    viewport_height: f64,
) -> Result<Vec<u8>, String> {
    let img = decode_png_bounded(png_bytes)?;
    let (img_w, img_h) = img.dimensions();
    if img_w == 0 || img_h == 0 {
        return Err("empty screenshot image".to_owned());
    }
    let (sx, sy) = scale_factors(img_w, img_h, viewport_width, viewport_height);
    let x0 = clamp_coord(rect.x * sx, img_w.saturating_sub(1));
    let y0 = clamp_coord(rect.y * sy, img_h.saturating_sub(1));
    let x1 = clamp_coord((rect.x + rect.width) * sx, img_w).max(x0.saturating_add(1).min(img_w));
    let y1 = clamp_coord((rect.y + rect.height) * sy, img_h).max(y0.saturating_add(1).min(img_h));
    let cw = x1.saturating_sub(x0).max(1);
    let ch = y1.saturating_sub(y0).max(1);
    let cropped = image::imageops::crop_imm(&img, x0, y0, cw, ch).to_image();
    encode_png(&cropped)
}

fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .map_err(|e| format!("encode png: {e}"))?;
    Ok(out)
}

fn scale_factors(img_w: u32, img_h: u32, vw: f64, vh: f64) -> (f64, f64) {
    let sx = if vw.is_finite() && vw > 0.0 {
        f64::from(img_w) / vw
    } else {
        1.0
    };
    let sy = if vh.is_finite() && vh > 0.0 {
        f64::from(img_h) / vh
    } else {
        1.0
    };
    (sx, sy)
}

fn clamp_coord(val: f64, max: u32) -> u32 {
    if !val.is_finite() || val <= 0.0 {
        return 0;
    }
    if val >= f64::from(max) {
        return max;
    }
    let target = val.round();
    let mut lo = 0_u32;
    let mut hi = max;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if f64::from(mid) < target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn draw_marks(img: &mut RgbaImage, marks: &[MarkRect], vw: f64, vh: f64) {
    let (img_w, img_h) = img.dimensions();
    if img_w == 0 || img_h == 0 {
        return;
    }
    let (sx, sy) = scale_factors(img_w, img_h, vw, vh);
    let dpr = if sx >= 1.75 { 2_u32 } else { 1_u32 };
    let border = dpr.saturating_mul(2);

    for mark in marks.iter().take(MAX_SCREENSHOT_MARKS) {
        if !mark.x.is_finite()
            || !mark.y.is_finite()
            || !mark.width.is_finite()
            || !mark.height.is_finite()
            || mark.width <= 0.0
            || mark.height <= 0.0
        {
            continue;
        }
        let x0 = clamp_coord(mark.x * sx, img_w);
        let y0 = clamp_coord(mark.y * sy, img_h);
        let x1 = clamp_coord((mark.x + mark.width) * sx, img_w);
        let y1 = clamp_coord((mark.y + mark.height) * sy, img_h);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        draw_rect_border(img, x0, y0, x1, y1, border, MARK_COLOR);
        draw_badge(img, x0, y0, &mark.ref_id, dpr);
    }
}

fn draw_rect_border(
    img: &mut RgbaImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    thickness: u32,
    color: Rgba<u8>,
) {
    let (w, h) = img.dimensions();
    let t = thickness.max(1);
    // Top and bottom edges
    for dy in 0..t {
        let yt = y0.saturating_add(dy);
        let yb = y1.saturating_sub(1).saturating_sub(dy);
        for x in x0..x1.min(w) {
            if yt < h {
                img.put_pixel(x, yt, color);
            }
            if yb < h {
                img.put_pixel(x, yb, color);
            }
        }
    }
    // Left and right edges
    for dx in 0..t {
        let xl = x0.saturating_add(dx);
        let xr = x1.saturating_sub(1).saturating_sub(dx);
        for y in y0..y1.min(h) {
            if xl < w {
                img.put_pixel(xl, y, color);
            }
            if xr < w {
                img.put_pixel(xr, y, color);
            }
        }
    }
}

fn draw_badge(img: &mut RgbaImage, anchor_x: u32, anchor_y: u32, label: &str, scale: u32) {
    let (img_w, img_h) = img.dimensions();
    let glyphs: Vec<&[u8; 7]> = label.bytes().filter_map(glyph_5x7).collect();
    if glyphs.is_empty() {
        return;
    }
    let s = scale.max(1);
    let pad = s.saturating_mul(2);
    let char_w = 5_u32.saturating_mul(s);
    let gap = s;
    let glyph_count = u32::try_from(glyphs.len()).unwrap_or(1);
    let text_w = glyph_count
        .saturating_mul(char_w)
        .saturating_add(glyph_count.saturating_sub(1).saturating_mul(gap));
    let text_h = 7_u32.saturating_mul(s);
    let badge_w = text_w.saturating_add(pad.saturating_mul(2));
    let badge_h = text_h.saturating_add(pad.saturating_mul(2));

    let bx = anchor_x.min(img_w.saturating_sub(badge_w));
    let by = anchor_y.min(img_h.saturating_sub(badge_h));

    // Fill badge background
    for y in by..by.saturating_add(badge_h).min(img_h) {
        for x in bx..bx.saturating_add(badge_w).min(img_w) {
            img.put_pixel(x, y, MARK_COLOR);
        }
    }

    // Draw each 5x7 glyph scaled by `s`
    let mut cursor_x = bx.saturating_add(pad);
    let text_y = by.saturating_add(pad);
    for bitmap in glyphs {
        for (row_idx, &row_bits) in bitmap.iter().enumerate() {
            let row_u = u32::try_from(row_idx).unwrap_or(0);
            for col in 0..5_u32 {
                if (row_bits & (1 << (4 - col))) != 0 {
                    let px = cursor_x.saturating_add(col.saturating_mul(s));
                    let py = text_y.saturating_add(row_u.saturating_mul(s));
                    for dy in 0..s {
                        for dx in 0..s {
                            let fx = px.saturating_add(dx);
                            let fy = py.saturating_add(dy);
                            if fx < img_w && fy < img_h {
                                img.put_pixel(fx, fy, MARK_TEXT_COLOR);
                            }
                        }
                    }
                }
            }
        }
        cursor_x = cursor_x.saturating_add(char_w).saturating_add(gap);
    }
}

/// 5×7 pixel bitmaps (MSB = leftmost column, 5 bits wide) for ref-id characters (`0-9`, `e`, `f`, `:`).
fn glyph_5x7(ch: u8) -> Option<&'static [u8; 7]> {
    static G_0: [u8; 7] = [
        0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
    ];
    static G_1: [u8; 7] = [
        0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ];
    static G_2: [u8; 7] = [
        0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
    ];
    static G_3: [u8; 7] = [
        0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
    ];
    static G_4: [u8; 7] = [
        0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
    ];
    static G_5: [u8; 7] = [
        0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
    ];
    static G_6: [u8; 7] = [
        0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110,
    ];
    static G_7: [u8; 7] = [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
    ];
    static G_8: [u8; 7] = [
        0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
    ];
    static G_9: [u8; 7] = [
        0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
    ];
    static G_E: [u8; 7] = [
        0b00000, 0b00000, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110,
    ];
    static G_F: [u8; 7] = [
        0b00110, 0b01001, 0b01000, 0b11100, 0b01000, 0b01000, 0b01000,
    ];
    static G_COLON: [u8; 7] = [
        0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000,
    ];

    match ch {
        b'0' => Some(&G_0),
        b'1' => Some(&G_1),
        b'2' => Some(&G_2),
        b'3' => Some(&G_3),
        b'4' => Some(&G_4),
        b'5' => Some(&G_5),
        b'6' => Some(&G_6),
        b'7' => Some(&G_7),
        b'8' => Some(&G_8),
        b'9' => Some(&G_9),
        b'e' | b'E' => Some(&G_E),
        b'f' | b'F' => Some(&G_F),
        b':' => Some(&G_COLON),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn white_png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]));
        encode_png(&img).expect("encode white png")
    }

    #[test]
    fn renders_border_and_label_badge_without_touching_outside_pixels() {
        let base = white_png(200, 120);
        let marks = vec![MarkRect {
            ref_id: "e1".to_owned(),
            x: 20.0,
            y: 30.0,
            width: 80.0,
            height: 40.0,
        }];
        let out = render_marks_on_png(&base, &marks, 200.0, 120.0).expect("render marks");
        let img = image::load_from_memory_with_format(&out, ImageFormat::Png)
            .expect("decode marked png")
            .to_rgba8();

        // Outside the box: untouched white
        assert_eq!(*img.get_pixel(5, 5), Rgba([255, 255, 255, 255]));
        assert_eq!(*img.get_pixel(150, 100), Rgba([255, 255, 255, 255]));

        // Box border: red MARK_COLOR
        assert_eq!(*img.get_pixel(60, 30), MARK_COLOR);
        assert_eq!(*img.get_pixel(60, 69), MARK_COLOR);
        assert_eq!(*img.get_pixel(20, 50), MARK_COLOR);
        assert_eq!(*img.get_pixel(99, 50), MARK_COLOR);

        // Badge at top-left (20, 30): contains both MARK_COLOR background and white glyph pixels
        let mut red_count = 0;
        let mut white_count = 0;
        for y in 30..41 {
            for x in 20..35 {
                let p = *img.get_pixel(x, y);
                if p == MARK_COLOR {
                    red_count += 1;
                } else if p == MARK_TEXT_COLOR {
                    white_count += 1;
                }
            }
        }
        assert!(red_count > 20, "expected badge background pixels");
        assert!(white_count > 10, "expected white glyph pixels for 'e1'");
    }

    #[test]
    fn scales_coordinates_for_retina_dpr_and_crops_element() {
        // 2x Retina image: 400x240 image for 200x120 CSS viewport
        let base = white_png(400, 240);
        let rect = MarkRect {
            ref_id: "f1:e2".to_owned(),
            x: 50.0,
            y: 25.0,
            width: 60.0,
            height: 30.0,
        };
        let marked = render_marks_on_png(&base, std::slice::from_ref(&rect), 200.0, 120.0)
            .expect("render 2x marks");
        let img = image::load_from_memory_with_format(&marked, ImageFormat::Png)
            .expect("decode 2x")
            .to_rgba8();
        // CSS (50, 25) -> pixel (100, 50)
        assert_eq!(*img.get_pixel(140, 50), MARK_COLOR);
        assert_eq!(*img.get_pixel(10, 10), Rgba([255, 255, 255, 255]));

        let cropped_bytes =
            crop_png_to_rect(&marked, &rect, 200.0, 120.0).expect("crop 2x element");
        let cropped = image::load_from_memory_with_format(&cropped_bytes, ImageFormat::Png)
            .expect("decode crop")
            .to_rgba8();
        assert_eq!(cropped.dimensions(), (120, 60));
    }

    #[test]
    fn refuses_png_exceeding_decode_dimension_limits() {
        // 9000x1 PNG compresses to ~100 bytes on disk but exceeds MAX_DECODE_WIDTH (8192).
        let wide = white_png(MAX_DECODE_WIDTH + 1, 1);
        let mark = MarkRect {
            ref_id: "e1".to_owned(),
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 1.0,
        };
        let err_mark =
            render_marks_on_png(&wide, std::slice::from_ref(&mark), 9000.0, 1.0).unwrap_err();
        assert_eq!(err_mark, SCREENSHOT_TOO_LARGE_MESSAGE);

        let err_crop = crop_png_to_rect(&wide, &mark, 9000.0, 1.0).unwrap_err();
        assert_eq!(err_crop, SCREENSHOT_TOO_LARGE_MESSAGE);

        // Normal Retina screenshot (2880x1800) decodes and marks cleanly.
        let retina = white_png(2880, 1800);
        let ok = render_marks_on_png(&retina, std::slice::from_ref(&mark), 1440.0, 900.0);
        assert!(ok.is_ok(), "normal Retina screenshot should mark: {ok:?}");
    }
}
