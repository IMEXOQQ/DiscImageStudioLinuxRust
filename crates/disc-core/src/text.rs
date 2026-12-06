use ab_glyph::{point, Font, FontArc, PxScale, ScaleFont};
use image::{Rgba, RgbaImage};

use crate::params::{TextLayout, TextStyle};

const FONT_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/NimbusSans-Regular.ttf",
    "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf",
    "/usr/share/fonts/gnu-free/FreeSans.ttf",
];

fn load_font() -> Result<FontArc, String> {
    for path in FONT_CANDIDATES {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(font) = FontArc::try_from_vec(bytes) {
                return Ok(font);
            }
        }
    }
    Err("Не найден подходящий системный шрифт для текстового слоя".into())
}

pub fn render_text(style: &TextStyle, dim: u32) -> Result<RgbaImage, String> {
    if style.text.trim().is_empty() {
        return Ok(RgbaImage::new(dim, dim));
    }
    if dim < 64 {
        return Err("Размер текстового растра должен быть не меньше 64 пикселей".into());
    }
    let radius_mm = style.radius_mm.clamp(1.0, 1000.0);
    let font_size_mm = style.font_size_mm.clamp(0.1, 100.0);
    let outer_mm = (radius_mm + font_size_mm * 1.5).max(10.0);
    let radius_px = radius_mm / outer_mm * dim as f64 * 0.5;
    let scale = PxScale::from((font_size_mm / outer_mm * dim as f64 * 0.5) as f32);
    let font = load_font()?;
    let scaled = font.as_scaled(scale);
    let spacing_px = style.letter_spacing_mm.max(-10.0) / outer_mm * dim as f64 * 0.5;
    let chars: Vec<char> = style.text.chars().collect();
    let advances: Vec<f64> = chars
        .iter()
        .map(|ch| scaled.h_advance(scaled.glyph_id(*ch)) as f64 + spacing_px)
        .collect();
    let mut image = RgbaImage::new(dim, dim);

    match style.layout {
        TextLayout::Straight => {
            let total_advance: f64 = advances.iter().sum();
            let mut pen_x = dim as f64 * 0.5 - total_advance * 0.5;
            let baseline = dim as f64 * 0.5
                - (scaled.ascent() + scaled.descent()) as f64 * 0.5;
            for (index, ch) in chars.iter().enumerate() {
                let glyph = scaled.glyph_id(*ch).with_scale_and_position(
                    scale,
                    point(pen_x as f32, baseline as f32),
                );
                if let Some(glyph) = scaled.outline_glyph(glyph) {
                    let bounds = glyph.px_bounds();
                    glyph.draw(|x, y, coverage| {
                        draw_coverage(
                            &mut image,
                            bounds.min.x as i32 + x as i32,
                            bounds.min.y as i32 + y as i32,
                            coverage,
                        );
                    });
                }
                pen_x += advances[index];
            }
        }
        TextLayout::Arc => {
            let direction = if style.clockwise { 1.0 } else { -1.0 };
            let center_angle = style.center_angle_deg.to_radians();
            let arc_span = style.arc_span_deg.clamp(0.0, 360.0).to_radians();
            let count = chars.len();
            let mut pen_x = 0.0;
            for (index, ch) in chars.into_iter().enumerate() {
                let id = scaled.glyph_id(ch);
                let advance = advances[index];
                let char_center_angle = if arc_span > 0.0 {
                    center_angle + direction * arc_span * (index as f64 + 0.5) / count as f64
                } else {
                    center_angle + direction * (pen_x + advance * 0.5) / radius_px
                };
                if let Some(glyph) = scaled.outline_glyph(id.with_scale(scale)) {
                    let bounds = glyph.px_bounds();
                    let glyph_x = pen_x + bounds.min.x as f64;
                    let glyph_y = bounds.min.y as f64;
                    glyph.draw(|x, y, coverage| {
                        let local_x = glyph_x + x as f64 - advance * 0.5;
                        let local_y = glyph_y + y as f64;
                        let angle = char_center_angle + direction * local_x / radius_px;
                        let radial = radius_px - local_y;
                        let x_mm = radial * angle.cos() / (dim as f64 * 0.5) * outer_mm;
                        let y_mm = radial * angle.sin() / (dim as f64 * 0.5) * outer_mm;
                        let px = ((x_mm / outer_mm * 0.5 + 0.5) * dim as f64).round() as i32;
                        let py = ((y_mm / outer_mm * 0.5 + 0.5) * dim as f64).round() as i32;
                        draw_coverage(&mut image, px, py, coverage);
                    });
                }
                pen_x += advance;
            }
        }
    }
    Ok(image)
}

fn draw_coverage(image: &mut RgbaImage, x: i32, y: i32, coverage: f32) {
    if coverage <= 0.001 || x < 0 || y < 0 || x >= image.width() as i32 || y >= image.height() as i32 {
        return;
    }
    let pixel = image.get_pixel_mut(x as u32, y as u32);
    let alpha = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
    if alpha > pixel[3] {
        *pixel = Rgba([0, 0, 0, alpha]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_and_arc_text_render_and_serialize() {
        let mut style = TextStyle {
            text: "TEST".into(),
            ..Default::default()
        };
        assert_eq!(style.layout, TextLayout::Straight);
        let straight = render_text(&style, 512).unwrap();
        assert!(straight.pixels().any(|pixel| pixel[3] > 0));

        let layer = crate::params::ImageLayer {
            id: "text-1".into(),
            name: "TEST".into(),
            image_path: "text://text-1".into(),
            text: Some(style.clone()),
            ..Default::default()
        };
        let json = serde_json::to_string(&layer).unwrap();
        let restored: crate::params::ImageLayer = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.text.as_ref().unwrap().text, "TEST");
        assert_eq!(restored.text.unwrap().layout, TextLayout::Straight);

        style.layout = TextLayout::Arc;
        let arc = render_text(&style, 512).unwrap();
        assert!(arc.pixels().any(|pixel| pixel[3] > 0));
        assert_ne!(straight.into_raw(), arc.into_raw());
    }

    #[test]
    fn arc_text_keeps_glyph_top_toward_outer_rim() {
        let style = TextStyle {
            text: "T".into(),
            layout: TextLayout::Arc,
            center_angle_deg: -90.0,
            arc_span_deg: 0.0,
            ..Default::default()
        };
        let image = render_text(&style, 512).unwrap();
        let baseline_y = 256.0 - 48.0 / 57.0 * 256.0;
        let max_y = image
            .enumerate_pixels()
            .filter(|(_, _, pixel)| pixel[3] > 0)
            .map(|(_, y, _)| y)
            .max()
            .unwrap();
        assert!(
            max_y as f64 <= baseline_y + 2.0,
            "glyph extends below its baseline: max_y={max_y}, baseline_y={baseline_y}"
        );
    }

    #[test]
    fn legacy_text_without_layout_remains_arc() {
        let layer = crate::params::ImageLayer {
            image_path: "radial-text://legacy".into(),
            text: Some(TextStyle {
                layout: TextLayout::Arc,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut json = serde_json::to_value(&layer).unwrap();
        json["text"].as_object_mut().unwrap().remove("layout");
        let restored: crate::params::ImageLayer = serde_json::from_value(json).unwrap();
        assert_eq!(restored.text.unwrap().layout, TextLayout::Arc);
    }
}
