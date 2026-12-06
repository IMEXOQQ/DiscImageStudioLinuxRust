use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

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

#[derive(Debug, Clone)]
pub struct SystemFont {
    pub name: String,
    pub path: PathBuf,
}

pub fn system_fonts() -> &'static [SystemFont] {
    static FONTS: OnceLock<Vec<SystemFont>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut paths = Vec::new();
        for root in [PathBuf::from("/usr/share/fonts"), PathBuf::from("/usr/local/share/fonts")] {
            collect_font_files(&root, 0, &mut paths);
        }
        if let Some(home) = dirs::home_dir() {
            collect_font_files(&home.join(".local/share/fonts"), 0, &mut paths);
        }
        for candidate in FONT_CANDIDATES {
            let path = PathBuf::from(candidate);
            if path.is_file() {
                paths.push(path);
            }
        }
        paths.sort();
        paths.dedup();
        let mut fonts: Vec<SystemFont> = paths
            .into_iter()
            .map(|path| {
                let name = path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("Font")
                    .replace(['_', '-'], " ");
                SystemFont { name, path }
            })
            .collect();
        fonts.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
        fonts
    })
}

fn collect_font_files(root: &Path, depth: usize, output: &mut Vec<PathBuf>) {
    if depth > 5 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_font_files(&path, depth + 1, output);
        } else if file_type.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| matches!(extension.to_ascii_lowercase().as_str(), "ttf" | "otf"))
        {
            output.push(path);
        }
    }
}

fn load_font(style: &TextStyle) -> Result<FontArc, String> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, FontArc>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut candidates = Vec::new();
    if let Some(path) = style.font_path.as_ref() {
        candidates.push(PathBuf::from(path));
    }
    candidates.extend(FONT_CANDIDATES.iter().map(PathBuf::from));
    candidates.extend(system_fonts().iter().map(|font| font.path.clone()));

    for path in candidates {
        if let Some(font) = cache.lock().ok().and_then(|cache| cache.get(&path).cloned()) {
            return Ok(font);
        }
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(font) = FontArc::try_from_vec(bytes) {
                if let Ok(mut cache) = cache.lock() {
                    cache.insert(path, font.clone());
                }
                return Ok(font);
            }
        }
    }
    Err("Не найден подходящий системный шрифт для текстового слоя".into())
}

struct TextMetrics {
    font: FontArc,
    outer_mm: f64,
    radius_px: f64,
    scale: PxScale,
    letter_spacing_px: f64,
    word_spacing_px: f64,
    line_spacing_px: f64,
}

fn text_metrics(style: &TextStyle, dim: u32) -> Result<TextMetrics, String> {
    let radius_mm = style.radius_mm.clamp(1.0, 1000.0);
    let font_size_mm = style.font_size_mm.clamp(0.1, 100.0);
    let outer_mm = (radius_mm + font_size_mm * 1.5).max(10.0);
    Ok(TextMetrics {
        font: load_font(style)?,
        outer_mm,
        radius_px: radius_mm / outer_mm * dim as f64 * 0.5,
        scale: PxScale::from((font_size_mm / outer_mm * dim as f64 * 0.5) as f32),
        letter_spacing_px: style.letter_spacing_mm.max(-10.0) / outer_mm * dim as f64 * 0.5,
        word_spacing_px: style.word_spacing_mm.max(-10.0) / outer_mm * dim as f64 * 0.5,
        line_spacing_px: style.line_spacing_mm.max(-100.0) / outer_mm * dim as f64 * 0.5,
    })
}

fn glyph_advances<F: Font, S: ScaleFont<F>>(
    scaled: &S,
    text: &str,
    letter_spacing_px: f64,
    word_spacing_px: f64,
) -> Vec<f64> {
    text.chars()
        .map(|ch| {
            let word = if ch.is_whitespace() { word_spacing_px } else { 0.0 };
            scaled.h_advance(scaled.glyph_id(ch)) as f64 + letter_spacing_px + word
        })
        .collect()
}

pub fn automatic_arc_span_deg(style: &TextStyle) -> Result<f64, String> {
    if style.text.trim().is_empty() {
        return Ok(0.0);
    }
    let metrics = text_metrics(style, 1024)?;
    let scaled = metrics.font.as_scaled(metrics.scale);
    let text = style.text.replace(['\n', '\r'], " ");
    let advances = glyph_advances(
        &scaled,
        &text,
        metrics.letter_spacing_px,
        metrics.word_spacing_px,
    );
    let total: f64 = advances.iter().sum();
    Ok((total / metrics.radius_px).to_degrees())
}

pub fn render_text(style: &TextStyle, dim: u32) -> Result<RgbaImage, String> {
    if style.text.trim().is_empty() {
        return Ok(RgbaImage::new(dim, dim));
    }
    if dim < 64 {
        return Err("Размер текстового растра должен быть не меньше 64 пикселей".into());
    }
    let metrics = text_metrics(style, dim)?;
    let scaled = metrics.font.as_scaled(metrics.scale);
    let mut image = RgbaImage::new(dim, dim);

    match style.layout {
        TextLayout::Straight => {
            let lines: Vec<&str> = style.text.split('\n').collect();
            let line_height = scaled.height() as f64;
            let total_height = line_height * lines.len() as f64
                + metrics.line_spacing_px * lines.len().saturating_sub(1) as f64;
            let mut baseline = dim as f64 * 0.5 - total_height * 0.5 + scaled.ascent() as f64;
            for line in lines {
                let advances = glyph_advances(
                    &scaled,
                    line,
                    metrics.letter_spacing_px,
                    metrics.word_spacing_px,
                );
                let total_advance: f64 = advances.iter().sum();
                let mut pen_x = dim as f64 * 0.5 - total_advance * 0.5;
                for (index, ch) in line.chars().enumerate() {
                    let glyph = scaled.glyph_id(ch).with_scale_and_position(
                        metrics.scale,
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
                baseline += line_height + metrics.line_spacing_px;
            }
        }
        TextLayout::Arc => {
            let direction = if style.clockwise { 1.0 } else { -1.0 };
            let center_angle = style.center_angle_deg.to_radians();
            let arc_span = style.arc_span_deg.clamp(0.0, 360.0).to_radians();
            let text = style.text.replace(['\n', '\r'], " ");
            let chars: Vec<char> = text.chars().collect();
            let advances = glyph_advances(
                &scaled,
                &text,
                metrics.letter_spacing_px,
                metrics.word_spacing_px,
            );
            let count = chars.len();
            let mut pen_x = 0.0;
            for (index, ch) in chars.into_iter().enumerate() {
                let id = scaled.glyph_id(ch);
                let advance = advances[index];
                let char_center_angle = if arc_span > 0.0 {
                    center_angle + direction * arc_span * (index as f64 + 0.5) / count as f64
                } else {
                    center_angle + direction * (pen_x + advance * 0.5) / metrics.radius_px
                };
                if let Some(glyph) = scaled.outline_glyph(id.with_scale(metrics.scale)) {
                    let bounds = glyph.px_bounds();
                    let glyph_x = pen_x + bounds.min.x as f64;
                    let glyph_y = bounds.min.y as f64;
                    glyph.draw(|x, y, coverage| {
                        let local_x = glyph_x + x as f64 - advance * 0.5;
                        let local_y = glyph_y + y as f64;
                        let angle = char_center_angle + direction * local_x / metrics.radius_px;
                        let radial = metrics.radius_px - local_y;
                        let x_mm = radial * angle.cos() / (dim as f64 * 0.5) * metrics.outer_mm;
                        let y_mm = radial * angle.sin() / (dim as f64 * 0.5) * metrics.outer_mm;
                        let px = ((x_mm / metrics.outer_mm * 0.5 + 0.5) * dim as f64).round() as i32;
                        let py = ((y_mm / metrics.outer_mm * 0.5 + 0.5) * dim as f64).round() as i32;
                        draw_coverage(&mut image, px, py, coverage);
                    });
                }
                pen_x += advance;
            }
        }
    }
    Ok(image)
}

pub struct TextRaster {
    pub image: RgbaImage,
    pub outer_mm: f64,
    pub source_dim: u32,
    pub content_bounds: Option<(u32, u32, u32, u32)>,
}

impl TextRaster {
    pub fn base_scale(&self, disc_outer_radius_mm: f64) -> f64 {
        if disc_outer_radius_mm <= 0.0 || self.source_dim == 0 {
            return 1.0;
        }
        (self.image.width().max(self.image.height()) as f64 / self.source_dim as f64
            * self.outer_mm
            / disc_outer_radius_mm)
            .max(0.001)
    }
}

pub fn render_text_tight(style: &TextStyle, dim: u32) -> Result<TextRaster, String> {
    render_text_raster(style, dim, true)
}

pub fn render_text_full(style: &TextStyle, dim: u32) -> Result<TextRaster, String> {
    render_text_raster(style, dim, false)
}

fn render_text_raster(style: &TextStyle, dim: u32, tight: bool) -> Result<TextRaster, String> {
    let image = render_text(style, dim)?;
    let mut min_x = dim;
    let mut min_y = dim;
    let mut max_x = 0;
    let mut max_y = 0;
    let mut has_pixels = false;
    for (x, y, pixel) in image.enumerate_pixels() {
        if pixel[3] > 0 {
            has_pixels = true;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    let bounds = has_pixels.then(|| {
        let padding = 8;
        (
            min_x.saturating_sub(padding),
            min_y.saturating_sub(padding),
            (max_x + padding).min(dim - 1),
            (max_y + padding).min(dim - 1),
        )
    });
    let cropped = if tight {
        if let Some((min_x, min_y, max_x, max_y)) = bounds {
            image::imageops::crop_imm(
                &image,
                min_x,
                min_y,
                max_x - min_x + 1,
                max_y - min_y + 1,
            )
            .to_image()
        } else {
            RgbaImage::new(1, 1)
        }
    } else {
        image
    };
    let radius_mm = style.radius_mm.clamp(1.0, 1000.0);
    let font_size_mm = style.font_size_mm.clamp(0.1, 100.0);
    Ok(TextRaster {
        image: cropped,
        outer_mm: (radius_mm + font_size_mm * 1.5).max(10.0),
        source_dim: dim,
        content_bounds: if tight { None } else { bounds },
    })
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
    fn automatic_arc_span_depends_on_radius() {
        let mut style = TextStyle {
            text: "RADIUS TEST".into(),
            layout: TextLayout::Arc,
            radius_mm: 30.0,
            ..Default::default()
        };
        let smaller = automatic_arc_span_deg(&style).unwrap();
        style.radius_mm = 60.0;
        let larger = automatic_arc_span_deg(&style).unwrap();
        assert!(smaller > 0.0 && larger > 0.0);
        assert!((smaller / larger - 2.0).abs() < 0.05);
    }

    #[test]
    fn tight_raster_reduces_transform_bounds() {
        let style = TextStyle {
            text: "SMALL".into(),
            ..Default::default()
        };
        let raster = render_text_tight(&style, 512).unwrap();
        assert!(raster.image.width() < 512 || raster.image.height() < 512);
        assert!(raster.base_scale(58.0) < 1.0);
        assert!(!system_fonts().is_empty());
    }

    #[test]
    fn full_arc_raster_preserves_disc_center() {
        let style = TextStyle {
            text: "CENTERED ARC".into(),
            layout: TextLayout::Arc,
            ..Default::default()
        };
        let raster = render_text_full(&style, 512).unwrap();
        assert_eq!(raster.image.dimensions(), (512, 512));
        let (min_x, min_y, max_x, max_y) = raster.content_bounds.unwrap();
        assert!(min_x > 0 || min_y > 0 || max_x < 511 || max_y < 511);
    }

    #[test]
    fn system_font_and_spacing_settings_affect_rendering() {
        let mut style = TextStyle {
            text: "TWO WORDS\nNEXT".into(),
            font_path: Some(system_fonts()[0].path.to_string_lossy().to_string()),
            ..Default::default()
        };
        let plain = render_text(&style, 512).unwrap();
        style.word_spacing_mm = 4.0;
        style.line_spacing_mm = 5.0;
        let spaced = render_text(&style, 512).unwrap();
        assert_ne!(plain.into_raw(), spaced.into_raw());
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
        let object = json["text"].as_object_mut().unwrap();
        object.remove("layout");
        object.remove("arc_span_deg");
        let restored: crate::params::ImageLayer = serde_json::from_value(json).unwrap();
        let style = restored.text.unwrap();
        assert_eq!(style.layout, TextLayout::Arc);
        assert_eq!(style.arc_span_deg, 120.0);
        assert!(style.font_path.is_none());
    }
}
