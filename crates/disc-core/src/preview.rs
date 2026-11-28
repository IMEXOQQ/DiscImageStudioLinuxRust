use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::cd::{cd_palette_display_gray, map_cd_tone_at};
use crate::error::{DiscError, Result};
use crate::geometry::DiscGeometry;
use crate::params::{
    composite_layers_at, DiscFamily, DiscParameters, ImageLayer, LoadedLayer,
};
use crate::patterns::{CalibrationPattern, CalibrationSampler};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DesignViewMode {
    #[default]
    Burn,
    Color,
    Overlay,
}

impl DesignViewMode {
    pub fn label_ru(self) -> &'static str {
        match self {
            DesignViewMode::Burn => "Прожиг",
            DesignViewMode::Color => "Цвет",
            DesignViewMode::Overlay => "Наложение",
        }
    }
}

pub fn render_design_preview(
    image_rgba: Option<&[u8]>,
    img_w: usize,
    img_h: usize,
    params: &DiscParameters,
    dim: usize,
    mode: DesignViewMode,
    show_guides: bool,
) -> Result<Vec<u8>> {
    let single_spec = ImageLayer {
        transform: params.transform,
        ..Default::default()
    };
    let single = image_rgba.map(|buf| LoadedLayer {
        spec: &single_spec,
        rgba: buf,
        width: img_w,
        height: img_h,
    });
    let slice: &[LoadedLayer<'_>] = match &single {
        Some(l) => std::slice::from_ref(l),
        None => &[],
    };
    render_design_layers_preview(slice, params, dim, mode, show_guides)
}

/// Renders an RGBA square preview of composited multi-layer disc artwork in mm space [-disc_outer, +disc_outer].
/// Uses 2x2 sub-pixel supersampling in Burn mode for clean optical halftone simulation.
pub fn render_design_layers_preview(
    layers: &[LoadedLayer<'_>],
    params: &DiscParameters,
    dim: usize,
    mode: DesignViewMode,
    show_guides: bool,
) -> Result<Vec<u8>> {
    if dim < 32 {
        return Err(DiscError::InvalidParameters("preview dim must be >= 32".into()));
    }
    params.validate()?;
    let geom = DiscGeometry::new(params)?;
    let tone = params.tone.normalized();
    let alpha_threshold = params.transform.alpha_threshold;
    let sampling_r_o = geom.usable_outer_radius_mm(params);

    let view_outer_mm = if params.outer_radius_mm <= 42.0 { 40.0 } else { 60.0 };
    let hub_hole_r = 7.5;
    let hub_ring_r = 16.5;
    let half = (dim as f64 - 1.0) * 0.5;
    let px_mm = (2.0 * view_outer_mm) / (dim as f64);

    let r_i = params.inner_radius_mm;
    let r_o = params.outer_radius_mm;
    let has_any_layers = layers.iter().any(|l| l.spec.visible && !l.rgba.is_empty());

    let mut out = vec![0u8; dim * dim * 4];
    out.par_chunks_mut(dim * 4)
        .enumerate()
        .for_each(|(py, row)| {
            let base_y_mm = ((py as f64 - half) / half) * view_outer_mm;
            for px in 0..dim {
                let base_x_mm = ((px as f64 - half) / half) * view_outer_mm;
                let r = (base_x_mm * base_x_mm + base_y_mm * base_y_mm).sqrt();
                let idx = px * 4;

                let (mut r_col, mut g_col, mut b_col, a_col) = if r < hub_hole_r || r > view_outer_mm {
                    (0u8, 0u8, 0u8, 0u8)
                } else if r < hub_ring_r {
                    (40u8, 44u8, 54u8, 255u8)
                } else if r < r_i || r > r_o {
                    (58u8, 63u8, 76u8, 255u8)
                } else {
                    match mode {
                        DesignViewMode::Color => {
                            if has_any_layers {
                                let c = composite_layers_at(
                                    layers,
                                    base_x_mm,
                                    base_y_mm,
                                    sampling_r_o,
                                    &tone,
                                );
                                if c.alpha < alpha_threshold {
                                    (210u8, 214u8, 222u8, 255u8)
                                } else {
                                    (c.rgb[0], c.rgb[1], c.rgb[2], 255u8)
                                }
                            } else {
                                (225u8, 229u8, 236u8, 255u8)
                            }
                        }
                        DesignViewMode::Burn | DesignViewMode::Overlay => {
                            const SUB_OFF: [(f64, f64); 4] = [
                                (-0.25, -0.25),
                                (0.25, -0.25),
                                (-0.25, 0.25),
                                (0.25, 0.25),
                            ];
                            let mut gray_acc = 0u32;
                            let mut valid_samples = 0u32;

                            for (si, &(ox, oy)) in SUB_OFF.iter().enumerate() {
                                let sx_mm = base_x_mm + ox * px_mm;
                                let sy_mm = base_y_mm + oy * px_mm;
                                let comp = if has_any_layers {
                                    composite_layers_at(layers, sx_mm, sy_mm, sampling_r_o, &tone)
                                } else {
                                    crate::params::CompositePixel {
                                        lum: 255,
                                        alpha: 255,
                                        rgb: [236, 240, 246],
                                        tone,
                                    }
                                };
                                if comp.alpha < alpha_threshold {
                                    continue;
                                }
                                valid_samples += 1;
                                let sample_id = (((py as u64) * (dim as u64) + (px as u64)) * 4
                                    + si as u64)
                                    .wrapping_mul(17);

                                let g_val = match params.family {
                                    DiscFamily::Cd => {
                                        let p_byte = map_cd_tone_at(
                                            comp.lum,
                                            sx_mm,
                                            sy_mm,
                                            &comp.tone,
                                            sample_id,
                                        );
                                        cd_palette_display_gray(p_byte)
                                    }
                                    DiscFamily::Dvd => {
                                        if comp.tone.use_white_at(
                                            comp.lum,
                                            sx_mm,
                                            sy_mm,
                                            sample_id,
                                            128.0,
                                        ) {
                                            240
                                        } else {
                                            38
                                        }
                                    }
                                    DiscFamily::BluRay => {
                                        let mut dark = !comp.tone.use_white_at(
                                            comp.lum,
                                            sx_mm,
                                            sy_mm,
                                            sample_id,
                                            128.0,
                                        );
                                        if params.bluray_invert_mapping {
                                            dark = !dark;
                                        }
                                        if dark { 38 } else { 240 }
                                    }
                                };
                                gray_acc += u32::from(g_val);
                            }

                            if valid_samples == 0 {
                                (182u8, 188u8, 198u8, 255u8)
                            } else {
                                let burn_gray = (gray_acc / valid_samples) as u8;
                                let (burn_r, burn_g, burn_b) = match params.family {
                                    DiscFamily::Cd => (
                                        ((burn_gray as u16 * 225) / 255) as u8,
                                        ((burn_gray as u16 * 242) / 255) as u8,
                                        ((burn_gray as u16 * 238) / 255) as u8,
                                    ),
                                    DiscFamily::Dvd => (
                                        ((burn_gray as u16 * 225) / 255) as u8,
                                        ((burn_gray as u16 * 215) / 255) as u8,
                                        ((burn_gray as u16 * 252) / 255) as u8,
                                    ),
                                    DiscFamily::BluRay => (
                                        ((burn_gray as u16 * 212) / 255) as u8,
                                        ((burn_gray as u16 * 226) / 255) as u8,
                                        ((burn_gray as u16 * 250) / 255) as u8,
                                    ),
                                };
                                if mode == DesignViewMode::Burn || !has_any_layers {
                                    (burn_r, burn_g, burn_b, 255u8)
                                } else {
                                    let c = composite_layers_at(
                                        layers,
                                        base_x_mm,
                                        base_y_mm,
                                        sampling_r_o,
                                        &tone,
                                    );
                                    (
                                        ((burn_r as u16 + c.rgb[0] as u16) / 2) as u8,
                                        ((burn_g as u16 + c.rgb[1] as u16) / 2) as u8,
                                        ((burn_b as u16 + c.rgb[2] as u16) / 2) as u8,
                                        255u8,
                                    )
                                }
                            }
                        }
                    }
                };

                if show_guides && r <= view_outer_mm + px_mm && r >= hub_hole_r - px_mm {
                    let tol = px_mm * 0.85;
                    let on_ring = (r - hub_hole_r).abs() < tol
                        || (r - hub_ring_r).abs() < tol
                        || (r - r_i).abs() < tol
                        || (r - r_o).abs() < tol
                        || (r - view_outer_mm).abs() < tol;
                    if on_ring {
                        r_col = ((r_col as u16 + 110) / 2).min(255) as u8;
                        g_col = ((g_col as u16 + 185) / 2).min(255) as u8;
                        b_col = ((b_col as u16 + 255) / 2).min(255) as u8;
                    }
                }

                row[idx] = r_col;
                row[idx + 1] = g_col;
                row[idx + 2] = b_col;
                row[idx + 3] = a_col;
            }
        });

    Ok(out)
}

pub fn render_calibration_preview(
    pattern: CalibrationPattern,
    params: &DiscParameters,
    dim: usize,
    show_guides: bool,
) -> Result<Vec<u8>> {
    if dim < 32 {
        return Err(DiscError::InvalidParameters("preview dim must be >= 32".into()));
    }
    params.validate()?;
    let sampler = CalibrationSampler::new(pattern, params)?;
    let view_outer_mm = if params.outer_radius_mm <= 42.0 { 40.0 } else { 60.0 };
    let hub_hole_r = 7.5;
    let half = (dim as f64 - 1.0) * 0.5;
    let px_mm = (2.0 * view_outer_mm) / (dim as f64);

    let mut out = vec![0u8; dim * dim * 4];
    out.par_chunks_mut(dim * 4)
        .enumerate()
        .for_each(|(py, row)| {
            let y_mm = ((py as f64 - half) / half) * view_outer_mm;
            for px in 0..dim {
                let x_mm = ((px as f64 - half) / half) * view_outer_mm;
                let r = (x_mm * x_mm + y_mm * y_mm).sqrt();
                let idx = px * 4;

                let (mut r_c, mut g_c, mut b_c, a_c) = if r < hub_hole_r || r > view_outer_mm {
                    (0u8, 0u8, 0u8, 0u8)
                } else if r < params.inner_radius_mm || r > params.outer_radius_mm {
                    (52u8, 56u8, 68u8, 255u8)
                } else if sampler.sample_xy(x_mm, y_mm) {
                    (28u8, 30u8, 42u8, 255u8)
                } else {
                    (224u8, 226u8, 240u8, 255u8)
                };

                if show_guides && r <= view_outer_mm + px_mm && r >= hub_hole_r {
                    let tol = px_mm * 0.8;
                    if (r - params.inner_radius_mm).abs() < tol
                        || (r - params.outer_radius_mm).abs() < tol
                    {
                        r_c = 80;
                        g_c = 175;
                        b_c = 250;
                    }
                }

                row[idx] = r_c;
                row[idx + 1] = g_c;
                row[idx + 2] = b_c;
                row[idx + 3] = a_c;
            }
        });

    Ok(out)
}
