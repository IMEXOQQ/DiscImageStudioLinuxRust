use std::f64::consts::PI;
use serde::{Deserialize, Serialize};
use crate::error::{DiscError, Result};
use crate::geometry::{validate_pitch_coefficients, DiscGeometry};

pub const DVD_SECTOR_BYTES: usize = 2048;
pub const DVD_SECTORS_PER_BLOCK: usize = 16;
pub const DVD_BLOCK_BYTES: usize = DVD_SECTOR_BYTES * DVD_SECTORS_PER_BLOCK;
pub const DVD_CHANNEL_BITS_PER_SECTOR: u64 = 38_688;
pub const DVD_DEFAULT_PSN_OFFSET: u32 = 0x30000;

pub const CD_SECTOR_BYTES: usize = 2352;
pub const CD_STANDARD_VELOCITY_MM_S: f64 = 1200.0;

pub const BD_SECTORS_PER_CLUSTER: u32 = 32;
pub const BD_CHANNEL_BITS_PER_RECORDING_UNIT: u64 = 962_136;
pub const BD_CHANNEL_BIT_NM: f64 = 74.5;
pub const BD_DEFAULT_TOTAL_SECTORS: u32 = 12_219_392;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiscFamily {
    Cd,
    Dvd,
    #[serde(rename = "bd")]
    BluRay,
}

impl DiscFamily {
    pub fn label(self) -> &'static str {
        match self {
            DiscFamily::Cd => "CD",
            DiscFamily::Dvd => "DVD",
            DiscFamily::BluRay => "BD",
        }
    }

    pub fn display_name_ru(self) -> &'static str {
        match self {
            DiscFamily::Cd => "CD-R / CD-RW (Audio WAV+CUE / RAW)",
            DiscFamily::Dvd => "DVD-R / DVD+R / DVD+RW (ISO)",
            DiscFamily::BluRay => "Blu-ray BD-R / BD-RE (25 GB)",
        }
    }

    pub fn sector_alignment(self) -> u32 {
        match self {
            DiscFamily::Cd => 1,
            DiscFamily::Dvd => DVD_SECTORS_PER_BLOCK as u32,
            DiscFamily::BluRay => BD_SECTORS_PER_CLUSTER,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum DvdReadCompatibilityMode {
    #[serde(rename = "off")]
    Off,
    #[default]
    #[serde(rename = "write-safe-light-v1")]
    WriteSafeLight,
    #[serde(rename = "write-safe-strong-v1")]
    WriteSafeStrong,
    #[serde(rename = "write-safe-zone-v1")]
    WriteSafeZone,
    #[serde(rename = "periodic-9b-16-v1")]
    Periodic9B16,
    #[serde(rename = "bridge-9b-v1")]
    LegacyBridge9B,
}

impl DvdReadCompatibilityMode {
    pub const ALL: [DvdReadCompatibilityMode; 6] = [
        DvdReadCompatibilityMode::WriteSafeLight,
        DvdReadCompatibilityMode::WriteSafeStrong,
        DvdReadCompatibilityMode::WriteSafeZone,
        DvdReadCompatibilityMode::Periodic9B16,
        DvdReadCompatibilityMode::LegacyBridge9B,
        DvdReadCompatibilityMode::Off,
    ];

    pub fn id(self) -> &'static str {
        match self {
            DvdReadCompatibilityMode::Off => "off",
            DvdReadCompatibilityMode::WriteSafeLight => "write-safe-light-v1",
            DvdReadCompatibilityMode::WriteSafeStrong => "write-safe-strong-v1",
            DvdReadCompatibilityMode::WriteSafeZone => "write-safe-zone-v1",
            DvdReadCompatibilityMode::Periodic9B16 => "periodic-9b-16-v1",
            DvdReadCompatibilityMode::LegacyBridge9B => "bridge-9b-v1",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "write-safe-light-v1" | "light" => Some(Self::WriteSafeLight),
            "write-safe-strong-v1" | "strong" => Some(Self::WriteSafeStrong),
            "write-safe-zone-v1" | "zone" => Some(Self::WriteSafeZone),
            "periodic-9b-16-v1" | "periodic" => Some(Self::Periodic9B16),
            "bridge-9b-v1" | "legacy" => Some(Self::LegacyBridge9B),
            _ => None,
        }
    }

    pub fn display_name_ru(self) -> &'static str {
        match self {
            DvdReadCompatibilityMode::Off => "Выкл (чистый контраст 0xA5/0x92)",
            DvdReadCompatibilityMode::WriteSafeLight => "Write-Safe Light (рекомендуется)",
            DvdReadCompatibilityMode::WriteSafeStrong => "Write-Safe Strong (усиленная защита)",
            DvdReadCompatibilityMode::WriteSafeZone => "Write-Safe Zone (зона 100k–300k)",
            DvdReadCompatibilityMode::Periodic9B16 => "Periodic 9B/16",
            DvdReadCompatibilityMode::LegacyBridge9B => "Bridge 9B (legacy)",
        }
    }

    pub fn is_enabled(self) -> bool {
        self != DvdReadCompatibilityMode::Off
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CdByteOrder {
    #[default]
    LittleEndian, // .wav PCM
    BigEndian,    // .raw cdrecord audio
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum DitherAlgorithm {
    #[default]
    #[serde(rename = "blue_noise_ign")]
    BlueNoiseIgn,
    #[serde(rename = "bayer8")]
    Bayer8x8,
    #[serde(rename = "hash")]
    HashNoise,
    #[serde(rename = "threshold")]
    Threshold,
}

impl DitherAlgorithm {
    pub const ALL: [DitherAlgorithm; 4] = [
        DitherAlgorithm::BlueNoiseIgn,
        DitherAlgorithm::Bayer8x8,
        DitherAlgorithm::HashNoise,
        DitherAlgorithm::Threshold,
    ];

    pub fn label_ru(self) -> &'static str {
        match self {
            DitherAlgorithm::BlueNoiseIgn => "Blue Noise / IGN (минимум шума)",
            DitherAlgorithm::Bayer8x8 => "Bayer 8×8 (чистый растр)",
            DitherAlgorithm::HashNoise => "Hash (классический)",
            DitherAlgorithm::Threshold => "Порог (без дизеринга)",
        }
    }
}

/// How grey levels map to physical track bytes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ToneProfile {
    #[serde(default = "default_dither_strength")]
    pub dither_strength: f64,
    #[serde(default = "default_levels")]
    pub levels: u8, // 2 or 4 (4 only for CD)
    #[serde(default)]
    pub brightness: f64, // -64.0 ..= 64.0
    #[serde(default = "default_contrast")]
    pub contrast: f64, // 0.5 ..= 2.0
    #[serde(default)]
    pub srgb_linearization: bool,
    #[serde(default)]
    pub algorithm: DitherAlgorithm,
}

fn default_dither_strength() -> f64 {
    0.45
}
fn default_levels() -> u8 {
    2
}
fn default_contrast() -> f64 {
    1.0
}

impl Default for ToneProfile {
    fn default() -> Self {
        Self {
            dither_strength: 0.45,
            levels: 2,
            brightness: 0.0,
            contrast: 1.0,
            srgb_linearization: false,
            algorithm: DitherAlgorithm::BlueNoiseIgn,
        }
    }
}

impl ToneProfile {
    pub fn legacy_binary() -> Self {
        Self {
            dither_strength: 0.0,
            levels: 2,
            brightness: 0.0,
            contrast: 1.0,
            srgb_linearization: false,
            algorithm: DitherAlgorithm::Threshold,
        }
    }

    pub fn is_legacy_binary(&self) -> bool {
        (self.dither_strength <= 0.0 || self.algorithm == DitherAlgorithm::Threshold)
            && self.levels == 2
            && self.brightness == 0.0
            && (self.contrast - 1.0).abs() < 1e-6
            && !self.srgb_linearization
    }

    pub fn validate(&self) -> Result<()> {
        if !self.dither_strength.is_finite() || !(0.0..=1.0).contains(&self.dither_strength) {
            return Err(DiscError::InvalidParameters(
                "dither_strength must be finite in [0, 1]".into(),
            ));
        }
        if self.levels != 2 && self.levels != 4 {
            return Err(DiscError::InvalidParameters(
                "tone levels must be 2 or 4".into(),
            ));
        }
        if !self.brightness.is_finite() || !(-64.0..=64.0).contains(&self.brightness) {
            return Err(DiscError::InvalidParameters(
                "brightness must be finite in [-64, 64]".into(),
            ));
        }
        if !self.contrast.is_finite() || !(0.4..=2.5).contains(&self.contrast) {
            return Err(DiscError::InvalidParameters(
                "contrast must be finite in [0.4, 2.5]".into(),
            ));
        }
        Ok(())
    }

    pub fn normalized(&self) -> Self {
        Self {
            dither_strength: if self.dither_strength.is_finite() {
                self.dither_strength.clamp(0.0, 1.0)
            } else {
                0.0
            },
            levels: if self.levels == 4 { 4 } else { 2 },
            brightness: if self.brightness.is_finite() {
                self.brightness.clamp(-64.0, 64.0)
            } else {
                0.0
            },
            contrast: if self.contrast.is_finite() {
                self.contrast.clamp(0.4, 2.5)
            } else {
                1.0
            },
            srgb_linearization: self.srgb_linearization,
            algorithm: self.algorithm,
        }
    }

    #[inline]
    pub fn adjusted_gray(&self, gray: u8) -> u8 {
        let base = if self.srgb_linearization {
            srgb_to_linear_norm(gray)
        } else {
            (gray as f64) / 255.0
        };
        let contrasted = (base - 0.5) * self.contrast + 0.5;
        let val = (contrasted + self.brightness / 255.0).clamp(0.0, 1.0);
        (val * 255.0).round() as u8
    }

    #[inline]
    pub fn dither_phase(&self, x_mm: f64, y_mm: f64, sample_index: u64) -> f64 {
        match self.algorithm {
            DitherAlgorithm::BlueNoiseIgn => interleaved_gradient_noise_mm(x_mm, y_mm),
            DitherAlgorithm::Bayer8x8 => bayer_8x8_mm(x_mm, y_mm),
            DitherAlgorithm::HashNoise => tone_dither_phase(sample_index),
            DitherAlgorithm::Threshold => 0.5,
        }
    }

    #[inline]
    pub fn use_white(&self, gray: u8, sample_index: u64, threshold: f64) -> bool {
        self.use_white_at(gray, 0.0, 0.0, sample_index, threshold)
    }

    #[inline]
    pub fn use_white_at(
        &self,
        gray: u8,
        x_mm: f64,
        y_mm: f64,
        sample_index: u64,
        threshold: f64,
    ) -> bool {
        if self.is_legacy_binary() {
            return (gray as f64) >= threshold;
        }
        let adj = self.adjusted_gray(gray) as f64;
        if self.algorithm == DitherAlgorithm::Threshold || self.dither_strength <= 0.0 {
            return adj >= threshold;
        }
        let strength = self.dither_strength.clamp(0.0, 1.0);
        let phase = self.dither_phase(x_mm, y_mm, sample_index);
        let shifted = threshold + strength * 255.0 * (phase - 0.5);
        adj >= shifted
    }
}

/// 8x8 Bayer ordered dithering in physical disc coordinates (0.12 mm dot pitch)
#[inline]
pub fn bayer_8x8_mm(x_mm: f64, y_mm: f64) -> f64 {
    const BAYER_8X8: [u8; 64] = [
         0, 32,  8, 40,  2, 34, 10, 42,
        48, 16, 56, 24, 50, 18, 58, 26,
        12, 44,  4, 36, 14, 46,  6, 38,
        60, 28, 52, 20, 62, 30, 54, 22,
         3, 35, 11, 43,  1, 33,  9, 41,
        51, 19, 59, 27, 49, 17, 57, 25,
        15, 47,  7, 39, 13, 45,  5, 37,
        63, 31, 55, 23, 61, 29, 53, 21,
    ];
    let pitch = 0.12;
    let ix = (x_mm / pitch).floor() as i64;
    let iy = (y_mm / pitch).floor() as i64;
    let bx = ix.rem_euclid(8) as usize;
    let by = iy.rem_euclid(8) as usize;
    (BAYER_8X8[by * 8 + bx] as f64 + 0.5) / 64.0
}

/// 2D Interleaved Gradient Noise (Blue-noise-like high-frequency distribution, minimal clumping)
#[inline]
pub fn interleaved_gradient_noise_mm(x_mm: f64, y_mm: f64) -> f64 {
    let pitch = 0.08;
    let fx = (x_mm / pitch).floor();
    let fy = (y_mm / pitch).floor();
    let inner = (0.06711056 * fx + 0.00583715 * fy).fract().abs();
    (52.9829189 * inner).fract().abs()
}

#[inline]
fn srgb_to_linear_norm(gray: u8) -> f64 {
    let v = (gray as f64) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Deterministic hashed per-byte dither phase in [0, 1).
/// Decorrelates stride-sampled previews to eliminate moire rings.
#[inline(always)]
pub fn tone_dither_phase(sample_index: u64) -> f64 {
    let mut v = (sample_index as u32).wrapping_mul(2_654_435_761);
    v ^= v >> 16;
    v = v.wrapping_mul(0x7FEB_352D);
    v ^= v >> 15;
    v = v.wrapping_mul(0x846C_A68B);
    v ^= v >> 16;
    (v as f64) / 4_294_967_296.0
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ImageTransform {
    #[serde(default = "default_scale")]
    pub scale: f64,
    #[serde(default)]
    pub offset_x_mm: f64,
    #[serde(default)]
    pub offset_y_mm: f64,
    #[serde(default)]
    pub rotation_deg: f64,
    #[serde(default)]
    pub flip_x: bool,
    #[serde(default)]
    pub flip_y: bool,
    #[serde(default = "default_true")]
    pub keep_aspect: bool,
    #[serde(default)]
    pub invert_colors: bool,
    #[serde(default = "default_alpha_threshold")]
    pub alpha_threshold: u8,
}

fn default_scale() -> f64 {
    1.0
}
fn default_true() -> bool {
    true
}
fn default_alpha_threshold() -> u8 {
    1
}

impl Default for ImageTransform {
    fn default() -> Self {
        Self {
            scale: 1.0,
            offset_x_mm: 0.0,
            offset_y_mm: 0.0,
            rotation_deg: 0.0,
            flip_x: false,
            flip_y: false,
            keep_aspect: true,
            invert_colors: false,
            alpha_threshold: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextLayout {
    Straight,
    Arc,
}

fn default_text_layout() -> TextLayout {
    TextLayout::Arc
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextStyle {
    pub text: String,
    #[serde(default = "default_text_layout")]
    pub layout: TextLayout,
    #[serde(default)]
    pub font_path: Option<String>,
    #[serde(default = "default_text_radius")]
    pub radius_mm: f64,
    #[serde(default = "default_text_size")]
    pub font_size_mm: f64,
    #[serde(default)]
    pub center_angle_deg: f64,
    #[serde(default = "default_text_arc_span")]
    pub arc_span_deg: f64,
    #[serde(default)]
    pub letter_spacing_mm: f64,
    #[serde(default)]
    pub word_spacing_mm: f64,
    #[serde(default)]
    pub line_spacing_mm: f64,
    #[serde(default = "default_true")]
    pub clockwise: bool,
}

fn default_text_radius() -> f64 {
    48.0
}
fn default_text_size() -> f64 {
    6.0
}
fn default_text_arc_span() -> f64 {
    120.0
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            text: "DiscImageStudio".into(),
            layout: TextLayout::Straight,
            font_path: None,
            radius_mm: 48.0,
            font_size_mm: 6.0,
            center_angle_deg: -90.0,
            arc_span_deg: 0.0,
            letter_spacing_mm: 0.0,
            word_spacing_mm: 0.0,
            line_spacing_mm: 0.0,
            clockwise: true,
        }
    }
}

/// One artwork layer positioned on the disc surface (bottom-to-top compositing, respects PNG alpha).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageLayer {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub image_path: String,
    #[serde(default)]
    pub text: Option<TextStyle>,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_opacity")]
    pub opacity: f64,
    #[serde(default)]
    pub transform: ImageTransform,
    #[serde(default)]
    pub brightness: f64,
    #[serde(default = "default_layer_contrast")]
    pub contrast: f64,
    #[serde(default)]
    pub dither_strength_override: Option<f64>,
    #[serde(default)]
    pub dither_algorithm_override: Option<DitherAlgorithm>,
}

fn default_opacity() -> f64 {
    1.0
}
fn default_layer_contrast() -> f64 {
    1.0
}

impl Default for ImageLayer {
    fn default() -> Self {
        Self {
            id: "layer-1".into(),
            name: "Слой 1".into(),
            image_path: String::new(),
            text: None,
            visible: true,
            opacity: 1.0,
            transform: ImageTransform::default(),
            brightness: 0.0,
            contrast: 1.0,
            dither_strength_override: None,
            dither_algorithm_override: None,
        }
    }
}

/// Borrowed pixel buffer alongside a layer's configuration for fast O(1) encoding & preview.
pub struct LoadedLayer<'a> {
    pub spec: &'a ImageLayer,
    pub rgba: &'a [u8],
    pub width: usize,
    pub height: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct CompositePixel {
    pub lum: u8,
    pub alpha: u8,
    pub rgb: [u8; 3],
    pub tone: ToneProfile,
}

/// Samples RGBA image in disc coordinates (mm, +x right, +y down), returning bilinearly interpolated RGBA.
/// Pixels outside the image bounds return `[0, 0, 0, 0]`.
#[inline]
pub fn sample_image_rgba_color_transformed(
    image: &[u8],
    width: usize,
    height: usize,
    x_mm: f64,
    y_mm: f64,
    outer_r_mm: f64,
    transform: &ImageTransform,
) -> [u8; 4] {
    if image.is_empty() || width == 0 || height == 0 || outer_r_mm <= 0.0 {
        return [0, 0, 0, 0];
    }

    let scale = if transform.scale > 0.001 && transform.scale.is_finite() {
        transform.scale
    } else {
        1.0
    };

    let dx = x_mm - transform.offset_x_mm;
    let dy = y_mm - transform.offset_y_mm;

    let rad = -transform.rotation_deg * (PI / 180.0);
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let rx = dx * cos_a - dy * sin_a;
    let ry = dx * sin_a + dy * cos_a;

    let norm_x = rx / (outer_r_mm * scale);
    let norm_y = ry / (outer_r_mm * scale);

    let (u, v) = if transform.keep_aspect {
        let max_dim = width.max(height) as f64;
        let cx = (width as f64 - 1.0) * 0.5;
        let cy = (height as f64 - 1.0) * 0.5;
        let half_span = (max_dim - 1.0).max(1.0) * 0.5;
        (cx + norm_x * half_span, cy + norm_y * half_span)
    } else {
        (
            (norm_x + 1.0) * 0.5 * (width as f64 - 1.0),
            (norm_y + 1.0) * 0.5 * (height as f64 - 1.0),
        )
    };

    let w_max = (width - 1) as f64;
    let h_max = (height - 1) as f64;
    let u = if transform.flip_x { w_max - u } else { u };
    let v = if transform.flip_y { h_max - v } else { v };
    if u < 0.0 || u > w_max || v < 0.0 || v > h_max {
        return [0, 0, 0, 0];
    }

    let x0 = (u.floor() as usize).min(width - 1);
    let y0 = (v.floor() as usize).min(height - 1);
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = u - (x0 as f64);
    let fy = v - (y0 as f64);

    let read_rgba = |px: usize, py: usize| -> [f64; 4] {
        let idx = (py * width + px) * 4;
        if idx + 3 < image.len() {
            [
                image[idx] as f64,
                image[idx + 1] as f64,
                image[idx + 2] as f64,
                image[idx + 3] as f64,
            ]
        } else {
            [0.0, 0.0, 0.0, 0.0]
        }
    };

    let c00 = read_rgba(x0, y0);
    let c10 = read_rgba(x1, y0);
    let c01 = read_rgba(x0, y1);
    let c11 = read_rgba(x1, y1);

    let mut out = [0u8; 4];
    for ch in 0..4 {
        let top = c00[ch] * (1.0 - fx) + c10[ch] * fx;
        let bot = c01[ch] * (1.0 - fx) + c11[ch] * fx;
        out[ch] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
    }
    out
}

/// Samples RGBA image in disc coordinates (mm, +x right, +y down), returning (luminance, alpha).
/// Pixels outside the image bounds return (255, 0) so alpha-aware writers can distinguish transparent background.
#[inline]
pub fn sample_image_rgba_transformed(
    image: &[u8],
    width: usize,
    height: usize,
    x_mm: f64,
    y_mm: f64,
    outer_r_mm: f64,
    transform: &ImageTransform,
) -> (u8, u8) {
    let rgba =
        sample_image_rgba_color_transformed(image, width, height, x_mm, y_mm, outer_r_mm, transform);
    if rgba[3] == 0 {
        return (255, 0);
    }
    let lum = 0.299 * (rgba[0] as f64) + 0.587 * (rgba[1] as f64) + 0.114 * (rgba[2] as f64);
    let composited = if rgba[3] < 255 {
        let af = (rgba[3] as f64) / 255.0;
        (lum * af + 255.0 * (1.0 - af)).round().clamp(0.0, 255.0) as u8
    } else {
        lum.round().clamp(0.0, 255.0) as u8
    };
    (composited, rgba[3])
}

/// Bottom-to-top alpha compositing across image layers with per-layer brightness/contrast/invert
/// and per-layer or global dithering parameters.
#[inline]
pub fn composite_layers_at(
    layers: &[LoadedLayer<'_>],
    x_mm: f64,
    y_mm: f64,
    outer_r_mm: f64,
    master_tone: &ToneProfile,
) -> CompositePixel {
    let base_tone = master_tone.normalized();
    if layers.is_empty() {
        return CompositePixel {
            lum: 255,
            alpha: 255,
            rgb: [236, 240, 246],
            tone: base_tone,
        };
    }

    let mut acc_r = 255.0_f64;
    let mut acc_g = 255.0_f64;
    let mut acc_b = 255.0_f64;
    let mut total_cov = 0.0_f64;
    let mut eff_tone = base_tone;

    for layer in layers {
        if !layer.spec.visible || layer.spec.opacity <= 0.001 || layer.rgba.is_empty() {
            continue;
        }
        let rgba = sample_image_rgba_color_transformed(
            layer.rgba,
            layer.width,
            layer.height,
            x_mm,
            y_mm,
            outer_r_mm,
            &layer.spec.transform,
        );
        let alpha_f = (rgba[3] as f64 / 255.0) * layer.spec.opacity.clamp(0.0, 1.0);
        if alpha_f <= 0.002 {
            continue;
        }

        let inv = layer.spec.transform.invert_colors;
        let lc = layer.spec.contrast.clamp(0.4, 2.5);
        let lb = layer.spec.brightness.clamp(-64.0, 64.0) / 255.0;

        let adjust_c = |v: u8| -> f64 {
            let base = if inv { 255 - v } else { v } as f64 / 255.0;
            ((base - 0.5) * lc + 0.5 + lb).clamp(0.0, 1.0) * 255.0
        };

        let lr = adjust_c(rgba[0]);
        let lg = adjust_c(rgba[1]);
        let lb_ch = adjust_c(rgba[2]);

        acc_r = acc_r * (1.0 - alpha_f) + lr * alpha_f;
        acc_g = acc_g * (1.0 - alpha_f) + lg * alpha_f;
        acc_b = acc_b * (1.0 - alpha_f) + lb_ch * alpha_f;
        total_cov = 1.0 - (1.0 - total_cov) * (1.0 - alpha_f);

        if alpha_f >= 0.15 {
            if let Some(ds) = layer.spec.dither_strength_override {
                eff_tone.dither_strength = ds.clamp(0.0, 1.0);
            }
            if let Some(alg) = layer.spec.dither_algorithm_override {
                eff_tone.algorithm = alg;
            }
        }
    }

    let lum = (0.299 * acc_r + 0.587 * acc_g + 0.114 * acc_b)
        .round()
        .clamp(0.0, 255.0) as u8;
    let alpha = (total_cov * 255.0).round().clamp(0.0, 255.0) as u8;

    CompositePixel {
        lum,
        alpha,
        rgb: [
            acc_r.round().clamp(0.0, 255.0) as u8,
            acc_g.round().clamp(0.0, 255.0) as u8,
            acc_b.round().clamp(0.0, 255.0) as u8,
        ],
        tone: eff_tone,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscParameters {
    #[serde(default = "default_family")]
    pub family: DiscFamily,
    pub inner_radius_mm: f64,
    pub outer_radius_mm: f64,
    pub total_sectors: u32,
    pub usable_sectors: u32,
    #[serde(default = "default_channel_bit_nm")]
    pub channel_bit_nm: f64,
    #[serde(default = "default_linear_velocity")]
    pub linear_velocity_mm_s: f64,
    #[serde(default)]
    pub pitch_linear: f64,
    #[serde(default)]
    pub pitch_quadratic: f64,
    #[serde(default)]
    pub pitch_cubic: f64,
    #[serde(default)]
    pub start_angle_deg: f64,
    #[serde(default)]
    pub clockwise: bool,
    #[serde(default)]
    pub dvd_read_compatibility: DvdReadCompatibilityMode,
    #[serde(default)]
    pub bluray_invert_mapping: bool,
    #[serde(default)]
    pub tone: ToneProfile,
    #[serde(default)]
    pub transform: ImageTransform,
}

fn default_family() -> DiscFamily {
    DiscFamily::Dvd
}
fn default_channel_bit_nm() -> f64 {
    133.3
}
fn default_linear_velocity() -> f64 {
    CD_STANDARD_VELOCITY_MM_S
}

impl Default for DiscParameters {
    fn default() -> Self {
        Self::default_dvd()
    }
}

impl DiscParameters {
    pub fn default_dvd() -> Self {
        Self {
            family: DiscFamily::Dvd,
            inner_radius_mm: 24.0,
            outer_radius_mm: 58.0,
            total_sectors: 2_295_104,
            usable_sectors: 2_295_104,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: CD_STANDARD_VELOCITY_MM_S,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            start_angle_deg: 0.0,
            clockwise: true,
            dvd_read_compatibility: DvdReadCompatibilityMode::WriteSafeLight,
            bluray_invert_mapping: false,
            tone: ToneProfile::default(),
            transform: ImageTransform::default(),
        }
    }

    pub fn default_cd() -> Self {
        Self {
            family: DiscFamily::Cd,
            inner_radius_mm: 24.5,
            outer_radius_mm: 56.8,
            total_sectors: 359_849,
            usable_sectors: 359_847,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: CD_STANDARD_VELOCITY_MM_S,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            start_angle_deg: 0.0,
            clockwise: false,
            dvd_read_compatibility: DvdReadCompatibilityMode::Off,
            bluray_invert_mapping: false,
            tone: ToneProfile::default(),
            transform: ImageTransform::default(),
        }
    }

    pub fn default_bluray() -> Self {
        Self {
            family: DiscFamily::BluRay,
            inner_radius_mm: 24.0,
            outer_radius_mm: 58.0,
            total_sectors: BD_DEFAULT_TOTAL_SECTORS,
            usable_sectors: BD_DEFAULT_TOTAL_SECTORS,
            channel_bit_nm: BD_CHANNEL_BIT_NM,
            linear_velocity_mm_s: CD_STANDARD_VELOCITY_MM_S,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            start_angle_deg: 0.0,
            clockwise: false,
            dvd_read_compatibility: DvdReadCompatibilityMode::Off,
            bluray_invert_mapping: false,
            tone: ToneProfile::legacy_binary(),
            transform: ImageTransform::default(),
        }
    }

    pub fn has_variable_pitch(&self) -> bool {
        self.pitch_linear != 0.0 || self.pitch_quadratic != 0.0 || self.pitch_cubic != 0.0
    }

    pub fn track_length_mm(&self) -> f64 {
        match self.family {
            DiscFamily::Cd => (self.total_sectors as f64) / 75.0 * self.linear_velocity_mm_s,
            DiscFamily::Dvd => {
                (self.total_sectors as f64)
                    * (DVD_CHANNEL_BITS_PER_SECTOR as f64)
                    * self.channel_bit_nm
                    * 1e-6
            }
            DiscFamily::BluRay => {
                (self.total_sectors as f64 / BD_SECTORS_PER_CLUSTER as f64)
                    * (BD_CHANNEL_BITS_PER_RECORDING_UNIT as f64)
                    * self.channel_bit_nm
                    * 1e-6
            }
        }
    }

    pub fn validate(&self) -> Result<()> {
        if !self.inner_radius_mm.is_finite() || self.inner_radius_mm <= 0.0 {
            return Err(DiscError::InvalidGeometry(
                "inner_radius_mm must be positive and finite".into(),
            ));
        }
        if !self.outer_radius_mm.is_finite() || self.outer_radius_mm <= self.inner_radius_mm {
            return Err(DiscError::InvalidGeometry(
                "outer_radius_mm must exceed inner_radius_mm".into(),
            ));
        }
        if self.total_sectors == 0 || self.usable_sectors == 0 || self.usable_sectors > self.total_sectors {
            return Err(DiscError::InvalidGeometry(
                "usable_sectors must be > 0 and <= total_sectors".into(),
            ));
        }
        if !self.start_angle_deg.is_finite() {
            return Err(DiscError::InvalidGeometry(
                "start_angle_deg must be finite".into(),
            ));
        }
        match self.family {
            DiscFamily::Cd => {
                if !self.linear_velocity_mm_s.is_finite() || self.linear_velocity_mm_s <= 0.0 {
                    return Err(DiscError::InvalidGeometry(
                        "CD linear_velocity_mm_s must be positive".into(),
                    ));
                }
            }
            DiscFamily::Dvd => {
                if !self.channel_bit_nm.is_finite() || self.channel_bit_nm <= 0.0 {
                    return Err(DiscError::InvalidGeometry(
                        "DVD channel_bit_nm must be positive".into(),
                    ));
                }
                if self.tone.levels != 2 {
                    return Err(DiscError::InvalidParameters(
                        "DVD dispersion uses 2 levels (0xA5/0x92)".into(),
                    ));
                }
            }
            DiscFamily::BluRay => {
                if !self.channel_bit_nm.is_finite() || self.channel_bit_nm <= 0.0 {
                    return Err(DiscError::InvalidGeometry(
                        "BD channel_bit_nm must be positive".into(),
                    ));
                }
                if self.outer_radius_mm > 60.0 {
                    return Err(DiscError::InvalidGeometry(
                        "BD outer radius cannot exceed 60 mm".into(),
                    ));
                }
                if self.tone.levels != 2 {
                    return Err(DiscError::InvalidParameters(
                        "Blu-ray 3T/6T mapping uses 2 levels".into(),
                    ));
                }
            }
        }
        validate_pitch_coefficients(self.pitch_linear, self.pitch_quadratic, self.pitch_cubic)?;
        let len = self.track_length_mm();
        if !len.is_finite() || len <= (self.outer_radius_mm - self.inner_radius_mm) {
            return Err(DiscError::InvalidGeometry(
                "Track length must exceed radial span".into(),
            ));
        }
        self.tone.validate()?;
        // Verify full curve resolves cleanly
        let _ = DiscGeometry::new(self)?;
        Ok(())
    }
}
