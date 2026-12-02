//! The tray / menu bar icon, drawn at run time: the quota ring around the initials of the active account, plus on
//! macOS the usage ("100 %") drawn in the same image, in Inter, so that it looks exactly like the mockup (a native
//! title would be drawn in the system font).
//!
//! Geometry copied from the mockup's `ring()` (design/mockup.html): a 16-unit box, ring radius 7.1, stroke 1.4,
//! track at 28 % opacity, arc from the top clockwise with round caps, letter in Inter 700 at 8.6 units centred on
//! the "central" baseline; title in Inter 500 at 13 units, 5 units after the ring, centred in a 22-unit item.

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use tiny_skia::{Color, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

const INTER_BOLD: &[u8] = include_bytes!("../fonts/inter-700-tray.ttf");
const INTER_MEDIUM: &[u8] = include_bytes!("../fonts/inter-500-tray.ttf");

/// The macOS status bar shows an icon 18 points high (tray-icon scales the image to that height).
pub const MAC_HEIGHT: f32 = 18.0;
const RING: f32 = 16.0;
const RADIUS: f32 = 7.1;
const STROKE: f32 = 1.4;
const TRACK_ALPHA: f32 = 0.28;
const GAP: f32 = 5.0;
const LETTER_SIZE: f32 = 8.6;
const TITLE_SIZE: f32 = 13.0;

pub struct Art {
    /// Straight (not premultiplied) RGBA.
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Width of a text run in pixels at `size` pixels per em (advances plus kerning, like a browser).
fn text_width(font: &FontRef<'_>, size: f32, text: &str) -> f32 {
    let scaled = font.as_scaled(em_scale(font, size));
    let mut width = 0.0;
    let mut previous = None;
    for c in text.chars() {
        let id = font.glyph_id(c);
        if let Some(p) = previous {
            width += scaled.kern(p, id);
        }
        width += scaled.h_advance(id);
        previous = Some(id);
    }
    width
}

/// ab_glyph scales by the font height (ascent - descent); CSS sizes are in em.
fn em_scale(font: &FontRef<'_>, size: f32) -> PxScale {
    let units = font.units_per_em().unwrap_or(2048.0);
    PxScale::from(size * font.height_unscaled() / units)
}

fn ascent_descent_em(font: &FontRef<'_>) -> (f32, f32) {
    let units = font.units_per_em().unwrap_or(2048.0);
    (font.ascent_unscaled() / units, -font.descent_unscaled() / units)
}

/// Draws `text` with its left edge at `x` and its alphabetic baseline at `baseline`, alpha-blended in `color`.
fn draw_text(pixmap: &mut Pixmap, font: &FontRef<'_>, size: f32, text: &str, x: f32, baseline: f32, color: [u8; 3]) {
    let scale = em_scale(font, size);
    let scaled = font.as_scaled(scale);
    let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
    let data = pixmap.data_mut();
    let mut pen = x;
    let mut previous = None;
    for c in text.chars() {
        let id = font.glyph_id(c);
        if let Some(p) = previous {
            pen += scaled.kern(p, id);
        }
        let glyph = id.with_scale_and_position(scale, ab_glyph::point(pen, baseline));
        pen += scaled.h_advance(id);
        previous = Some(id);
        let Some(outlined) = font.outline_glyph(glyph) else {
            continue;
        };
        let bounds = outlined.px_bounds();
        outlined.draw(|gx, gy, coverage| {
            let px = bounds.min.x as i32 + gx as i32;
            let py = bounds.min.y as i32 + gy as i32;
            if px < 0 || py < 0 || px >= w || py >= h {
                return;
            }
            let a = coverage.clamp(0.0, 1.0);
            let i = ((py * w + px) * 4) as usize;
            // Source-over in premultiplied space.
            for (k, channel) in color.iter().enumerate() {
                let src = f32::from(*channel) * a;
                data[i + k] = (src + f32::from(data[i + k]) * (1.0 - a)).round() as u8;
            }
            data[i + 3] = (255.0 * a + f32::from(data[i + 3]) * (1.0 - a)).round() as u8;
        });
    }
}

fn ring_paths(cx: f32, cy: f32, radius: f32, fraction: f32) -> (Option<tiny_skia::Path>, Option<tiny_skia::Path>) {
    let track = PathBuilder::from_circle(cx, cy, radius);
    let arc = if fraction <= 0.0 {
        None
    } else {
        let mut pb = PathBuilder::new();
        // One segment per degree: smooth at icon sizes, and no arc primitive is needed.
        let steps = ((360.0 * fraction).ceil() as usize).max(1);
        for i in 0..=steps {
            let t = fraction * i as f32 / steps as f32;
            let angle = -std::f32::consts::PI / 2.0 + t * std::f32::consts::TAU;
            let (x, y) = (cx + radius * angle.cos(), cy + radius * angle.sin());
            if i == 0 {
                pb.move_to(x, y);
            } else {
                pb.line_to(x, y);
            }
        }
        if fraction >= 1.0 {
            pb.close();
        }
        pb.finish()
    };
    (track, arc)
}

/// Draws the icon. `scale` = pixels per point (2 on a Retina screen), `color` = the glyph colour (black for a
/// macOS template image, which the system tints; the taskbar text colour on Windows).
pub fn draw(initials: &str, percent: u32, title: Option<&str>, scale: f32, color: [u8; 3]) -> Art {
    let bold = FontRef::try_from_slice(INTER_BOLD).expect("embedded font");
    let medium = FontRef::try_from_slice(INTER_MEDIUM).expect("embedded font");
    let height_pt = if title.is_some() { MAC_HEIGHT } else { RING };
    let title_w = title.map(|t| text_width(&medium, TITLE_SIZE, t)).unwrap_or(0.0);
    let width_pt = if title.is_some() { RING + GAP + title_w } else { RING };
    let width = (width_pt * scale).ceil().max(1.0) as u32;
    let height = (height_pt * scale).round().max(1.0) as u32;
    let mut pixmap = Pixmap::new(width, height).expect("non-empty icon");

    // Ring, vertically centred in the image.
    let top = (height_pt - RING) / 2.0;
    let (cx, cy) = (8.0 * scale, (top + 8.0) * scale);
    let stroke = Stroke {
        width: STROKE * scale,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    let (track, arc) = ring_paths(cx, cy, RADIUS * scale, percent.min(100) as f32 / 100.0);
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    if let Some(track) = track {
        paint.set_color(Color::from_rgba8(
            color[0],
            color[1],
            color[2],
            (TRACK_ALPHA * 255.0).round() as u8,
        ));
        pixmap.stroke_path(&track, &paint, &stroke, Transform::identity(), None);
    }
    if let Some(arc) = arc {
        paint.set_color(Color::from_rgba8(color[0], color[1], color[2], 255));
        pixmap.stroke_path(&arc, &paint, &stroke, Transform::identity(), None);
    }

    // Initials, centred on the "central" baseline of SVG: the middle of the ascent-descent box. As WebKit draws the
    // mockup: ascent and descent rounded to whole pixels at the drawn size, then the baseline snapped to a pixel
    // (measured on the parity bench: the exact position sits 0.75 px higher at scale 2).
    if !initials.is_empty() {
        let size = LETTER_SIZE;
        let (asc, desc) = ascent_descent_em(&bold);
        let px = size * scale;
        let baseline = (cy + ((asc * px).round() - (desc * px).round()) / 2.0).round();
        let w = text_width(&bold, size, initials);
        draw_text(&mut pixmap, &bold, px, initials, cx - w / 2.0 * scale, baseline, color);
    }

    // Title, its line box (ascent + descent) centred on the ring like a flex row with align-items: center.
    if let Some(title) = title {
        // As WebKit lays out a line of `line-height: normal`: ascent and descent rounded to whole CSS pixels, the line
        // box centred, the baseline on a whole pixel (measured on the parity bench against WKWebView).
        let (asc, desc) = ascent_descent_em(&medium);
        let (asc, desc) = ((asc * TITLE_SIZE).round(), (desc * TITLE_SIZE).round());
        let baseline = (height_pt - (asc + desc)) / 2.0 + asc;
        draw_text(
            &mut pixmap,
            &medium,
            TITLE_SIZE * scale,
            title,
            (RING + GAP) * scale,
            (baseline * scale).round(),
            color,
        );
    }

    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    Art { rgba, width, height }
}

/// PNG of the icon, for the parity bench.
pub fn to_png(art: &Art) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, art.width, art.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(&art.rgba).expect("png data");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(art: &Art, x: u32, y: u32) -> u8 {
        art.rgba[((y * art.width + x) * 4 + 3) as usize]
    }

    #[test]
    fn the_mac_icon_is_18_points_high_and_carries_the_title() {
        let art = draw("SP", 100, Some("100\u{202F}%"), 2.0, [0, 0, 0]);
        assert_eq!(art.height, 36);
        assert!(art.width > 32 + 10 + 40, "ring, gap and text: {}", art.width);
        // Something is drawn right of the ring: the title.
        let inked = (42..art.width).any(|x| (0..art.height).any(|y| alpha_at(&art, x, y) > 128));
        assert!(inked);
    }

    #[test]
    fn the_ring_follows_the_usage() {
        let empty = draw("", 0, None, 2.0, [0, 0, 0]);
        let full = draw("", 100, None, 2.0, [0, 0, 0]);
        assert_eq!((empty.width, empty.height), (32, 32));
        // Top of the ring (12 o'clock): track only when empty, full arc when at 100 %.
        let top = (16, 2);
        assert!(alpha_at(&empty, top.0, top.1) < 100);
        assert!(alpha_at(&full, top.0, top.1) > 200);
    }

    #[test]
    fn png_encodes() {
        let png = to_png(&draw("C", 19, None, 1.0, [17, 17, 20]));
        assert_eq!(&png[1..4], b"PNG");
    }
}
