use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{DiscError, Result};
use crate::geometry::{validate_pitch_coefficients, DiscGeometry};
use crate::params::DiscParameters;
use crate::patterns::{
    boundary_phase_at_radius, coarse_band_edge_progress, fine_ring_radii_mm,
    params_for_coarse_geometry, CalibrationPattern, CoarseAngleSweepStation, COARSE_BAND_EDGES,
};
use crate::presets::{app_config_dir, atomic_write_json};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CircleFit {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
    pub rms: f64,
}

/// Centroid-shifted algebraic Pratt circle fit.
/// Stable even when circle coordinates are far from origin or span a partial arc.
pub fn fit_circle_pratt(points: &[(f64, f64)]) -> Result<CircleFit> {
    let n = points.len();
    if n < 3 {
        return Err(DiscError::InvalidGeometry(
            "Требуется минимум 3 точки для аппроксимации окружности".into(),
        ));
    }

    let nf = n as f64;
    let mean_x = points.iter().map(|p| p.0).sum::<f64>() / nf;
    let mean_y = points.iter().map(|p| p.1).sum::<f64>() / nf;

    // Solve M * [a, b, c]^T = z where M_i = [u_i, v_i, 1], z_i = u_i^2 + v_i^2
    // via 3x3 normal equations (M^T M) x = M^T z
    let mut ata = [[0.0f64; 3]; 3];
    let mut atz = [0.0f64; 3];
    for &(x, y) in points {
        if !x.is_finite() || !y.is_finite() {
            return Err(DiscError::InvalidGeometry("Координаты точек должны быть конечными".into()));
        }
        let u = x - mean_x;
        let v = y - mean_y;
        let z = u * u + v * v;

        ata[0][0] += u * u;
        ata[0][1] += u * v;
        ata[0][2] += u;
        ata[1][1] += v * v;
        ata[1][2] += v;
        ata[2][2] += 1.0;

        atz[0] += u * z;
        atz[1] += v * z;
        atz[2] += z;
    }
    ata[1][0] = ata[0][1];
    ata[2][0] = ata[0][2];
    ata[2][1] = ata[1][2];

    let sol = solve_linear_system::<3>(&mut ata, &mut atz).ok_or_else(|| {
        DiscError::InvalidGeometry("Точки коллинеарны или совпадают".into())
    })?;

    let uc = 0.5 * sol[0];
    let vc = 0.5 * sol[1];
    let r2 = uc * uc + vc * vc + sol[2];
    if !r2.is_finite() || r2 <= 0.0 {
        return Err(DiscError::InvalidGeometry("Вычислен некорректный радиус окружности".into()));
    }

    let cx = uc + mean_x;
    let cy = vc + mean_y;
    let r = r2.sqrt();

    let sq_err: f64 = points
        .iter()
        .map(|&(x, y)| {
            let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r;
            d * d
        })
        .sum();
    let rms = (sq_err / nf).sqrt();

    Ok(CircleFit { cx, cy, r, rms })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhotoRectification {
    /// Row-major 3x3 homography mapping source photo pixel (x, y, 1) -> disc mm (X, Y, W)
    pub source_to_disc: [f64; 9],
    pub outer_circle_px: CircleFit,
    pub hole_circle_px: CircleFit,
    pub mm_per_pixel: f64,
    pub center_offset_mm: f64,
    pub outer_rms_px: f64,
    pub hole_rms_px: f64,
    pub used_projective: bool,
}

impl PhotoRectification {
    pub fn source_to_disc_mm(&self, x_px: f64, y_px: f64) -> Result<(f64, f64)> {
        let m = &self.source_to_disc;
        let w = m[6] * x_px + m[7] * y_px + m[8];
        if !w.is_finite() || w.abs() < 1e-12 {
            return Err(DiscError::InvalidGeometry("Точка лежит на проективном горизонте".into()));
        }
        let x = (m[0] * x_px + m[1] * y_px + m[2]) / w;
        let y = (m[3] * x_px + m[4] * y_px + m[5]) / w;
        Ok((x, y))
    }

    pub fn disc_to_source_matrix(&self) -> Result<[f64; 9]> {
        invert_3x3(&self.source_to_disc).ok_or_else(|| {
            DiscError::InvalidGeometry("Матрица проекции вырождена и необратима".into())
        })
    }

    pub fn disc_mm_to_source(&self, x_mm: f64, y_mm: f64) -> Result<(f64, f64)> {
        let inv = self.disc_to_source_matrix()?;
        let w = inv[6] * x_mm + inv[7] * y_mm + inv[8];
        if !w.is_finite() || w.abs() < 1e-12 {
            return Err(DiscError::InvalidGeometry("Точка за пределами кадра фото".into()));
        }
        Ok((
            (inv[0] * x_mm + inv[1] * y_mm + inv[2]) / w,
            (inv[3] * x_mm + inv[4] * y_mm + inv[5]) / w,
        ))
    }

    /// Resamples the raw camera photo into a square disc-centered RGBA image spanning `[-canvas_radius_mm, +canvas_radius_mm]`.
    pub fn rectify_rgba(
        &self,
        src_rgba: &[u8],
        src_w: usize,
        src_h: usize,
        canvas_radius_mm: f64,
        out_dim: usize,
    ) -> Result<Vec<u8>> {
        if src_rgba.is_empty() || src_w == 0 || src_h == 0 || out_dim < 32 {
            return Err(DiscError::InvalidParameters("Некорректные размеры для выравнивания фото".into()));
        }
        let inv = self.disc_to_source_matrix()?;
        let step = (2.0 * canvas_radius_mm) / (out_dim as f64);
        let r2_limit = canvas_radius_mm * canvas_radius_mm;
        let w_max = (src_w - 1) as f64;
        let h_max = (src_h - 1) as f64;

        // C# CalibrationPhotoService parity: out-of-disc and unmapped pixels are opaque
        // WHITE, not transparent black — auto-trace gradient polarity at the rim depends on it.
        let mut out = vec![255u8; out_dim * out_dim * 4];
        out.par_chunks_mut(out_dim * 4)
            .enumerate()
            .for_each(|(py, row)| {
                let y_mm = ((py as f64) + 0.5) * step - canvas_radius_mm;
                for px in 0..out_dim {
                    let x_mm = ((px as f64) + 0.5) * step - canvas_radius_mm;
                    let idx = px * 4;
                    if x_mm * x_mm + y_mm * y_mm > r2_limit {
                        continue;
                    }
                    let denom = inv[6] * x_mm + inv[7] * y_mm + inv[8];
                    if !denom.is_finite() || denom.abs() < 1e-12 {
                        continue;
                    }
                    let sx = (inv[0] * x_mm + inv[1] * y_mm + inv[2]) / denom;
                    let sy = (inv[3] * x_mm + inv[4] * y_mm + inv[5]) / denom;
                    if !sx.is_finite() || !sy.is_finite() || sx < 0.0 || sy < 0.0 || sx > w_max || sy > h_max {
                        continue;
                    }
                    let x0 = (sx.floor() as usize).min(src_w - 1);
                    let y0 = (sy.floor() as usize).min(src_h - 1);
                    let x1 = (x0 + 1).min(src_w - 1);
                    let y1 = (y0 + 1).min(src_h - 1);
                    let fx = sx - (x0 as f64);
                    let fy = sy - (y0 as f64);
                    for ch in 0..3 {
                        let i00 = (y0 * src_w + x0) * 4 + ch;
                        let i10 = (y0 * src_w + x1) * 4 + ch;
                        let i01 = (y1 * src_w + x0) * 4 + ch;
                        let i11 = (y1 * src_w + x1) * 4 + ch;
                        let v00 = src_rgba[i00] as f64;
                        let v10 = src_rgba[i10] as f64;
                        let v01 = src_rgba[i01] as f64;
                        let v11 = src_rgba[i11] as f64;
                        let top = v00 * (1.0 - fx) + v10 * fx;
                        let bot = v01 * (1.0 - fx) + v11 * fx;
                        row[idx + ch] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
                    }
                    row[idx + 3] = 255;
                }
            });
        Ok(out)
    }
}

fn invert_3x3(m: &[f64; 9]) -> Option<[f64; 9]> {
    let c00 = m[4] * m[8] - m[5] * m[7];
    let c01 = m[5] * m[6] - m[3] * m[8];
    let c02 = m[3] * m[7] - m[4] * m[6];
    let c10 = m[2] * m[7] - m[1] * m[8];
    let c11 = m[0] * m[8] - m[2] * m[6];
    let c12 = m[1] * m[6] - m[0] * m[7];
    let c20 = m[1] * m[5] - m[2] * m[4];
    let c21 = m[2] * m[3] - m[0] * m[5];
    let c22 = m[0] * m[4] - m[1] * m[3];
    let det = m[0] * c00 + m[1] * c01 + m[2] * c02;
    let scale = (m[0] * c00).abs() + (m[1] * c01).abs() + (m[2] * c02).abs();
    if !det.is_finite() || det.abs() <= (scale * 1e-12).max(1e-20) {
        return None;
    }
    Some([
        c00 / det,
        c10 / det,
        c20 / det,
        c01 / det,
        c11 / det,
        c21 / det,
        c02 / det,
        c12 / det,
        c22 / det,
    ])
}

/// Suggests `count` evenly spaced initial control points around OuterRim and CenterHole for fast dragging.
pub fn suggest_photo_contours(img_w: usize, img_h: usize, count: usize) -> (Vec<(f64, f64)>, Vec<(f64, f64)>) {
    let n = count.clamp(3, 16);
    let cx = (img_w as f64 - 1.0).max(1.0) * 0.5;
    let cy = (img_h as f64 - 1.0).max(1.0) * 0.5;
    let r_out = (img_w.min(img_h) as f64) * 0.42;
    let r_hole = r_out * 0.125;
    let make_ring = |r: f64| -> Vec<(f64, f64)> {
        (0..n)
            .map(|i| {
                let ang = -PI * 0.5 + (2.0 * PI * (i as f64)) / (n as f64);
                (cx + r * ang.cos(), cy + r * ang.sin())
            })
            .collect()
    };
    (make_ring(r_out), make_ring(r_hole))
}

/// Rectifies disc photo using outer rim points and center hole points.
/// When >= 5 points are supplied on both rings, jointly refines a 7-DOF projective homography
/// via C#-parity affine-ellipse initialization, projective hole-eccentricity seeding, and
/// Sampson geometric residual minimization. Otherwise falls back to Pratt circle similarity.
pub fn rectify_disc_photo(
    outer_pixels: &[(f64, f64)],
    hole_pixels: &[(f64, f64)],
    physical_outer_radius_mm: f64,
    physical_hole_radius_mm: f64,
) -> Result<PhotoRectification> {
    if !physical_outer_radius_mm.is_finite()
        || !physical_hole_radius_mm.is_finite()
        || physical_outer_radius_mm < 10.0
        || physical_outer_radius_mm > 100.0
        || physical_hole_radius_mm <= 0.0
        || physical_hole_radius_mm >= physical_outer_radius_mm * 0.5
    {
        return Err(DiscError::InvalidGeometry(
            "Некорректные физические размеры диска и центрального отверстия (обычный диск: 60 мм / 7.5 мм).".into(),
        ));
    }

    let outer_circle = fit_circle_pratt(outer_pixels)?;
    let hole_circle = fit_circle_pratt(hole_pixels)?;

    let mm_per_pixel = physical_outer_radius_mm / outer_circle.r;
    let dx_px = outer_circle.cx - hole_circle.cx;
    let dy_px = outer_circle.cy - hole_circle.cy;
    let center_offset_mm = (dx_px * dx_px + dy_px * dy_px).sqrt() * mm_per_pixel;

    let hole_r_mm = hole_circle.r * mm_per_pixel;
    if hole_r_mm < 4.5 || hole_r_mm > 12.0 {
        return Err(DiscError::InvalidGeometry(format!(
            "Измеренный радиус отверстия ({:.2} мм) не соответствует стандартному ~7.5 мм",
            hole_r_mm
        )));
    }

    // Similarity baseline from outer rim circle (used when < 5 points supplied)
    let sim_scale = physical_outer_radius_mm / outer_circle.r;
    let sim_m = [
        sim_scale,
        0.0,
        -sim_scale * outer_circle.cx,
        0.0,
        sim_scale,
        -sim_scale * outer_circle.cy,
        0.0,
        0.0,
        1.0,
    ];

    if outer_pixels.len() < 5 || hole_pixels.len() < 5 {
        return Ok(PhotoRectification {
            source_to_disc: sim_m,
            outer_circle_px: outer_circle,
            hole_circle_px: hole_circle,
            mm_per_pixel,
            center_offset_mm,
            outer_rms_px: outer_circle.rms,
            hole_rms_px: hole_circle.rms,
            used_projective: false,
        });
    }

    let (min_x, max_x, min_y, max_y) = outer_pixels.iter().fold(
        (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY),
        |(ax0, ax1, ay0, ay1), &(x, y)| (ax0.min(x), ax1.max(x), ay0.min(y), ay1.max(y)),
    );
    let center_x = 0.5 * (min_x + max_x);
    let center_y = 0.5 * (min_y + max_y);
    let source_scale = 0.5 * (max_x - min_x).max(max_y - min_y);
    if !source_scale.is_finite() || source_scale < 5.0 {
        return Err(DiscError::InvalidGeometry(
            "Диск на фотографии слишком мал для устойчивой коррекции перспективы.".into(),
        ));
    }

    let outer: Vec<(f64, f64)> = outer_pixels
        .iter()
        .map(|&(x, y)| ((x - center_x) / source_scale, (y - center_y) / source_scale))
        .collect();
    let hole: Vec<(f64, f64)> = hole_pixels
        .iter()
        .map(|&(x, y)| ((x - center_x) / source_scale, (y - center_y) / source_scale))
        .collect();

    if !is_spread_norm(&outer) || !is_spread_norm(&hole) {
        return Err(DiscError::InvalidGeometry(
            "Точки контура дублируются или лежат почти на одной прямой — распределите их по окружности.".into(),
        ));
    }

    let initial = initial_affine_ellipse(&outer).ok_or_else(|| {
        DiscError::InvalidGeometry(
            "По точкам внешнего края не удаётся построить устойчивый эллипс — проверьте разметку края диска.".into(),
        )
    })?;

    let a0 = initial[0].exp();
    let d0 = initial[3].exp();
    let hole_extent = hole
        .iter()
        .map(|&(px, py)| {
            let u = a0 * px + initial[1] * py + initial[2];
            let v = d0 * py + initial[4];
            u.hypot(v)
        })
        .sum::<f64>()
        / (hole.len() as f64);
    if !(0.015..=0.9).contains(&hole_extent) {
        return Err(DiscError::InvalidGeometry(
            "Отверстие не соответствует внешнему контуру — проверьте, что отмечено физическое отверстие в центре.".into(),
        ));
    }

    let ratio = physical_hole_radius_mm / physical_outer_radius_mm;
    let w_out = 1.0 / (outer.len() as f64).sqrt();
    let w_hol = 1.0 / (hole.len() as f64).sqrt();
    let mut data: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(outer.len() + hole.len());
    for &(x, y) in &outer {
        data.push((x, y, 1.0, w_out));
    }
    for &(x, y) in &hole {
        data.push((x, y, ratio, w_hol));
    }

    let mut seeds = Vec::with_capacity(6);
    if let Some(joint) = initial_joint_projection(&initial, &hole, ratio) {
        seeds.push(joint);
    }
    for (gx, gy) in [(0.0, 0.0), (0.25, 0.0), (-0.25, 0.0), (0.0, 0.25), (0.0, -0.25)] {
        let mut s = initial;
        s[5] = gx;
        s[6] = gy;
        seeds.push(s);
    }

    let mut best: Option<[f64; 7]> = None;
    let mut best_cost = f64::INFINITY;
    for seed in seeds {
        let (sol, cost) = optimize_sampson(seed, &data);
        if cost.is_finite() && cost < best_cost {
            best = Some(sol);
            best_cost = cost;
        }
        if best_cost < 1e-20 {
            break;
        }
    }

    let best = best.ok_or_else(|| {
        DiscError::InvalidGeometry(
            "Совместная проекция внешнего края и отверстия не сошлась — проверьте расстановку точек.".into(),
        )
    })?;

    let a = best[0].exp();
    let b = best[1];
    let c = best[2];
    let d = best[3].exp();
    let e = best[4];
    let g = best[5];
    let h = best[6];
    let rad = physical_outer_radius_mm;

    let proj_m = [
        rad * a / source_scale,
        rad * b / source_scale,
        rad * (c - (a * center_x + b * center_y) / source_scale),
        0.0,
        rad * d / source_scale,
        rad * (e - d * center_y / source_scale),
        g / source_scale,
        h / source_scale,
        1.0 - (g * center_x + h * center_y) / source_scale,
    ];

    let rect = PhotoRectification {
        source_to_disc: proj_m,
        outer_circle_px: outer_circle,
        hole_circle_px: hole_circle,
        mm_per_pixel,
        center_offset_mm,
        outer_rms_px: outer_circle.rms,
        hole_rms_px: hole_circle.rms,
        used_projective: true,
    };

    let inv = rect.disc_to_source_matrix()?;
    let horizon_var = rad * inv[6].hypot(inv[7]);
    if inv[8].abs() <= horizon_var * 1.02 + 1e-12 {
        return Err(DiscError::InvalidGeometry(
            "Угол съёмки или расстановка точек вызывают вырождение проекции (горизонт внутри диска).".into(),
        ));
    }

    if !covers_circle(outer_pixels, &rect) || !covers_circle(hole_pixels, &rect) {
        return Err(DiscError::InvalidGeometry(
            "Точки контура сосредоточены с одной стороны — распределите их по всей окружности.".into(),
        ));
    }

    let (outer_rms_px, outer_max_px) = residual_on_projected_circle(outer_pixels, &rect, physical_outer_radius_mm)?;
    let (hole_rms_px, hole_max_px) = residual_on_projected_circle(hole_pixels, &rect, physical_hole_radius_mm)?;

    // C#-parity acceptance gate (CalibrationPhotoRectifier): a rectification that cannot
    // fit both physical circles simultaneously must fail, not silently proceed.
    let tolerance = 2.0_f64.max(source_scale * 0.006);
    if outer_rms_px > tolerance || hole_rms_px > tolerance || outer_max_px.max(hole_max_px) > tolerance * 3.0 {
        return Err(DiscError::InvalidGeometry(format!(
            "Две физические окружности не согласуются одновременно: ошибка внешнего края {:.2} px, отверстия {:.2} px. Проверьте разметку отверстия, внешнего края и размер диска.",
            outer_rms_px, hole_rms_px
        )));
    }

    Ok(PhotoRectification {
        source_to_disc: proj_m,
        outer_circle_px: outer_circle,
        hole_circle_px: hole_circle,
        mm_per_pixel,
        center_offset_mm,
        outer_rms_px,
        hole_rms_px,
        used_projective: true,
    })
}

fn is_spread_norm(pts: &[(f64, f64)]) -> bool {
    for i in 0..pts.len() {
        for j in 0..i {
            let dx = pts[i].0 - pts[j].0;
            let dy = pts[i].1 - pts[j].1;
            if dx * dx + dy * dy < 1e-10 {
                return false;
            }
        }
    }
    let nf = pts.len() as f64;
    let mx = pts.iter().map(|p| p.0).sum::<f64>() / nf;
    let my = pts.iter().map(|p| p.1).sum::<f64>() / nf;
    let mut xx = 0.0;
    let mut yy = 0.0;
    let mut xy = 0.0;
    for &(x, y) in pts {
        let ux = x - mx;
        let uy = y - my;
        xx += ux * ux;
        yy += uy * uy;
        xy += ux * uy;
    }
    xx + yy > 1e-6 && (xx * yy - xy * xy) > (xx + yy) * (xx + yy) * 1e-5
}

fn initial_affine_ellipse(pts: &[(f64, f64)]) -> Option<[f64; 7]> {
    let nf = pts.len() as f64;
    let mean_x = pts.iter().map(|p| p.0).sum::<f64>() / nf;
    let mean_y = pts.iter().map(|p| p.1).sum::<f64>() / nf;
    let mut normal = [[0.0f64; 5]; 5];
    let mut right = [0.0f64; 5];
    for &(px, py) in pts {
        let x = px - mean_x;
        let y = py - mean_y;
        let row = [x * x, 2.0 * x * y, y * y, x, y];
        for i in 0..5 {
            right[i] += row[i];
            for j in 0..5 {
                normal[i][j] += row[i] * row[j];
            }
        }
    }
    let q = solve_linear_system::<5>(&mut normal, &mut right)?;
    let det = q[0] * q[2] - q[1] * q[1];
    if q[0] <= 0.0 || q[2] <= 0.0 || det <= 1e-10 {
        return None;
    }
    let cx = -(q[2] * q[3] - q[1] * q[4]) / (2.0 * det);
    let cy = -(q[0] * q[4] - q[1] * q[3]) / (2.0 * det);
    let k = 1.0 + q[0] * cx * cx + 2.0 * q[1] * cx * cy + q[2] * cy * cy;
    if k <= 0.0 {
        return None;
    }
    let a = (q[0] / k).sqrt();
    let b = q[1] / (k * a);
    let d_sq = q[2] / k - b * b;
    if d_sq <= 1e-10 {
        return None;
    }
    let d = d_sq.sqrt();
    Some([
        a.ln(),
        b,
        -a * (cx + mean_x) - b * (cy + mean_y),
        d.ln(),
        -d * (cy + mean_y),
        0.0,
        0.0,
    ])
}

fn initial_joint_projection(outer_affine: &[f64; 7], hole: &[(f64, f64)], ratio: f64) -> Option<[f64; 7]> {
    let a = outer_affine[0].exp();
    let b = outer_affine[1];
    let c = outer_affine[2];
    let d = outer_affine[3].exp();
    let e = outer_affine[4];
    let norm_hole: Vec<(f64, f64)> = hole.iter().map(|&(x, y)| (a * x + b * y + c, d * y + e)).collect();
    let hole_ell = initial_affine_ellipse(&norm_hole)?;
    let cy = -hole_ell[4] / hole_ell[3].exp();
    let cx = -(hole_ell[2] + hole_ell[1] * cy) / hole_ell[0].exp();
    let length = cx.hypot(cy);
    if length < 1e-10 {
        return Some(*outer_affine);
    }
    if length >= 0.95 {
        return None;
    }
    let r2 = ratio * ratio;
    let one_minus_r2 = 1.0 - r2;
    let v = (2.0 * length) / (one_minus_r2 + (one_minus_r2 * one_minus_r2 + 4.0 * length * length * r2).sqrt());
    if v >= 0.98 {
        return None;
    }
    let nx = cx / length;
    let ny = cy / length;
    let vx = v * nx;
    let vy = v * ny;
    let gamma = 1.0 / (1.0 - v * v).sqrt();
    let ax = 1.0 + (gamma - 1.0) * nx * nx;
    let ay = 1.0 + (gamma - 1.0) * ny * ny;
    let cross = (gamma - 1.0) * nx * ny;
    let m = [
        ax * a,
        ax * b + cross * d,
        ax * c + cross * e - gamma * vx,
        cross * a,
        cross * b + ay * d,
        cross * c + ay * e - gamma * vy,
        -gamma * vx * a,
        -gamma * (vx * b + vy * d),
        gamma * (1.0 - vx * c - vy * e),
    ];
    let first_len = m[0].hypot(m[3]);
    if first_len <= 1e-12 || m[8].abs() <= 1e-12 {
        return None;
    }
    let cos_r = m[0] / first_len;
    let sin_r = m[3] / first_len;
    let scale = m[8];
    let new_a = first_len / scale;
    let new_b = (cos_r * m[1] + sin_r * m[4]) / scale;
    let new_c = (cos_r * m[2] + sin_r * m[5]) / scale;
    let new_d = (-sin_r * m[1] + cos_r * m[4]) / scale;
    let new_e = (-sin_r * m[2] + cos_r * m[5]) / scale;
    if new_a <= 0.0 || new_d <= 0.0 {
        return None;
    }
    Some([new_a.ln(), new_b, new_c, new_d.ln(), new_e, m[6] / scale, m[7] / scale])
}

fn evaluate_sampson(p: &[f64; 7], data: &[(f64, f64, f64, f64)]) -> Option<(Vec<f64>, f64)> {
    if p.iter().any(|v| !v.is_finite())
        || p[0].abs() > 7.0
        || p[3].abs() > 7.0
        || p[5].abs() > 10.0
        || p[6].abs() > 10.0
    {
        return None;
    }
    let a = p[0].exp();
    let d = p[3].exp();
    let det = a * d - a * p[4] * p[6] + p[1] * p[4] * p[5] - p[2] * d * p[5];
    let hx = -d * p[5];
    let hy = p[1] * p[5] - a * p[6];
    if det <= a * d * 1e-4 || a * d <= hx.hypot(hy) * 1.02 {
        return None;
    }
    let mut res = Vec::with_capacity(data.len());
    let mut cost = 0.0;
    for &(px, py, target_r, w_pt) in data {
        let u = a * px + p[1] * py + p[2];
        let v = d * py + p[4];
        let w = p[5] * px + p[6] * py + 1.0;
        let r2 = target_r * target_r;
        let gx = 2.0 * (a * u - r2 * p[5] * w);
        let gy = 2.0 * (p[1] * u + d * v - r2 * p[6] * w);
        let grad = gx.hypot(gy);
        if !w.is_finite() || !grad.is_finite() || w <= 0.03 || grad < 1e-12 {
            return None;
        }
        let err = ((u * u + v * v - r2 * w * w) / grad) * w_pt;
        cost += err * err;
        res.push(err);
    }
    Some((res, cost))
}

fn optimize_sampson(seed: [f64; 7], data: &[(f64, f64, f64, f64)]) -> ([f64; 7], f64) {
    let mut params_vec = seed;
    let Some((mut residual, mut cost)) = evaluate_sampson(&params_vec, data) else {
        return (seed, f64::INFINITY);
    };
    let mut damping = 1e-3;
    for _ in 0..120 {
        if !cost.is_finite() {
            break;
        }
        let mut jac = vec![[0.0f64; 7]; data.len()];
        let mut valid = true;
        for axis in 0..7 {
            let step = 1e-5 * 1.0f64.max(params_vec[axis].abs());
            let mut shifted = params_vec;
            shifted[axis] += step;
            if let Some((sample, _)) = evaluate_sampson(&shifted, data) {
                for i in 0..data.len() {
                    jac[i][axis] = (sample[i] - residual[i]) / step;
                }
            } else {
                valid = false;
                break;
            }
        }
        if !valid {
            break;
        }
        let mut normal = [[0.0f64; 7]; 7];
        let mut right = [0.0f64; 7];
        for i in 0..data.len() {
            for a_i in 0..7 {
                right[a_i] -= jac[i][a_i] * residual[i];
                for b_i in 0..=a_i {
                    normal[a_i][b_i] += jac[i][a_i] * jac[i][b_i];
                }
            }
        }
        for a_i in 0..7 {
            for b_i in (a_i + 1)..7 {
                normal[a_i][b_i] = normal[b_i][a_i];
            }
            normal[a_i][a_i] += damping * normal[a_i][a_i].max(1e-8);
        }
        let Some(delta) = solve_linear_system::<7>(&mut normal, &mut right) else {
            break;
        };
        let mut cand = params_vec;
        for k in 0..7 {
            cand[k] += delta[k];
        }
        if let Some((cand_res, cand_cost)) = evaluate_sampson(&cand, data) {
            if cand_cost < cost {
                let improvement = cost - cand_cost;
                params_vec = cand;
                residual = cand_res;
                cost = cand_cost;
                damping = (damping / 3.0).max(1e-10);
                if cost < 1e-22 || improvement < (cost * 1e-10).max(1e-22) {
                    break;
                }
                continue;
            }
        }
        damping *= 10.0;
        if damping > 1e12 {
            break;
        }
    }
    (params_vec, cost)
}

fn covers_circle(points: &[(f64, f64)], rect: &PhotoRectification) -> bool {
    let mut angles = Vec::with_capacity(points.len());
    for &(px, py) in points {
        let Ok((dx, dy)) = rect.source_to_disc_mm(px, py) else {
            return false;
        };
        angles.push(dy.atan2(dx));
    }
    angles.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut max_gap = angles[0] + 2.0 * PI - angles[angles.len() - 1];
    for i in 1..angles.len() {
        max_gap = max_gap.max(angles[i] - angles[i - 1]);
    }
    max_gap < PI * 0.95
}

fn residual_on_projected_circle(
    points: &[(f64, f64)],
    rect: &PhotoRectification,
    radius_mm: f64,
) -> Result<(f64, f64)> {
    let mut sq = 0.0;
    let mut max_d = 0.0f64;
    let step = 1e-5;
    for &(sx, sy) in points {
        let (dx, dy) = rect.source_to_disc_mm(sx, sy)?;
        let mut ang = dy.atan2(dx);
        for _ in 0..15 {
            let p = rect.disc_mm_to_source(radius_mm * ang.cos(), radius_mm * ang.sin())?;
            let q = rect.disc_mm_to_source(radius_mm * (ang + step).cos(), radius_mm * (ang + step).sin())?;
            let gx = (q.0 - p.0) / step;
            let gy = (q.1 - p.1) / step;
            let len = gx * gx + gy * gy;
            if len < 1e-12 {
                break;
            }
            let delta = (((p.0 - sx) * gx + (p.1 - sy) * gy) / len).clamp(-0.3, 0.3);
            ang -= delta;
            if delta.abs() < 1e-10 {
                break;
            }
        }
        let closest = rect.disc_mm_to_source(radius_mm * ang.cos(), radius_mm * ang.sin())?;
        let d = (closest.0 - sx).hypot(closest.1 - sy);
        sq += d * d;
        max_d = max_d.max(d);
    }
    Ok(((sq / (points.len() as f64)).sqrt(), max_d))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoarseFitResult {
    pub inner_radius_mm: f64,
    pub outer_radius_mm: f64,
    pub rms_error_mm: f64,
    pub updated_params: DiscParameters,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoarseAngleSweepResult {
    pub inner_radius_mm: f64,
    pub outer_radius_mm: f64,
    pub station_count: usize,
    pub sector_readings: usize,
    pub coverage_degrees: f64,
    pub degrees_per_turn_offset: [f64; 3],
    pub rms_error_mm: f64,
    pub updated_params: DiscParameters,
}

/// One measured Coarse band edge. `edge` is the radius-ascending slot 0..5
/// (B1 inner, B1 outer, B2 inner, B2 outer, B3 inner, B3 outer); coordinates in rectified mm.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct BandEdgePoint {
    pub edge: usize,
    pub x_mm: f64,
    pub y_mm: f64,
}

impl BandEdgePoint {
    pub fn radius_mm(&self) -> f64 {
        self.x_mm.hypot(self.y_mm)
    }
}

/// Fits inner_radius_mm and outer_radius_mm from measured radial edges of the 3 Coarse bands
/// ([3.5%, 17.0%, 30.5%, 51.0%, 70.5%, 95.5%]) using C#-parity nonlinear Gauss-Newton against
/// exact `DiscGeometry::at_progress(q)` (forcing zero cubic pitch during Coarse per `ParametersForGeometry`).
/// Each observation is keyed by its edge slot (C# `HasRequiredWideBandEdges` / `WideEdgeProgress`):
/// partial sets must include both edges of the innermost and outermost bands.
pub fn solve_radii_from_coarse_bands(
    measured_edges: &[(usize, f64)],
    base_params: &DiscParameters,
) -> Result<CoarseFitResult> {
    if measured_edges.len() < 4 {
        return Err(DiscError::InvalidGeometry(
            "Требуется минимум 4 края: внутренняя и внешняя границы полос B1 и B3".into(),
        ));
    }
    let mut obs: Vec<(usize, f64)> = measured_edges.to_vec();
    for &(e, rv) in &obs {
        if e >= COARSE_BAND_EDGES.len() {
            return Err(DiscError::InvalidGeometry(
                "Неверный номер края полосы (ожидается B1..B6)".into(),
            ));
        }
        if !rv.is_finite() || rv <= 7.5 || rv > 60.5 {
            return Err(DiscError::InvalidGeometry(
                "Измеренный радиус границы полосы должен находиться между 7.5 и 60 мм".into(),
            ));
        }
    }
    obs.sort_by_key(|&(e, _)| e);
    if obs.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(DiscError::InvalidGeometry(
            "Каждый край B1..B6 может быть измерен только один раз".into(),
        ));
    }
    let has_edge = |e: usize| obs.iter().any(|&(ee, _)| ee == e);
    if !(has_edge(0) && has_edge(1) && has_edge(4) && has_edge(5)) {
        return Err(DiscError::InvalidGeometry(
            "Отметьте внутреннюю и внешнюю границы крайней внутренней (B1) и крайней внешней (B3) полос".into(),
        ));
    }
    let coarse_base = params_for_coarse_geometry(base_params);
    let edge_progress = coarse_band_edge_progress(&coarse_base);
    let p: Vec<f64> = obs.iter().map(|&(e, _)| edge_progress[e]).collect();
    let r: Vec<f64> = obs.iter().map(|&(_, rv)| rv).collect();
    let n = obs.len();
    for i in 1..n {
        if r[i] <= r[i - 1] {
            return Err(DiscError::InvalidGeometry(
                "Радиусы границ полос B1..B6 должны строго возрастать от центра к краю".into(),
            ));
        }
    }

    // C#-parity interior-consistency gate (CalibrationRingFitter): every interior edge must
    // agree within 0.40 mm with the squared-radius interpolation of the extreme edges.
    if n >= 3 {
        let (q0, q1) = (p[0], p[n - 1]);
        let (r0, r1) = (r[0], r[n - 1]);
        for i in 1..n - 1 {
            let frac = (p[i] - q0) / (q1 - q0);
            let predicted = ((1.0 - frac) * r0 * r0 + frac * r1 * r1).sqrt();
            if (r[i] - predicted).abs() > 0.40 {
                return Err(DiscError::InvalidGeometry(
                    "Промежуточная граница расходится с положением, вычисленным по крайним границам, более чем на 0.40 мм — проверьте номера полос и выборку краёв.".into(),
                ));
            }
        }
    }

    // Seed with linear regression r^2 = A + B * p
    let nf = n as f64;
    let mean_p = p.iter().sum::<f64>() / nf;
    let mean_r2 = r.iter().map(|&rv| rv * rv).sum::<f64>() / nf;
    let mut num = 0.0;
    let mut den = 0.0;
    for i in 0..n {
        let dp = p[i] - mean_p;
        num += dp * (r[i] * r[i] - mean_r2);
        den += dp * dp;
    }
    if den.abs() < 1e-12 {
        return Err(DiscError::InvalidGeometry("Значения прогресса совпадают".into()));
    }
    let b_coef = num / den;
    let a_coef = mean_r2 - b_coef * mean_p;
    if a_coef <= 0.0 || b_coef <= 0.0 {
        return Err(DiscError::InvalidGeometry(
            "Нефизичный результат аппроксимации радиусов (проверьте порядок измерений)".into(),
        ));
    }

    let mut cand = coarse_base.clone();
    cand.inner_radius_mm = a_coef.sqrt().clamp(12.0, 42.0);
    cand.outer_radius_mm = (a_coef + b_coef).sqrt().clamp(cand.inner_radius_mm + 5.0, 60.0);
    if cand.family == crate::params::DiscFamily::BluRay && cand.outer_radius_mm > 60.0 {
        cand.outer_radius_mm = 60.0;
    }

    let residuals = |c: &DiscParameters| -> Option<Vec<f64>> {
        c.validate().ok()?;
        let geom = DiscGeometry::new(c).ok()?;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(geom.at_progress(p[i]).0 - r[i]);
        }
        Some(out)
    };

    let invalid_fit = || {
        DiscError::InvalidGeometry(
            "Не удаётся подобрать допустимые радиусы по измеренным границам — проверьте выбранные края полос.".into(),
        )
    };

    let Some(mut res) = residuals(&cand) else {
        return Err(DiscError::InvalidGeometry("Исходные параметры геометрии недействительны".into()));
    };
    let mut cost: f64 = res.iter().map(|v| v * v).sum();
    let track_len = cand.track_length_mm();

    // 2-parameter damped Gauss-Newton against exact geometry (matches CalibrationRingFitter.Fit)
    for _ in 0..30 {
        let band = cand.outer_radius_mm - cand.inner_radius_mm;
        let h = 0.0001_f64.min(0.25 * band.min((track_len - band).max(1e-3))).max(1e-7);
        let ho = if cand.family == crate::params::DiscFamily::BluRay && cand.outer_radius_mm + h > 60.0 {
            -h
        } else {
            h
        };
        let mut p_in = cand.clone();
        p_in.inner_radius_mm += h;
        let mut p_out = cand.clone();
        p_out.outer_radius_mm += ho;
        let (Some(ri), Some(ro)) = (residuals(&p_in), residuals(&p_out)) else {
            break;
        };
        let (mut aa, mut ab, mut bb, mut ar, mut br) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for i in 0..n {
            let a = (ri[i] - res[i]) / h;
            let b = (ro[i] - res[i]) / ho;
            aa += a * a;
            ab += a * b;
            bb += b * b;
            ar += a * res[i];
            br += b * res[i];
        }
        let det = aa * bb - ab * ab;
        if !det.is_finite() || det <= 1e-12 * aa * bb {
            return Err(invalid_fit());
        }
        let inner_step = (ab * br - bb * ar) / det;
        let outer_step = (ab * ar - aa * br) / det;
        let largest = inner_step.abs().max(outer_step.abs());
        if !largest.is_finite() {
            return Err(invalid_fit());
        }
        if largest < 1e-8 {
            break;
        }
        let mut improved = false;
        let mut frac = 1.0;
        while frac >= 1.0 / 1024.0 {
            let mut next = cand.clone();
            next.inner_radius_mm += frac * inner_step;
            next.outer_radius_mm += frac * outer_step;
            if next.inner_radius_mm > 7.5
                && next.outer_radius_mm > next.inner_radius_mm
                && next.outer_radius_mm - next.inner_radius_mm < next.track_length_mm()
                && (next.family != crate::params::DiscFamily::BluRay || next.outer_radius_mm <= 60.0)
            {
                if let Some(trial) = residuals(&next) {
                    let new_cost: f64 = trial.iter().map(|v| v * v).sum();
                    if new_cost.is_finite() && new_cost < cost {
                        cand = next;
                        res = trial;
                        cost = new_cost;
                        improved = true;
                        break;
                    }
                }
            }
            frac *= 0.5;
        }
        if !improved {
            // Noisy measurements have a nonzero minimum: a few-nanometre step whose cost
            // difference rounds away is convergence, anything larger is a stalled fit.
            if largest < 1e-5 {
                break;
            }
            return Err(invalid_fit());
        }
    }

    if cand.inner_radius_mm < 7.5 || cand.outer_radius_mm > 60.0 + 1e-6 {
        return Err(DiscError::InvalidGeometry(
            "Рассчитанные по Coarse радиусы выходят за физические пределы диска (7.5–60 мм)".into(),
        ));
    }

    let rms_error_mm = (cost / nf).sqrt();
    let mut updated = base_params.clone();
    updated.inner_radius_mm = cand.inner_radius_mm;
    updated.outer_radius_mm = cand.outer_radius_mm;
    updated.validate()?;

    Ok(CoarseFitResult {
        inner_radius_mm: cand.inner_radius_mm,
        outer_radius_mm: cand.outer_radius_mm,
        rms_error_mm,
        updated_params: updated,
    })
}

/// Ports `CalibrationAngleSweepReader` + `CalibrationAngleSweepTemplates` from C#:
/// refines the 6 Coarse band edges across 16 azimuthal sectors (17 rays per sector),
/// locates the chirped angular pilot turning point (`VirtualRadius == actual radius`),
/// and extracts precision `(R_in, R_out)` plus per-station `DegreesPerTurnOffset`.
pub fn read_coarse_angle_sweep(
    rect_rgba: &[u8],
    dim: usize,
    canvas_radius_mm: f64,
    gen_params: &DiscParameters,
    observed_band_radii_mm: &[f64],
    preferred_angle_deg: Option<f64>,
) -> Result<CoarseAngleSweepResult> {
    if dim < 64 || rect_rgba.len() < dim * dim * 4 || !canvas_radius_mm.is_finite() || canvas_radius_mm <= 7.5 {
        return Err(DiscError::InvalidGeometry("Выровненное изображение диска отсутствует".into()));
    }
    if observed_band_radii_mm.len() < 6 {
        return Err(DiscError::InvalidGeometry(
            "Для чтения угловой модуляции требуются все 6 границ полос (B1..B6)".into(),
        ));
    }
    let coarse_p = params_for_coarse_geometry(gen_params);
    let edges: Vec<(usize, f64)> = observed_band_radii_mm
        .iter()
        .take(6)
        .enumerate()
        .map(|(i, &rv)| (i, rv))
        .collect();
    let radial = solve_radii_from_coarse_bands(&edges, &coarse_p)?;
    let stations = CoarseAngleSweepStation::build_all(&coarse_p).ok_or_else(|| {
        DiscError::InvalidGeometry("Параметры диска не поддерживают AngleSweep".into())
    })?;
    let nominal = DiscGeometry::new(&coarse_p)?;
    let span_sq = radial.outer_radius_mm * radial.outer_radius_mm
        - radial.inner_radius_mm * radial.inner_radius_mm;
    let track_len = coarse_p.track_length_mm();

    let half = (dim as f64 - 1.0) * 0.5;
    let px_per_mm = half / canvas_radius_mm;
    let sample_rgb = |xm: f64, ym: f64| -> [f64; 3] {
        let fx = half + xm * px_per_mm;
        let fy = half + ym * px_per_mm;
        if !fx.is_finite() || !fy.is_finite() || fx < 0.0 || fy < 0.0
            || fx >= (dim - 1) as f64 || fy >= (dim - 1) as f64
        {
            return [0.0; 3];
        }
        let x0 = fx.floor() as usize;
        let y0 = fy.floor() as usize;
        let x1 = (x0 + 1).min(dim - 1);
        let y1 = (y0 + 1).min(dim - 1);
        let dx = fx - x0 as f64;
        let dy = fy - y0 as f64;
        let mut out = [0.0; 3];
        for c in 0..3 {
            let v00 = rect_rgba[(y0 * dim + x0) * 4 + c] as f64 / 255.0;
            let v10 = rect_rgba[(y0 * dim + x1) * 4 + c] as f64 / 255.0;
            let v01 = rect_rgba[(y1 * dim + x0) * 4 + c] as f64 / 255.0;
            let v11 = rect_rgba[(y1 * dim + x1) * 4 + c] as f64 / 255.0;
            let top = v00 * (1.0 - dx) + v10 * dx;
            let bot = v01 * (1.0 - dx) + v11 * dx;
            out[c] = top * (1.0 - dy) + bot * dy;
        }
        out
    };

    const RAYS: usize = 17;
    const STEP: f64 = 0.05;
    const TRIM: usize = 3;

    let median_f64 = |vals: &[f64]| -> f64 {
        let mut s = vals.to_vec();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        0.5 * (s[(s.len() - 1) / 2] + s[s.len() / 2])
    };

    let find_edge = |nom_r: f64, dirs: &[(f64, f64)]| -> Option<f64> {
        let mut found = Vec::with_capacity(RAYS);
        for &(sin_a, cos_a) in dirs {
            let mut peak = 0.0;
            let mut r_best = nom_r;
            for i in -14..=14 {
                let r = nom_r + 0.05 * (i as f64);
                let a = sample_rgb((r - 0.13) * cos_a, (r - 0.13) * sin_a);
                let b = sample_rgb((r + 0.13) * cos_a, (r + 0.13) * sin_a);
                let d2 = (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2);
                if d2 > peak {
                    peak = d2;
                    r_best = r;
                }
            }
            if peak > 0.012 * 0.012 && (r_best - nom_r).abs() < 0.69 {
                found.push(r_best);
            }
        }
        if found.len() < (RAYS + 1) / 2 {
            return None;
        }
        let med = median_f64(&found);
        let dev: Vec<f64> = found.iter().map(|v| (v - med).abs()).collect();
        if median_f64(&dev) <= 0.18 { Some(med) } else { None }
    };

    let high_pass = |vals: &mut [f64]| {
        let len = vals.len();
        let box_blur = |src: &[f64], dst: &mut [f64]| {
            const HALF: isize = 11;
            let mut sum = 0.0;
            for i in -HALF..=HALF {
                let idx = i.clamp(0, len as isize - 1) as usize;
                sum += src[idx];
            }
            for i in 0..len {
                dst[i] = sum / ((2 * HALF + 1) as f64);
                let add_idx = (i as isize + HALF + 1).min(len as isize - 1) as usize;
                let sub_idx = (i as isize - HALF).max(0) as usize;
                sum += src[add_idx] - src[sub_idx];
            }
        };
        let mut tmp = vec![0.0; len];
        let mut bg = vec![0.0; len];
        box_blur(vals, &mut tmp);
        box_blur(&tmp, &mut bg);
        for i in 0..len {
            vals[i] -= bg[i];
        }
    };

    let locate = |st: &CoarseAngleSweepStation, intercept: f64, slope: f64, dirs: &[(f64, f64)]| -> Option<(f64, f64, f64)> {
        let lo = (intercept + slope * st.start_progress).max(0.0).sqrt() + 0.48;
        let hi = (intercept + slope * st.end_progress).max(0.0).sqrt() - 0.48;
        let n = ((hi - lo) / STEP) as isize + 1;
        if !lo.is_finite() || !hi.is_finite() || !(38..=500).contains(&n) {
            return None;
        }
        let n = n as usize;
        let mut rows = vec![vec![[0.0f64; 3]; n]; RAYS];
        let mut ch_energy = [0.0f64; 3];
        for j in 0..RAYS {
            let (sa, ca) = dirs[j];
            for k in 0..n {
                let r = lo + (k as f64) * STEP;
                rows[j][k] = sample_rgb(r * ca, r * sa);
            }
            let mut ch_buf = vec![0.0; n];
            for comp in 0..3 {
                for k in 0..n {
                    ch_buf[k] = rows[j][k][comp];
                }
                high_pass(&mut ch_buf);
                for k in 0..n {
                    rows[j][k][comp] = ch_buf[k];
                    ch_energy[comp] += ch_buf[k] * ch_buf[k];
                }
            }
        }
        let mut ch = if ch_energy[1] > ch_energy[0] { 1 } else { 0 };
        if ch_energy[2] > ch_energy[ch] {
            ch = 2;
        }
        let mut cos_p = vec![0.0; n];
        let mut sin_p = vec![0.0; n];
        let (mut power, mut cos_w, mut sin_w) = (0.0, 0.0, 0.0);
        for j in 0..RAYS {
            let ang = ((j as f64) / ((RAYS - 1) as f64) - 0.5) * (PI / 4.0);
            let (s, c) = (ang.sin(), ang.cos());
            cos_w += c * c;
            sin_w += s * s;
            for k in 0..n {
                let y = rows[j][k][ch];
                cos_p[k] += y * c;
                sin_p[k] += y * s;
                if k >= TRIM && k < n - TRIM {
                    power += y * y;
                }
            }
        }
        let slope_power: f64 = (TRIM..n - TRIM).map(|k| sin_p[k] * sin_p[k]).sum();
        let usable = (n - 2 * TRIM) as f64;
        if power <= usable * (RAYS as f64) * 0.001 * 0.001
            || slope_power <= usable * (0.0008 * sin_w).powi(2)
        {
            return None;
        }

        let swept_slope = (st.end_virtual_radius_mm.powi(2) - st.start_virtual_radius_mm.powi(2))
            / (st.end_progress - st.start_progress);

        let mut candidates: Vec<(f64, f64, f64, f64)> = Vec::new();
        let mut a_buf = vec![0.0; n];
        let mut b_buf = vec![0.0; n];
        let mut center = lo + 0.10;
        while center < hi - 0.10 {
            let q = (center * center - intercept) / slope;
            let v = st.virtual_radius_at(q);
            let curvature = track_len * (span_sq - swept_slope) / (2.0 * v * v * v)
                * (2.0 * center / slope).powi(2);
            let offset = lo - center;
            let mut best_score = (0.0f64, 0.0f64, 0.0f64);
            for sigma in [0.11_f64, 0.20, 0.30] {
                let z = curvature * sigma * sigma;
                let div = 1.0 + z * z;
                let decay = -0.5 * (curvature * sigma).powi(2) / div;
                let omega = 0.5 * curvature / div;
                for k in 0..n {
                    let x2 = (offset + STEP * (k as f64)).powi(2);
                    let amp = (decay * x2).exp();
                    a_buf[k] = amp * (omega * x2).cos();
                    b_buf[k] = amp * (omega * x2).sin();
                }
                high_pass(&mut a_buf);
                high_pass(&mut b_buf);
                let (mut aa, mut ab, mut bb, mut a_c, mut b_s, mut b_c, mut a_s) =
                    (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
                for k in TRIM..n - TRIM {
                    aa += a_buf[k] * a_buf[k];
                    bb += b_buf[k] * b_buf[k];
                    ab += a_buf[k] * b_buf[k];
                    a_c += a_buf[k] * cos_p[k];
                    b_s += b_buf[k] * sin_p[k];
                    b_c += b_buf[k] * cos_p[k];
                    a_s += a_buf[k] * sin_p[k];
                }
                let uu = aa * cos_w + bb * sin_w;
                let vv = bb * cos_w + aa * sin_w;
                let uv = ab * (cos_w - sin_w);
                let det = uu * vv - uv * uv;
                if det <= 1e-12 {
                    continue;
                }
                for hand in [-1.0_f64, 1.0_f64] {
                    let yu = a_c - hand * b_s;
                    let yv = b_c + hand * a_s;
                    let u = (yu * vv - yv * uv) / det;
                    let v_coef = (yv * uu - yu * uv) / det;
                    let corr = ((u * yu + v_coef * yv).max(0.0) / power).sqrt();
                    if corr <= best_score.0 {
                        continue;
                    }
                    let gain = (2.0 * hand * sin_w * (v_coef * a_s - u * b_s)
                        - sin_w * sin_w * (v_coef * v_coef * aa + u * u * bb - 2.0 * u * v_coef * ab))
                        / slope_power;
                    best_score = (corr, gain, u.hypot(v_coef));
                }
            }
            candidates.push((center, best_score.0, best_score.1, best_score.2));
            center += 0.025;
        }

        let best = candidates
            .iter()
            .copied()
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))?;
        let (br, corr, gain, amp) = best;
        if corr < 0.24 || gain < -0.60 || amp < 0.004 || br < lo + 0.16 || br > hi - 0.16 {
            return None;
        }
        if candidates.iter().any(|&(r, c, _, _)| (r - br).abs() > 0.27 && c > corr * 0.94) {
            return None;
        }
        let lock_q = (br * br - intercept) / slope;
        Some((lock_q, st.virtual_radius_at(lock_q), gain))
    };

    let first = preferred_angle_deg.unwrap_or(0.0);
    let mut readings: Vec<(f64, f64, f64, [f64; 3])> = Vec::new();
    let mut max_stations = 0usize;
    let mut inconsistent = false;

    for sector in 0..16 {
        let angle = (first + (sector as f64) * 22.5 + 360.0) % 360.0;
        let dirs: Vec<(f64, f64)> = (0..RAYS)
            .map(|i| {
                let rad = (angle + ((i as f64) / ((RAYS - 1) as f64) - 0.5) * 45.0).to_radians();
                (rad.sin(), rad.cos())
            })
            .collect();
        let mut pts = Vec::with_capacity(3);
        for st_idx in 0..3 {
            let st = &stations[st_idx];
            // Rust stores observed_band_radii_mm monotonically [B1_in, B1_out, B2_in, B2_out, B3_in, B3_out]
            let Some(ri) = find_edge(observed_band_radii_mm[2 * st_idx], &dirs) else {
                continue;
            };
            let Some(ro) = find_edge(observed_band_radii_mm[2 * st_idx + 1], &dirs) else {
                continue;
            };
            if ro <= ri {
                continue;
            }
            let slope = (ro * ro - ri * ri) / (st.band_end_q - st.band_start_q);
            let intercept = ri * ri - slope * st.band_start_q;
            if let Some(anchor) = locate(st, intercept, slope, &dirs) {
                pts.push(anchor);
            }
        }
        max_stations = max_stations.max(pts.len());
        if pts.len() != 3 || !pts.iter().any(|p| p.2 > 0.15) || pts.iter().map(|p| p.2).sum::<f64>() < 0.15 {
            continue;
        }
        let (left, middle, right) = (pts[0], pts[1], pts[2]);
        let end_sq = left.1 * left.1
            + (middle.0 - left.0) / (right.0 - left.0) * (right.1 * right.1 - left.1 * left.1);
        let check = end_sq.max(0.0).sqrt();
        if !check.is_finite() || (check - middle.1).abs() > 0.050 {
            inconsistent = true;
            continue;
        }
        let mean_p = (left.0 + middle.0 + right.0) / 3.0;
        let mean_r2 = (left.1 * left.1 + middle.1 * middle.1 + right.1 * right.1) / 3.0;
        let denom_p: f64 = pts.iter().map(|p| (p.0 - mean_p).powi(2)).sum();
        if denom_p <= 1e-12 {
            continue;
        }
        let slope_fit: f64 = pts.iter().map(|p| (p.0 - mean_p) * (p.1 * p.1 - mean_r2)).sum::<f64>() / denom_p;
        let ri_fit = (mean_r2 - mean_p * slope_fit).max(0.0).sqrt();
        let ro_fit = (mean_r2 + (1.0 - mean_p) * slope_fit).max(0.0).sqrt();
        if !ri_fit.is_finite() || !ro_fit.is_finite() || ri_fit < 7.5 || ro_fit <= ri_fit
            || ro_fit > canvas_radius_mm || ro_fit > 60.0
        {
            continue;
        }
        let mut dpt = [0.0; 3];
        for i in 0..3 {
            dpt[i] = 360.0 * (nominal.at_progress(pts[i].0).0 / pts[i].1 - 1.0);
        }
        readings.push((ri_fit, ro_fit, angle, dpt));
    }

    if readings.is_empty() {
        return Err(DiscError::InvalidGeometry(if inconsistent {
            "Секторы AngleSweep дают противоречивые радиусы (> 0.05 мм на средней полосе)".into()
        } else {
            format!("Недостаточно читаемой угловой модуляции AngleSweep (станций: {max_stations}/3)")
        }));
    }

    let ri_min = readings.iter().map(|r| r.0).fold(f64::INFINITY, f64::min);
    let ri_max = readings.iter().map(|r| r.0).fold(f64::NEG_INFINITY, f64::max);
    let ro_min = readings.iter().map(|r| r.1).fold(f64::INFINITY, f64::min);
    let ro_max = readings.iter().map(|r| r.1).fold(f64::NEG_INFINITY, f64::max);
    if ri_max - ri_min > 0.12 || ro_max - ro_min > 0.12 {
        return Err(DiscError::InvalidGeometry(
            "Секторы AngleSweep расходятся сильнее 0.12 мм — проверьте выравнивание центра и краёв".into(),
        ));
    }

    let r_ins: Vec<f64> = readings.iter().map(|r| r.0).collect();
    let r_outs: Vec<f64> = readings.iter().map(|r| r.1).collect();
    let r_in = median_f64(&r_ins);
    let r_out = median_f64(&r_outs);
    let dpt0: Vec<f64> = readings.iter().map(|r| r.3[0]).collect();
    let dpt1: Vec<f64> = readings.iter().map(|r| r.3[1]).collect();
    let dpt2: Vec<f64> = readings.iter().map(|r| r.3[2]).collect();

    let mut slices = 0usize;
    for i in 0..16 {
        let center_deg = first + (i as f64) * 22.5 + 11.25;
        if readings.iter().any(|r| {
            let mut d = (center_deg - r.2) % 360.0;
            if d > 180.0 { d -= 360.0; }
            if d < -180.0 { d += 360.0; }
            d.abs() < 22.5
        }) {
            slices += 1;
        }
    }

    let mut updated = gen_params.clone();
    updated.inner_radius_mm = r_in;
    updated.outer_radius_mm = r_out;
    updated.validate()?;

    Ok(CoarseAngleSweepResult {
        inner_radius_mm: r_in,
        outer_radius_mm: r_out,
        station_count: 3,
        sector_readings: readings.len(),
        coverage_degrees: 22.5 * (slices as f64),
        degrees_per_turn_offset: [median_f64(&dpt0), median_f64(&dpt1), median_f64(&dpt2)],
        rms_error_mm: (ri_max - ri_min).max(ro_max - ro_min),
        updated_params: updated,
    })
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RadialProgressObservation {
    pub expected_progress: f64,
    pub measured_radius_mm: f64,
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PitchFitResult {
    pub updated_params: DiscParameters,
    pub rms_error_mm: f64,
    pub max_error_mm: f64,
    pub warnings: Vec<String>,
}

/// Nonlinear Huber-weighted Levenberg-Marquardt fitter for (inner_radius, outer_radius, c1, c2, c3)
/// against exact DiscGeometry predictions (actually computes and updates parameters!).
pub fn fit_cubic_pitch_and_radii(
    observations: &[RadialProgressObservation],
    base_params: &DiscParameters,
    fit_cubic: bool,
) -> Result<PitchFitResult> {
    if observations.len() < 4 {
        return Err(DiscError::InvalidGeometry(
            "Требуется минимум 4 контрольных наблюдения".into(),
        ));
    }

    let min_p = observations.iter().map(|o| o.expected_progress).fold(f64::INFINITY, f64::min);
    let max_p = observations.iter().map(|o| o.expected_progress).fold(f64::NEG_INFINITY, f64::max);
    if max_p - min_p < 0.12 {
        return Err(DiscError::InvalidGeometry(
            "Контрольные точки слишком близки по радиусу (покрытие < 12%)".into(),
        ));
    }

    let mut warnings = Vec::new();
    let huber_delta = 0.5;

    let build_params = |vec: &[f64; 5]| -> Result<DiscParameters> {
        let mut p = base_params.clone();
        p.inner_radius_mm = vec[0];
        p.outer_radius_mm = vec[1];
        if fit_cubic {
            p.pitch_linear = vec[2];
            p.pitch_quadratic = vec[3];
            p.pitch_cubic = vec[4];
        }
        p.validate()?;
        Ok(p)
    };

    let eval = |vec: &[f64; 5]| -> Option<(Vec<f64>, f64, f64, f64)> {
        let p = build_params(vec).ok()?;
        let geom = DiscGeometry::new(&p).ok()?;
        let mut res = Vec::with_capacity(observations.len());
        let mut cost = 0.0;
        let mut sq_sum = 0.0;
        let mut w_sum = 0.0;
        let mut max_err = 0.0f64;
        for obs in observations {
            let (pred_r, _) = geom.at_progress(obs.expected_progress);
            let err = pred_r - obs.measured_radius_mm;
            let abs_e = err.abs();
            max_err = max_err.max(abs_e);
            let w = obs.weight.max(1e-6);
            let h = if abs_e <= huber_delta {
                0.5 * err * err
            } else {
                huber_delta * (abs_e - 0.5 * huber_delta)
            };
            cost += w * h;
            sq_sum += w * err * err;
            w_sum += w;
            res.push(err);
        }
        let rms = (sq_sum / w_sum).sqrt();
        Some((res, cost / w_sum, rms, max_err))
    };

    let dim = if fit_cubic && observations.len() >= 8 { 5 } else { 2 };
    if fit_cubic && observations.len() < 8 {
        warnings.push("Для кубического шага рекомендуется >= 8 точек по всему радиусу; выполнены подбор R_in и R_out.".into());
    }

    let mut cur = [
        base_params.inner_radius_mm,
        base_params.outer_radius_mm,
        base_params.pitch_linear,
        base_params.pitch_quadratic,
        base_params.pitch_cubic,
    ];
    let mut lambda = 1e-4;

    for _ in 0..60 {
        let Some((res, cur_cost, cur_rms, _)) = eval(&cur) else {
            break;
        };
        if cur_rms < 1e-7 {
            break;
        }

        let mut jac = vec![[0.0f64; 5]; res.len()];
        let mut ok = true;
        for k in 0..dim {
            let eps = if k < 2 { 1e-5 } else { 1e-6 };
            let mut pert = cur;
            pert[k] += eps;
            if let Some((r_p, _, _, _)) = eval(&pert) {
                for i in 0..res.len() {
                    jac[i][k] = (r_p[i] - res[i]) / eps;
                }
            } else {
                ok = false;
                break;
            }
        }
        if !ok {
            break;
        }

        if dim == 2 {
            let mut jtj = [[0.0f64; 2]; 2];
            let mut jtr = [0.0f64; 2];
            for (i, obs) in observations.iter().enumerate() {
                let abs_e = res[i].abs();
                let hw = obs.weight.max(1e-6)
                    * if abs_e <= huber_delta { 1.0 } else { huber_delta / abs_e };
                for a in 0..2 {
                    jtr[a] -= hw * jac[i][a] * res[i];
                    for b in 0..=a {
                        jtj[a][b] += hw * jac[i][a] * jac[i][b];
                    }
                }
            }
            jtj[0][1] = jtj[1][0];
            jtj[0][0] += lambda * jtj[0][0].max(1e-6);
            jtj[1][1] += lambda * jtj[1][1].max(1e-6);
            if let Some(step) = solve_linear_system::<2>(&mut jtj, &mut jtr) {
                let mut cand = cur;
                cand[0] += step[0];
                cand[1] += step[1];
                if let Some((_, c_cost, _, _)) = eval(&cand) {
                    if c_cost < cur_cost {
                        cur = cand;
                        lambda = (lambda * 0.5).max(1e-10);
                        if (cur_cost - c_cost).abs() < 1e-13 {
                            break;
                        }
                        continue;
                    }
                }
            }
        } else {
            let mut jtj = [[0.0f64; 5]; 5];
            let mut jtr = [0.0f64; 5];
            for (i, obs) in observations.iter().enumerate() {
                let abs_e = res[i].abs();
                let hw = obs.weight.max(1e-6)
                    * if abs_e <= huber_delta { 1.0 } else { huber_delta / abs_e };
                for a in 0..5 {
                    jtr[a] -= hw * jac[i][a] * res[i];
                    for b in 0..=a {
                        jtj[a][b] += hw * jac[i][a] * jac[i][b];
                    }
                }
            }
            for a in 0..5 {
                for b in (a + 1)..5 {
                    jtj[a][b] = jtj[b][a];
                }
                jtj[a][a] += lambda * jtj[a][a].max(1e-6);
            }
            if let Some(step) = solve_linear_system::<5>(&mut jtj, &mut jtr) {
                let mut cand = cur;
                for k in 0..5 {
                    cand[k] += step[k];
                }
                if let Some((_, c_cost, _, _)) = eval(&cand) {
                    if c_cost < cur_cost {
                        cur = cand;
                        lambda = (lambda * 0.5).max(1e-10);
                        if (cur_cost - c_cost).abs() < 1e-13 {
                            break;
                        }
                        continue;
                    }
                }
            }
        }
        lambda *= 5.0;
        if lambda > 1e8 {
            break;
        }
    }

    let (_, _, rms_error_mm, max_error_mm) = eval(&cur).ok_or_else(|| {
        DiscError::InvalidGeometry("Не удалось сойтись при решении модели шага".into())
    })?;
    let updated_params = build_params(&cur)?;
    validate_pitch_coefficients(
        updated_params.pitch_linear,
        updated_params.pitch_quadratic,
        updated_params.pitch_cubic,
    )?;

    if rms_error_mm > 0.5 {
        warnings.push(format!(
            "Высокая невязка RMS ({:.3} мм) — проверьте разметку отверстия и краёв диска.",
            rms_error_mm
        ));
    }

    Ok(PitchFitResult {
        updated_params,
        rms_error_mm,
        max_error_mm,
        warnings,
    })
}

fn solve_linear_system<const N: usize>(a: &mut [[f64; N]; N], b: &mut [f64; N]) -> Option<[f64; N]> {
    for col in 0..N {
        let mut pivot = col;
        let mut max_val = a[col][col].abs();
        for row in (col + 1)..N {
            let v = a[row][col].abs();
            if v > max_val {
                max_val = v;
                pivot = row;
            }
        }
        if !max_val.is_finite() || max_val < 1e-15 {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let diag = a[col][col];
        for row in (col + 1)..N {
            let factor = a[row][col] / diag;
            a[row][col] = 0.0;
            for k in (col + 1)..N {
                a[row][k] -= factor * a[col][k];
            }
            b[row] -= factor * b[col];
        }
    }

    let mut x = [0.0f64; N];
    for i in (0..N).rev() {
        let mut sum = b[i];
        for k in (i + 1)..N {
            sum -= a[i][k] * x[k];
        }
        x[i] = sum / a[i][i];
        if !x[i].is_finite() {
            return None;
        }
    }
    Some(x)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurveTraceSegment {
    pub id: usize,
    pub points_mm: Vec<(f64, f64)>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CurvePointError {
    pub segment_id: usize,
    pub x_mm: f64,
    pub y_mm: f64,
    /// Absolute locally normal curve residual for this observed point.
    pub error_mm: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurveFitResult {
    /// C#-parity `Succeeded`: false means the fit is diagnostic only and its parameters
    /// must NOT be applied or propagated to later calibration stages.
    pub succeeded: bool,
    pub updated_params: DiscParameters,
    pub rotation_rad: f64,
    pub rms_error_mm: f64,
    pub max_error_mm: f64,
    pub predicted_curves: Vec<Vec<(f64, f64)>>,
    /// Absolute residual for every point that participated in the fit, including failed fits.
    #[serde(default)]
    pub point_errors: Vec<CurvePointError>,
    pub warnings: Vec<String>,
}

#[inline]
fn normalize_angle(a: f64) -> f64 {
    a.sin().atan2(a.cos())
}

/// Evaluates apparent angular phase deflection at observed radius `r_mm` under `(generated -> actual)`.
pub fn evaluate_curve_phase_at_radius(
    generated: &DiscGeometry,
    actual: &DiscGeometry,
    gen_params: &DiscParameters,
    pattern: CalibrationPattern,
    r_mm: f64,
) -> Option<f64> {
    let prog = actual.progress_at_radius_ext(r_mm)?;
    let (src_r, src_ang) = generated.at_progress_ext(prog)?;
    let actual_ang = actual.angle_at_radius_ext(r_mm)?;
    let mut phase = actual.spiral_angle_sign() * (actual_ang - src_ang);
    if pattern == CalibrationPattern::Boundary {
        phase += boundary_phase_at_radius(src_r, gen_params);
    }
    if phase.is_finite() { Some(phase) } else { None }
}

/// Generates smooth overlay curves `(x_mm, y_mm)` in rectified disc space for Boundary / Fine patterns.
/// C# `CalibrationCrossPrediction.GetOutline` parity: adaptive subdivision with a 0.2 mm radial
/// step cap, 0.01 mm chord tolerance and a 5-degree unwrapped angular bound, so the overlay
/// stays smooth at any zoom even when the residual shear winds the curve several turns.
pub fn predict_calibration_curves(
    gen_params: &DiscParameters,
    actual_params: &DiscParameters,
    pattern: CalibrationPattern,
    rotation_rad: f64,
) -> Vec<Vec<(f64, f64)>> {
    let Ok(gen_g) = DiscGeometry::new(gen_params) else {
        return Vec::new();
    };
    let Ok(act_g) = DiscGeometry::new(actual_params) else {
        return Vec::new();
    };
    let r0 = actual_params.inner_radius_mm;
    let r1 = actual_params.outer_radius_mm;
    let arm_starts: &[f64] = match pattern {
        CalibrationPattern::Boundary => &[-PI * 0.5, PI * 0.5],
        CalibrationPattern::Fine => &[-PI * 0.5, 0.0, PI * 0.5, PI],
        CalibrationPattern::Coarse => return Vec::new(),
    };
    const MAX_STEP_MM: f64 = 0.2;
    const CHORD_TOL_MM: f64 = 0.01;
    const MAX_ANGLE_STEP: f64 = PI / 36.0;
    const MAX_DEPTH: u32 = 22;
    const MAX_POINTS: usize = 8192;

    fn chord_dist(m: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
        let dx = b.0 - a.0;
        let dy = b.1 - a.1;
        let t = (((m.0 - a.0) * dx + (m.1 - a.1) * dy) / (dx * dx + dy * dy).max(1e-30))
            .clamp(0.0, 1.0);
        ((m.0 - a.0 - t * dx).powi(2) + (m.1 - a.1 - t * dy).powi(2)).sqrt()
    }

    #[allow(clippy::too_many_arguments)]
    fn subdivide(
        eval: &dyn Fn(f64) -> Option<(f64, f64, f64)>,
        ra: f64,
        ea: (f64, f64, f64),
        rb: f64,
        eb: (f64, f64, f64),
        depth: u32,
        out: &mut Vec<(f64, f64)>,
    ) {
        let span = rb - ra;
        let mut split = span > MAX_STEP_MM || (eb.2 - ea.2).abs() > MAX_ANGLE_STEP;
        if !split {
            for t in [0.25_f64, 0.5, 0.75] {
                let Some(em) = eval(ra + span * t) else {
                    split = true;
                    break;
                };
                if chord_dist((em.0, em.1), (ea.0, ea.1), (eb.0, eb.1)) > CHORD_TOL_MM {
                    split = true;
                    break;
                }
            }
        }
        if split
            && depth < MAX_DEPTH
            && out.len() < MAX_POINTS
            && let Some(em) = eval(ra + span * 0.5)
        {
            subdivide(eval, ra, ea, ra + span * 0.5, em, depth + 1, out);
            subdivide(eval, ra + span * 0.5, em, rb, eb, depth + 1, out);
            return;
        }
        out.push((eb.0, eb.1));
    }

    let mut curves = Vec::with_capacity(arm_starts.len());
    for &arm_ang in arm_starts {
        // Unwrapped polar angle is returned alongside xy so the angular bound sees true
        // winding instead of an atan2-wrapped jump.
        let eval = |r: f64| -> Option<(f64, f64, f64)> {
            let phase = evaluate_curve_phase_at_radius(&gen_g, &act_g, gen_params, pattern, r)?;
            let theta = arm_ang + rotation_rad + phase;
            Some((r * theta.cos(), r * theta.sin(), theta))
        };
        let mut pts: Vec<(f64, f64)> = Vec::new();
        if let (Some(ea), Some(eb)) = (eval(r0), eval(r1)) {
            pts.push((ea.0, ea.1));
            subdivide(&eval, r0, ea, r1, eb, 0, &mut pts);
        } else {
            // Fallback: uniform sampling, skipping radii without a valid continuation.
            for i in 0..360 {
                let r = r0 + (r1 - r0) * (i as f64) / 359.0;
                if let Some((x, y, _)) = eval(r) {
                    pts.push((x, y));
                }
            }
        }
        curves.push(pts);
    }
    curves
}

/// Predicts concentric ring radii (mm) for the Fine calibration pattern under `(gen_params -> actual_params)`.
pub fn predict_fine_ring_radii(
    gen_params: &DiscParameters,
    actual_params: &DiscParameters,
) -> Vec<f64> {
    let (Ok(gen_g), Ok(act_g)) = (DiscGeometry::new(gen_params), DiscGeometry::new(actual_params)) else {
        return Vec::new();
    };
    fine_ring_radii_mm(gen_params)
        .into_iter()
        .map(|r_gen| {
            let p = gen_g.progress_at_radius(r_gen);
            act_g.at_progress(p).0
        })
        .collect()
}

#[derive(Clone)]
struct PhaseDatum {
    group: usize,
    arm_offset: f64,
    r: f64,
    theta: f64,
    ang_scale: f64,
    weight: f64,
    x_mm: f64,
    y_mm: f64,
}

struct PreparedCurveData {
    data: Vec<PhaseDatum>,
    group_count: usize,
    group_ids: Vec<usize>,
    independent_regions: usize,
}

/// C# `CalibrationBoundaryFitter.LocalScale`: local quadratic tangent over the 5
/// nearest-by-radius observations, so a visible S-extremum keeps a radial tangent.
fn boundary_local_scale(radii: &[f64], angles: &[f64], index: usize) -> f64 {
    let mut nearby: Vec<usize> = (0..radii.len()).collect();
    nearby.sort_by(|&a, &b| {
        (radii[a] - radii[index])
            .abs()
            .partial_cmp(&(radii[b] - radii[index]).abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    nearby.truncate(5);
    let n = nearby.len() as f64;
    let mean_r = nearby.iter().map(|&i| radii[i]).sum::<f64>() / n;
    let mean_a = nearby.iter().map(|&i| angles[i]).sum::<f64>() / n;
    let (mut xx, mut xxx, mut xxxx, mut xy, mut xxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for &i in &nearby {
        let x = radii[i] - mean_r;
        let y = angles[i] - mean_a;
        let x2 = x * x;
        xx += x2;
        xxx += x2 * x;
        xxxx += x2 * x2;
        xy += x * y;
        xxy += x2 * y;
    }
    let curv_var = xxxx - xx * xx / n;
    let det = xx * curv_var - xxx * xxx;
    let mut slope = xy / xx.max(1e-15);
    if det > (1e-20_f64).max(xx * curv_var * 1e-8) {
        let linear = (xy * curv_var - xxy * xxx) / det;
        let quadratic = (xx * xxy - xy * xxx) / det;
        slope = linear + 2.0 * quadratic * (radii[index] - mean_r);
    }
    (radii[index] / (1.0 + radii[index] * radii[index] * slope * slope).sqrt()).max(0.025)
}

/// C# `IndependentWeights`: overlapping traces merge into one region and share weight,
/// so re-tracing the same radial interval never creates independent winding evidence.
fn boundary_independent_weights(data: &mut [PhaseDatum], group_count: usize) -> usize {
    let mut low = vec![f64::INFINITY; group_count];
    let mut high = vec![f64::NEG_INFINITY; group_count];
    let mut counts = vec![0usize; group_count];
    for d in data.iter() {
        low[d.group] = low[d.group].min(d.r);
        high[d.group] = high[d.group].max(d.r);
        counts[d.group] += 1;
    }
    let mut parent: Vec<usize> = (0..group_count).collect();
    fn root(parent: &mut Vec<usize>, mut i: usize) -> usize {
        while parent[i] != i {
            i = parent[i];
        }
        i
    }
    for a in 0..group_count {
        for b in (a + 1)..group_count {
            let overlap = high[a].min(high[b]) - low[a].max(low[b]);
            if overlap > 0.25 * (high[a] - low[a]).min(high[b] - low[b]) {
                let rb = root(&mut parent, b);
                let ra = root(&mut parent, a);
                parent[rb] = ra;
            }
        }
    }
    let roots: Vec<usize> = (0..group_count).map(|i| root(&mut parent, i)).collect();
    let mut region_sizes = std::collections::HashMap::new();
    for &r in &roots {
        *region_sizes.entry(r).or_insert(0usize) += 1;
    }
    let region_count = region_sizes.len();
    let mut group_weight = vec![0.0; group_count];
    for g in 0..group_count {
        group_weight[g] =
            1.0 / ((region_count * region_sizes[&roots[g]] * counts[g].max(1)) as f64);
    }
    for d in data.iter_mut() {
        d.weight = group_weight[d.group];
    }
    region_count
}

/// C# `EffectivePointCount`: nearby re-clicks (<= 0.2 mm) are correlated observations;
/// confidence must not grow when the same clicks are repeated under new segment IDs.
fn effective_point_count(data: &[PhaseDatum]) -> f64 {
    let mut clusters: Vec<(f64, f64, f64)> = Vec::new();
    for d in data {
        let x = d.r * d.theta.cos();
        let y = d.r * d.theta.sin();
        if let Some(c) = clusters
            .iter_mut()
            .find(|(cx, cy, _)| (cx - x) * (cx - x) + (cy - y) * (cy - y) <= 0.2 * 0.2)
        {
            c.2 += d.weight;
        } else {
            clusters.push((x, y, d.weight));
        }
    }
    let sq: f64 = clusters.iter().map(|(_, _, w)| w * w).sum();
    1.0 / sq.max(1e-18)
}

fn prepare_curve_data(
    segments: &[CurveTraceSegment],
    pattern: CalibrationPattern,
    gen_params: &DiscParameters,
) -> Result<PreparedCurveData> {
    let band = (gen_params.outer_radius_mm - gen_params.inner_radius_mm).max(1e-6);
    let mut non_empty: Vec<&CurveTraceSegment> = segments
        .iter()
        .filter(|s| !s.points_mm.is_empty())
        .collect();
    if non_empty.is_empty() {
        return Err(DiscError::InvalidGeometry(
            "Отметьте минимум одну кривую (несколько точек вдоль границы или луча креста).".into(),
        ));
    }
    non_empty.sort_by_key(|s| s.id);

    let mut data = Vec::new();
    let mut independent_regions = non_empty.len();
    let continuous_count;
    let extended_input;

    if pattern == CalibrationPattern::Boundary {
        // C# Prepare: distinct points, >= 3 per segment, radial order, half-turn gap rejection.
        let mut seg_pts: Vec<Vec<(f64, f64)>> = Vec::with_capacity(non_empty.len());
        for seg in &non_empty {
            let mut pts: Vec<(f64, f64)> = Vec::new();
            for &(x, y) in &seg.points_mm {
                if x.is_finite() && y.is_finite() && (x * x + y * y) > 0.01 && !pts.contains(&(x, y)) {
                    pts.push((x, y));
                }
            }
            if pts.len() < 3 {
                return Err(DiscError::InvalidGeometry(
                    "Каждый фрагмент границы должен содержать минимум 3 различные точки — распределите точки вдоль одной границы.".into(),
                ));
            }
            seg_pts.push(pts);
        }
        let spans: Vec<f64> = seg_pts
            .iter()
            .map(|pts| {
                let rs: Vec<f64> = pts.iter().map(|&(x, y)| x.hypot(y)).collect();
                rs.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                    - rs.iter().copied().fold(f64::INFINITY, f64::min)
            })
            .collect();
        let extended: Vec<usize> = (0..seg_pts.len())
            .filter(|&i| seg_pts[i].len() >= 6 && spans[i] >= band * 0.10)
            .collect();
        continuous_count = (0..seg_pts.len())
            .filter(|&i| seg_pts[i].len() >= 6 && spans[i] >= band * 0.55)
            .count();
        extended_input = extended.iter().any(|&a| {
            extended.iter().any(|&b| {
                if a == b {
                    return false;
                }
                let ra: Vec<f64> = seg_pts[a].iter().map(|&(x, y)| x.hypot(y)).collect();
                let rb: Vec<f64> = seg_pts[b].iter().map(|&(x, y)| x.hypot(y)).collect();
                ra.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                    <= rb.iter().copied().fold(f64::INFINITY, f64::min)
                    || rb.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                        <= ra.iter().copied().fold(f64::INFINITY, f64::min)
            })
        });
        if continuous_count == 0 && !extended_input && seg_pts.len() < 4 {
            return Err(DiscError::InvalidGeometry(
                "Когда граница видна непрерывно, отметьте >= 6 точек с охватом 55% радиуса; либо две длинные границы по 10% охвата (>= 6 точек каждая); либо минимум 4 коротких фрагмента по 3 точки.".into(),
            ));
        }

        for (g_idx, pts0) in seg_pts.iter().enumerate() {
            let mut pts = pts0.clone();
            pts.sort_by(|a, b| {
                let ra = a.0.hypot(a.1);
                let rb = b.0.hypot(b.1);
                ra.partial_cmp(&rb)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
                    .then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            });
            let radii: Vec<f64> = pts.iter().map(|&(x, y)| x.hypot(y)).collect();
            let arm_offset = -PI * 0.5;
            let mut angles = Vec::with_capacity(pts.len());
            angles.push(pts[0].1.atan2(pts[0].0) - arm_offset);
            for i in 1..pts.len() {
                let change = normalize_angle(
                    pts[i].1.atan2(pts[i].0) - pts[i - 1].1.atan2(pts[i - 1].0),
                );
                if change.abs() > PI * 0.95 {
                    return Err(DiscError::InvalidGeometry(
                        "Между точками границы пропуск почти в пол-оборота — добавьте точки на видимом участке или начните новый фрагмент.".into(),
                    ));
                }
                angles.push(angles[i - 1] + change);
            }
            let mean_r = radii.iter().sum::<f64>() / radii.len() as f64;
            let mean_a = angles.iter().sum::<f64>() / angles.len() as f64;
            let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
            for i in 0..pts.len() {
                let x = radii[i] - mean_r;
                let y = mean_r * (angles[i] - mean_a);
                xx += x * x;
                xy += x * y;
                yy += y * y;
            }
            let span = radii[radii.len() - 1] - radii[0];
            if span < 0.03 || ((xx + yy) / pts.len() as f64).sqrt() < 0.3 {
                return Err(DiscError::InvalidGeometry(
                    "Фрагмент слишком короткий для определения направления границы — разнесите точки дальше.".into(),
                ));
            }
            let tangent = 0.5 * (2.0 * xy).atan2(xx - yy);
            let whole_scale = (mean_r * tangent.cos().abs()).max(0.025);
            let use_local = pts.len() >= 6 && span >= 1.0;
            let n = pts.len();
            for i in 0..n {
                let scale = if use_local {
                    boundary_local_scale(&radii, &angles, i)
                } else {
                    whole_scale
                };
                data.push(PhaseDatum {
                    group: g_idx,
                    arm_offset,
                    r: radii[i],
                    theta: angles[i],
                    ang_scale: scale,
                    weight: 1.0 / ((seg_pts.len() * n) as f64),
                    x_mm: pts[i].0,
                    y_mm: pts[i].1,
                });
            }
        }
        independent_regions = boundary_independent_weights(&mut data, seg_pts.len());
        let group_count = seg_pts.len();
        if continuous_count == 0 {
            let mut centers: Vec<f64> = (0..group_count)
                .map(|g| {
                    let rs: Vec<f64> = data.iter().filter(|d| d.group == g).map(|d| d.r).collect();
                    rs.iter().sum::<f64>() / rs.len() as f64
                })
                .collect();
            centers.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let mut separate = 1;
            let mut prev = centers[0];
            for &c in centers.iter().skip(1) {
                if c - prev >= 0.5 {
                    separate += 1;
                    prev = c;
                }
            }
            if !extended_input && separate < 4 {
                return Err(DiscError::InvalidGeometry(
                    "Фрагменты сосредоточены на нескольких близких радиусах — отметьте границу минимум в 4 разных радиальных позициях.".into(),
                ));
            }
            if independent_regions < if extended_input { 2 } else { 4 } {
                return Err(DiscError::InvalidGeometry(
                    "Фрагменты перекрывают один и тот же радиальный диапазон — отметьте минимум 4 неперекрывающихся участка границы.".into(),
                ));
            }
        }
        let min_r = data.iter().map(|d| d.r).fold(f64::INFINITY, f64::min);
        let max_r = data.iter().map(|d| d.r).fold(f64::NEG_INFINITY, f64::max);
        if (max_r - min_r) / band < 0.55 {
            return Err(DiscError::InvalidGeometry(
                "Фрагменты границы должны покрывать минимум 55% диапазона радиусов рисунка — добавьте участки ближе к внутреннему и внешнему краю.".into(),
            ));
        }
        return Ok(PreparedCurveData {
            data,
            group_count,
            group_ids: non_empty.iter().map(|s| s.id).collect(),
            independent_regions,
        });
    }

    // Fine (C# CalibrationCrossFitter.Prepare): user order preserved, inward regression and
    // near-half-turn gaps rejected. Arm identity is resolved by the 4-fold symmetry folding
    // in eval_curve_model (label-free workflow), so all traces share the nominal arm-0 offset.
    for (g_idx, seg) in non_empty.iter().enumerate() {
        let mut pts: Vec<(f64, f64)> = Vec::new();
        for &(x, y) in &seg.points_mm {
            if x.is_finite() && y.is_finite() && (x * x + y * y) > 1.0 {
                if pts.last() != Some(&(x, y)) {
                    pts.push((x, y));
                }
            }
        }
        if pts.len() < 2 {
            continue;
        }
        let radii: Vec<f64> = pts.iter().map(|&(x, y)| x.hypot(y)).collect();
        let raw: Vec<f64> = pts.iter().map(|&(x, y)| y.atan2(x)).collect();
        // Resolve the arm (0..3) from the mean traced direction minus the predicted arm
        // direction (rotation + spiral deflection), so large pitch deflection cannot shift
        // a fragment into a neighbouring arm. Without a hint this canonicalizes rotation
        // into (-PI/4, PI/4]; the physical PI/2 symmetry is absorbed by the free rotation.
        let arm_offset = -PI * 0.5;
        let mut angles = Vec::with_capacity(pts.len());
        angles.push(raw[0] - arm_offset);
        for i in 1..pts.len() {
            if radii[i] < radii[i - 1] - (0.1_f64).max(band * 0.005) {
                return Err(DiscError::InvalidGeometry(
                    "Кривая заметно идёт внутрь — отмечайте точки одной линии от центра к краю.".into(),
                ));
            }
            let change = normalize_angle(raw[i] - raw[i - 1]);
            if change.abs() > PI * 0.995 {
                return Err(DiscError::InvalidGeometry(
                    "Поворот между соседними точками близок к полу-обороту — добавьте точки вдоль реальной кривой между ними.".into(),
                ));
            }
            angles.push(angles[i - 1] + change);
        }
        let span = radii[radii.len() - 1] - radii[0];
        if span < band * 0.02 {
            continue;
        }
        let mut w_raw = Vec::with_capacity(pts.len());
        let mut w_raw_sum = 0.0;
        for i in 0..pts.len() {
            let prev = i.saturating_sub(1);
            let next = (i + 1).min(pts.len() - 1);
            let w_i = (radii[next] - radii[prev]).max(1e-8);
            w_raw.push(w_i);
            w_raw_sum += w_i;
        }
        let w_norm = 1.0 / ((non_empty.len() as f64) * w_raw_sum.max(1e-12));
        for i in 0..pts.len() {
            // 5-point local linear regression for observed tangent slope (suppresses click jitter)
            let lo = i.saturating_sub(2);
            let hi = (i + 2).min(pts.len() - 1);
            let n_win = (hi - lo + 1) as f64;
            let r_mean = radii[lo..=hi].iter().sum::<f64>() / n_win;
            let a_mean = angles[lo..=hi].iter().sum::<f64>() / n_win;
            let mut var = 0.0;
            let mut cov = 0.0;
            for k in lo..=hi {
                let dr = radii[k] - r_mean;
                var += dr * dr;
                cov += dr * (angles[k] - a_mean);
            }
            let slope = if var > 1e-12 { cov / var } else { 0.0 };
            let scale = (radii[i] / (1.0 + (radii[i] * slope).powi(2)).sqrt()).max(0.1);
            data.push(PhaseDatum {
                group: g_idx,
                arm_offset,
                r: radii[i],
                theta: angles[i],
                ang_scale: scale,
                weight: w_raw[i] * w_norm,
                x_mm: pts[i].0,
                y_mm: pts[i].1,
            });
        }
    }

    if data.len() < 6 {
        return Err(DiscError::InvalidGeometry(
            "Требуется минимум 6 точек вдоль лучей креста для расчёта геометрии.".into(),
        ));
    }
    let min_r = data.iter().map(|d| d.r).fold(f64::INFINITY, f64::min);
    let max_r = data.iter().map(|d| d.r).fold(f64::NEG_INFINITY, f64::max);
    if (max_r - min_r) / band < 0.18 {
        return Err(DiscError::InvalidGeometry(
            "Лучи креста должны покрывать минимум 18% диапазона радиусов — продлите разметку от центра к краю.".into(),
        ));
    }
    Ok(PreparedCurveData {
        data,
        group_count: non_empty.len(),
        group_ids: non_empty.iter().map(|s| s.id).collect(),
        independent_regions,
    })
}

struct CurveEval {
    cost: f64,
    rms_mm: f64,
    max_mm: f64,
    rotation: f64,
    residuals: Vec<f64>,
}

fn eval_curve_model(
    data: &[PhaseDatum],
    group_count: usize,
    gen_geom: &DiscGeometry,
    gen_params: &DiscParameters,
    cand_params: &DiscParameters,
    pattern: CalibrationPattern,
    symmetry_arms: usize,
    delta_mm: f64,
) -> Option<CurveEval> {
    cand_params.validate().ok()?;
    let act_geom = DiscGeometry::new(cand_params).ok()?;
    let mut diffs = Vec::with_capacity(data.len());
    let mut means = vec![0.0; group_count];
    let mut m_weights = vec![0.0; group_count];

    for d in data {
        let phase = evaluate_curve_phase_at_radius(gen_geom, &act_geom, gen_params, pattern, d.r)?;
        let diff = d.theta - phase;
        let w = d.weight * d.ang_scale * d.ang_scale;
        means[d.group] += w * diff;
        m_weights[d.group] += w;
        diffs.push(diff);
    }

    let mult = (symmetry_arms.max(1)) as f64;
    let mut cos_s = 0.0;
    let mut sin_s = 0.0;
    for g in 0..group_count {
        if m_weights[g] > 0.0 {
            means[g] /= m_weights[g];
            cos_s += m_weights[g] * (mult * means[g]).cos();
            sin_s += m_weights[g] * (mult * means[g]).sin();
        }
    }
    let mut rot = sin_s.atan2(cos_s) / mult;
    let period = (2.0 * PI) / mult;
    for (i, d) in data.iter().enumerate() {
        diffs[i] += period * ((rot - means[d.group]) / period).round();
    }

    // Huber IRLS refinement for rotation
    for _ in 0..10 {
        let mut num = 0.0;
        let mut den = 0.0;
        for (i, d) in data.iter().enumerate() {
            let err = ((diffs[i] - rot) * d.ang_scale).abs();
            let hw = d.weight * d.ang_scale * d.ang_scale * if err <= delta_mm { 1.0 } else { delta_mm / err };
            num += hw * diffs[i];
            den += hw;
        }
        if den <= 1e-18 {
            break;
        }
        let nxt = num / den;
        let changed = (nxt - rot).abs() < 1e-12;
        rot = nxt;
        if changed {
            break;
        }
    }

    let mut residuals = Vec::with_capacity(data.len());
    let mut cost = 0.0;
    let mut sq = 0.0;
    let mut w_tot = 0.0;
    let mut max_mm = 0.0f64;
    for (i, d) in data.iter().enumerate() {
        let _ = d.arm_offset;
        let res_mm = (diffs[i] - rot) * d.ang_scale;
        let abs_e = res_mm.abs();
        max_mm = max_mm.max(abs_e);
        let h = if abs_e <= delta_mm {
            0.5 * res_mm * res_mm
        } else {
            delta_mm * (abs_e - 0.5 * delta_mm)
        };
        cost += d.weight * h;
        sq += d.weight * res_mm * res_mm;
        w_tot += d.weight;
        residuals.push(res_mm);
    }
    Some(CurveEval {
        cost: cost / w_tot.max(1e-12),
        rms_mm: (sq / w_tot.max(1e-12)).sqrt(),
        max_mm,
        rotation: normalize_angle(rot),
        residuals,
    })
}

/// Stage 2 (Boundary — Sinusoidal Half-Disc) Curve Fitter: fits (R_in, R_out, free rotation)
/// across one or more traced S-curve segments, matching CalibrationBoundaryFitter.
pub fn fit_boundary_curves(
    segments: &[CurveTraceSegment],
    gen_params: &DiscParameters,
    radius_range_mm: f64,
) -> Result<CurveFitResult> {
    fit_boundary_curves_with_prior(segments, gen_params, None, radius_range_mm)
}

/// Stage 2 (Boundary) fitter using an explicit prior estimate (e.g. from Stage 1 Coarse)
/// while preserving `gen_params` as the true generated geometry of the disc target.
pub fn fit_boundary_curves_with_prior(
    segments: &[CurveTraceSegment],
    gen_params: &DiscParameters,
    prior_params: Option<&DiscParameters>,
    radius_range_mm: f64,
) -> Result<CurveFitResult> {
    fit_curve_radii_and_pitch(
        segments,
        gen_params,
        prior_params,
        CalibrationPattern::Boundary,
        radius_range_mm,
        false,
        2,
    )
}

/// Stage 3 (Fine — Multi-Curve Reference Cross) Curve Fitter: fits (R_in, R_out, optional cubic pitch c1..c3, rotation)
/// from arbitrary N spiral curve segments/fragments traced on the calibrated disc photo.
pub fn fit_fine_cross_curves(
    arms: &[CurveTraceSegment],
    gen_params: &DiscParameters,
    radius_range_mm: f64,
    fit_cubic: bool,
) -> Result<CurveFitResult> {
    fit_fine_cross_curves_with_prior(arms, gen_params, None, radius_range_mm, fit_cubic)
}

/// Stage 3 (Fine) fitter starting from an explicit prior (e.g. from Coarse/Boundary)
/// without mutating `gen_params` (which defines the generated calibration pattern on the disc).
pub fn fit_fine_cross_curves_with_prior(
    arms: &[CurveTraceSegment],
    gen_params: &DiscParameters,
    prior_params: Option<&DiscParameters>,
    radius_range_mm: f64,
    fit_cubic: bool,
) -> Result<CurveFitResult> {
    // Rust's label-free flexible Fine workflow resolves the 4-fold arm symmetry by
    // folding mod π/2 (C# uses explicit per-trace ArmIndex from the UI). Within-trace
    // winding is preserved by 2π unwrapping in prepare_curve_data; competing wrong-turn
    // wells are detected below and BLOCK application (succeeded = false).
    fit_curve_radii_and_pitch(
        arms,
        gen_params,
        prior_params,
        CalibrationPattern::Fine,
        radius_range_mm.clamp(0.005, 5.0),
        fit_cubic,
        4,
    )
}

/// Stage 3 (Fine) fitter combining optional detected concentric ring radii with traced spiral cross arms.
pub fn fit_fine_curves_and_rings_with_prior(
    arms: &[CurveTraceSegment],
    measured_ring_radii_mm: &[f64],
    gen_params: &DiscParameters,
    prior_params: Option<&DiscParameters>,
    radius_range_mm: f64,
    fit_cubic: bool,
) -> Result<CurveFitResult> {
    let seed_base = prior_params.unwrap_or(gen_params);
    let nom_rings = fine_ring_radii_mm(gen_params);
    let Ok(gen_geom) = DiscGeometry::new(gen_params) else {
        return fit_fine_cross_curves_with_prior(arms, gen_params, prior_params, radius_range_mm, fit_cubic);
    };

    let mut ring_obs = Vec::new();
    if !measured_ring_radii_mm.is_empty() && !nom_rings.is_empty() {
        for &r_nom in &nom_rings {
            if let Some(&r_meas) = measured_ring_radii_mm
                .iter()
                .filter(|r| r.is_finite())
                .min_by(|a, b| (*a - r_nom).abs().partial_cmp(&(*b - r_nom).abs()).unwrap_or(std::cmp::Ordering::Equal))
            {
                if (r_meas - r_nom).abs() <= 1.8 {
                    ring_obs.push(RadialProgressObservation {
                        expected_progress: gen_geom.progress_at_radius(r_nom),
                        measured_radius_mm: r_meas,
                        weight: 1.0,
                    });
                }
            }
        }
    }

    let ring_prior = if ring_obs.len() >= 4 {
        // Rings constrain (R_in, R_out) robustly without overfitting c1..c3 to pixel quantization;
        // c1..c3 are fitted below from the tangential spiral deflection of the cross arms.
        fit_cubic_pitch_and_radii(&ring_obs, seed_base, false).ok()
    } else {
        None
    };

    let has_arms = arms.iter().any(|s| s.points_mm.len() >= 2);
    if !has_arms {
        if let Some(rf) = ring_prior {
            // Rings constrain radii only: without cross arms the pitch coefficients are
            // unobservable, so a rings-only result must never look like a full Fine pass.
            let mut warnings = rf.warnings;
            warnings.push(
                "Уточнены только R_in/R_out по кольцам: лучи креста не найдены, c1..c3 НЕ калибровались и сохранены из prior.".into(),
            );
            return Ok(CurveFitResult {
                succeeded: true,
                updated_params: rf.updated_params.clone(),
                rotation_rad: 0.0,
                rms_error_mm: rf.rms_error_mm,
                max_error_mm: rf.max_error_mm,
                predicted_curves: predict_calibration_curves(
                    gen_params,
                    &rf.updated_params,
                    CalibrationPattern::Fine,
                    0.0,
                ),
                point_errors: Vec::new(),
                warnings,
            });
        }
    }

    // Never let noisy CV-detected concentric rings override an explicit Coarse/Boundary prior.
    let effective_prior = prior_params.or_else(|| ring_prior.as_ref().map(|rf| &rf.updated_params));
    fit_fine_cross_curves_with_prior(arms, gen_params, effective_prior, radius_range_mm, fit_cubic)
}

fn fit_curve_radii_and_pitch(
    segments: &[CurveTraceSegment],
    gen_params: &DiscParameters,
    prior_params: Option<&DiscParameters>,
    pattern: CalibrationPattern,
    base_range_mm: f64,
    fit_cubic: bool,
    symmetry_arms: usize,
) -> Result<CurveFitResult> {
    if pattern == CalibrationPattern::Boundary && base_range_mm > 0.05 + 1e-9 {
        return Err(DiscError::InvalidGeometry(
            "Диапазон поиска Boundary не может превышать ±0.05 мм — сначала выполните калибровку Coarse.".into(),
        ));
    }
    let prep = prepare_curve_data(segments, pattern, gen_params)?;
    fit_curve_prepared(&prep, gen_params, prior_params, pattern, base_range_mm, fit_cubic, symmetry_arms)
}

fn fit_curve_prepared(
    prep: &PreparedCurveData,
    gen_params: &DiscParameters,
    prior_params: Option<&DiscParameters>,
    pattern: CalibrationPattern,
    base_range_mm: f64,
    fit_cubic: bool,
    symmetry_arms: usize,
) -> Result<CurveFitResult> {
    let data = prep.data.clone();
    let group_count = prep.group_count;
    let gen_geom = DiscGeometry::new(gen_params)?;
    let delta_mm = if pattern == CalibrationPattern::Boundary { 0.15 } else { 0.5 };

    let seed_src = prior_params
        .filter(|p| p.validate().is_ok())
        .unwrap_or(gen_params);

    // 1. Multi-start 2D grid search over (R_in, R_out) with widening if near boundary.
    // C# parity: the written pitch profile (gen_params) is preserved; only radii are free
    // until the optional cubic Fine step.
    let mut best_vec = [
        seed_src.inner_radius_mm,
        seed_src.outer_radius_mm,
        gen_params.pitch_linear,
        gen_params.pitch_quadratic,
        gen_params.pitch_cubic,
    ];
    let mut seed_cand = gen_params.clone();
    seed_cand.inner_radius_mm = seed_src.inner_radius_mm;
    seed_cand.outer_radius_mm = seed_src.outer_radius_mm;
    let mut best_eval = eval_curve_model(
        &data,
        group_count,
        &gen_geom,
        gen_params,
        &seed_cand,
        pattern,
        symmetry_arms,
        delta_mm,
    )
    .ok_or_else(|| DiscError::InvalidGeometry("Исходные параметры геометрии недействительны".into()))?;

    let mut seeds: Vec<([f64; 5], f64)> = Vec::new();
    if pattern == CalibrationPattern::Fine {
        for (ri_s, ro_s) in estimate_cross_shape_seeds(&data, group_count, &gen_geom, gen_params) {
            let mut cand = gen_params.clone();
            cand.inner_radius_mm = ri_s.clamp(16.0, 38.0);
            cand.outer_radius_mm = ro_s.clamp(cand.inner_radius_mm + 10.0, 60.0);
            if let Some(ev) = eval_curve_model(
                &data,
                group_count,
                &gen_geom,
                gen_params,
                &cand,
                pattern,
                symmetry_arms,
                delta_mm,
            ) {
                seeds.push(([cand.inner_radius_mm, cand.outer_radius_mm, cand.pitch_linear, cand.pitch_quadratic, cand.pitch_cubic], ev.cost));
                if ev.cost < best_eval.cost {
                    best_vec = [cand.inner_radius_mm, cand.outer_radius_mm, cand.pitch_linear, cand.pitch_quadratic, cand.pitch_cubic];
                    best_eval = ev;
                }
            }
        }
    }

    let mut search_range = base_range_mm;
    let center_seed_in = seed_src.inner_radius_mm;
    let center_seed_out = seed_src.outer_radius_mm;
    // C# CalibrationViewModel auto-range ladder with a FIXED search center.
    let mut attempt_ranges: Vec<f64> = vec![base_range_mm];
    if pattern != CalibrationPattern::Boundary {
        for r in [0.02, 0.1, 0.5, 2.0, 5.0] {
            if r > base_range_mm + 1e-6 {
                attempt_ranges.push(r);
            }
        }
    }

    let mut distinct_sols: Vec<([f64; 5], CurveEval)> = Vec::new();
    let mut final_bounds = (16.0, 38.0, 26.0, 60.0);

    for attempt_range in attempt_ranges {
        search_range = attempt_range;
        let anchor_in = center_seed_in;
        let anchor_out = center_seed_out;
        let lo_in = (anchor_in - search_range).max(16.0);
        let hi_in = (anchor_in + search_range).min(38.0).max(lo_in + 1e-4);
        let lo_out = (anchor_out - search_range).max(lo_in + 10.0);
        let hi_out = (anchor_out + search_range).min(60.0).max(lo_out + 1e-4);
        final_bounds = (lo_in, hi_in, lo_out, hi_out);

        seeds.clear();
        distinct_sols.clear();

        // Fast linearized phase-well scan so fine DVD/BD pitch turns are never skipped
        let mut center_cand = gen_params.clone();
        center_cand.inner_radius_mm = anchor_in.clamp(lo_in, hi_in);
        center_cand.outer_radius_mm = anchor_out.clamp(lo_out, hi_out);
        let mut lin_used = false;
        if let (Ok(c_geom), Some(p_plus_in), Some(p_plus_out)) = (
            DiscGeometry::new(&center_cand),
            {
                let mut p = center_cand.clone();
                p.inner_radius_mm = (center_cand.inner_radius_mm + 1e-6).min(39.0);
                DiscGeometry::new(&p).ok().map(|g| (p, g))
            },
            {
                let mut p = center_cand.clone();
                p.outer_radius_mm = (center_cand.outer_radius_mm + 1e-6).min(60.0);
                DiscGeometry::new(&p).ok().map(|g| (p, g))
            },
        ) {
            let mut ph0 = Vec::with_capacity(data.len());
            let mut din = Vec::with_capacity(data.len());
            let mut dou = Vec::with_capacity(data.len());
            let mut ok = true;
            for d in &data {
                if let (Some(a0), Some(ai), Some(ao)) = (
                    evaluate_curve_phase_at_radius(&gen_geom, &c_geom, gen_params, pattern, d.r),
                    evaluate_curve_phase_at_radius(&gen_geom, &p_plus_in.1, gen_params, pattern, d.r),
                    evaluate_curve_phase_at_radius(&gen_geom, &p_plus_out.1, gen_params, pattern, d.r),
                ) {
                    ph0.push(a0);
                    // Phases are wrapped angles: normalize the finite difference so a 2π
                    // wrap between the samples cannot poison the derivative.
                    din.push(normalize_angle(ai - a0) * 1e6);
                    dou.push(normalize_angle(ao - a0) * 1e6);
                } else {
                    ok = false;
                    break;
                }
            }
            if ok && !ph0.is_empty() {
                lin_used = true;
                let range_din = (din.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                    - din.iter().copied().fold(f64::INFINITY, f64::min))
                .max(1.0);
                let range_dou = (dou.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                    - dou.iter().copied().fold(f64::INFINITY, f64::min))
                .max(1.0);
                let mut cols = (1 + (((hi_in - lo_in) * range_din / (PI * 0.25)).ceil() as usize)).max(17);
                let mut rows = (1 + (((hi_out - lo_out) * range_dou / (PI * 0.25)).ceil() as usize)).max(17);
                if pattern == CalibrationPattern::Boundary {
                    if cols * rows > 800_000 {
                        return Err(DiscError::InvalidGeometry(
                            "Слишком много кандидатов витков в текущем диапазоне — сузьте окно поиска радиусов.".into(),
                        ));
                    }
                    // C# BoundaryFitter corner-linearization guard: the linearized well scan is
                    // only trustworthy when the exact phase stays close to its first-order model
                    // at all 4 corners. (C# CrossFitter has no such guard: it evaluates exactly.)
                    for (ci, co) in [(lo_in, lo_out), (lo_in, hi_out), (hi_in, lo_out), (hi_in, hi_out)] {
                        let mut corner = center_cand.clone();
                        corner.inner_radius_mm = ci;
                        corner.outer_radius_mm = co;
                        let corner_geom = DiscGeometry::new(&corner).map_err(|_| {
                            DiscError::InvalidGeometry(
                                "Границы окна поиска выходят за допустимую модель диска — сузьте диапазон радиусов.".into(),
                            )
                        })?;
                        let mut emin = f64::INFINITY;
                        let mut emax = f64::NEG_INFINITY;
                        for (idx, d) in data.iter().enumerate() {
                            let exact = evaluate_curve_phase_at_radius(&gen_geom, &corner_geom, gen_params, pattern, d.r)
                                .ok_or_else(|| {
                                    DiscError::InvalidGeometry(
                                        "Границы окна поиска выходят за допустимую модель диска — сузьте диапазон радиусов.".into(),
                                    )
                                })?;
                            let lin = ph0[idx]
                                + din[idx] * (ci - center_cand.inner_radius_mm)
                                + dou[idx] * (co - center_cand.outer_radius_mm);
                            // Phases are wrapped angles: compare the nonlinearity remainder
                            // modulo 2π so whole-turn wraps do not trip the guard.
                            let e = normalize_angle(exact - lin);
                            emin = emin.min(e);
                            emax = emax.max(e);
                        }
                        if emax - emin > PI / 8.0 {
                            return Err(DiscError::InvalidGeometry(
                                "Изменение угла в окне поиска слишком велико для надёжного перебора витков — сузьте диапазон радиусов.".into(),
                            ));
                        }
                    }
                } else {
                    // Fine seeds from a linearized scan but every well is refined with the exact
                    // model and analytical shape seeds are added; C# uses a 17x17 exact grid.
                    cols = cols.min(128);
                    rows = rows.min(128);
                }
                let mult = (symmetry_arms.max(1)) as f64;
                let period = (2.0 * PI) / mult;

                let mut grid = vec![f64::INFINITY; cols * rows];
                let mut diff_buf = vec![0.0f64; data.len()];
                let mut grp_means = vec![0.0f64; group_count];
                let mut grp_weights = vec![0.0f64; group_count];
                for row in 0..rows {
                    let ro = lo_out + (hi_out - lo_out) * (row as f64) / ((rows - 1) as f64);
                    let dro = ro - center_cand.outer_radius_mm;
                    for col in 0..cols {
                        let ri = lo_in + (hi_in - lo_in) * (col as f64) / ((cols - 1) as f64);
                        let dri = ri - center_cand.inner_radius_mm;
                        grp_means.fill(0.0);
                        grp_weights.fill(0.0);
                        for (idx, d) in data.iter().enumerate() {
                            let ph = ph0[idx] + din[idx] * dri + dou[idx] * dro;
                            let df = d.theta - ph;
                            diff_buf[idx] = df;
                            let w = d.weight * d.ang_scale * d.ang_scale;
                            grp_means[d.group] += w * df;
                            grp_weights[d.group] += w;
                        }
                        let mut cos_s = 0.0;
                        let mut sin_s = 0.0;
                        for g in 0..group_count {
                            if grp_weights[g] > 0.0 {
                                grp_means[g] /= grp_weights[g];
                                cos_s += grp_weights[g] * (mult * grp_means[g]).cos();
                                sin_s += grp_weights[g] * (mult * grp_means[g]).sin();
                            }
                        }
                        let rot = sin_s.atan2(cos_s) / mult;
                        // Unwrap once per continuous arm/segment (never per-point, which would erase spiral winding).
                        let mut cost = 0.0f64;
                        let mut w_tot = 0.0f64;
                        for (idx, d) in data.iter().enumerate() {
                            let shift = period * ((rot - grp_means[d.group]) / period).round();
                            let err = ((diff_buf[idx] + shift - rot) * d.ang_scale).abs();
                            let h = if err <= delta_mm {
                                0.5 * err * err
                            } else {
                                delta_mm * (err - 0.5 * delta_mm)
                            };
                            cost += d.weight * h;
                            w_tot += d.weight;
                        }
                        grid[row * cols + col] = cost / w_tot.max(1e-12);
                    }
                }
                for row in 0..rows {
                    let ro = lo_out + (hi_out - lo_out) * (row as f64) / ((rows - 1) as f64);
                    for col in 0..cols {
                        let c = grid[row * cols + col];
                        let mut is_min = true;
                        for r2 in row.saturating_sub(1)..=(row + 1).min(rows - 1) {
                            for c2 in col.saturating_sub(1)..=(col + 1).min(cols - 1) {
                                if grid[r2 * cols + c2] < c {
                                    is_min = false;
                                    break;
                                }
                            }
                        }
                        if is_min {
                            let ri = lo_in + (hi_in - lo_in) * (col as f64) / ((cols - 1) as f64);
                            seeds.push(([ri, ro, best_vec[2], best_vec[3], best_vec[4]], c));
                        }
                    }
                }
            }
        }
        if !lin_used || seeds.is_empty() {
            let steps = 11usize;
            for i in 0..steps {
                let ri = lo_in + (hi_in - lo_in) * (i as f64) / ((steps - 1) as f64);
                for j in 0..steps {
                    let ro = lo_out + (hi_out - lo_out) * (j as f64) / ((steps - 1) as f64);
                    let mut cand = gen_params.clone();
                    cand.inner_radius_mm = ri;
                    cand.outer_radius_mm = ro;
                    if let Some(ev) = eval_curve_model(
                        &data,
                        group_count,
                        &gen_geom,
                        gen_params,
                        &cand,
                        pattern,
                        symmetry_arms,
                        delta_mm,
                    ) {
                        seeds.push(([ri, ro, cand.pitch_linear, cand.pitch_quadratic, cand.pitch_cubic], ev.cost));
                    }
                }
            }
        }
        let mut clamped_best = best_vec;
        clamped_best[0] = clamped_best[0].clamp(lo_in, hi_in);
        clamped_best[1] = clamped_best[1].clamp(lo_out, hi_out);
        seeds.push((clamped_best, best_eval.cost));
        seeds.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        // C#: "Never silently truncate competing wells" — every resolved local minimum is
        // refined with the exact physical model; only an unmanageable count is a hard fail.
        if seeds.len() > 8192 {
            return Err(DiscError::InvalidGeometry(
                "Слишком много допустимых интервалов витков — сузьте диапазон радиусов или добавьте более длинный фрагмент границы.".into(),
            ));
        }
        for &(seed_v, _) in seeds.iter() {
            if let Some((v_ref, ev_ref)) = refine_curve_lm(
                &seed_v,
                2,
                &data,
                group_count,
                &gen_geom,
                gen_params,
                pattern,
                symmetry_arms,
                delta_mm,
                lo_in,
                hi_in,
                lo_out,
                hi_out,
            ) {
                let is_better = ev_ref.cost < best_eval.cost;
                if let Some(pos) = distinct_sols.iter().position(|(sv, _)| {
                    (sv[0] - v_ref[0]).abs().max((sv[1] - v_ref[1]).abs()) < 1e-5
                }) {
                    if ev_ref.cost < distinct_sols[pos].1.cost {
                        distinct_sols[pos] = (v_ref, ev_ref);
                    }
                    if is_better {
                        best_vec = distinct_sols[pos].0;
                        best_eval = eval_curve_model(
                            &data,
                            group_count,
                            &gen_geom,
                            gen_params,
                            &{
                                let mut p = gen_params.clone();
                                p.inner_radius_mm = best_vec[0];
                                p.outer_radius_mm = best_vec[1];
                                p.pitch_linear = best_vec[2];
                                p.pitch_quadratic = best_vec[3];
                                p.pitch_cubic = best_vec[4];
                                p
                            },
                            pattern,
                            symmetry_arms,
                            delta_mm,
                        )
                        .unwrap_or(best_eval);
                    }
                } else {
                    if is_better {
                        best_vec = v_ref;
                        best_eval = eval_curve_model(
                            &data,
                            group_count,
                            &gen_geom,
                            gen_params,
                            &{
                                let mut p = gen_params.clone();
                                p.inner_radius_mm = best_vec[0];
                                p.outer_radius_mm = best_vec[1];
                                p.pitch_linear = best_vec[2];
                                p.pitch_quadratic = best_vec[3];
                                p.pitch_cubic = best_vec[4];
                                p
                            },
                            pattern,
                            symmetry_arms,
                            delta_mm,
                        )
                        .unwrap_or(best_eval);
                    }
                    distinct_sols.push((v_ref, ev_ref));
                }
            }
        }
        distinct_sols.sort_by(|a, b| a.1.cost.partial_cmp(&b.1.cost).unwrap_or(std::cmp::Ordering::Equal));
        let near_edge = (best_vec[0] - lo_in).abs() < search_range * 0.005
            || (hi_in - best_vec[0]).abs() < search_range * 0.005
            || (best_vec[1] - lo_out).abs() < search_range * 0.005
            || (hi_out - best_vec[1]).abs() < search_range * 0.005;
        if !near_edge {
            break;
        }
    }

    let mut warnings = Vec::new();
    let mut ambiguous_winding = false;
    let span = data.iter().map(|d| d.r).fold(f64::NEG_INFINITY, f64::max)
        - data.iter().map(|d| d.r).fold(f64::INFINITY, f64::min);
    let target_span = (best_vec[1] - best_vec[0]).max(1.0);
    let (lo_in, hi_in, lo_out, hi_out) = final_bounds;

    if pattern == CalibrationPattern::Boundary {
        let on_boundary = (best_vec[0] - lo_in).min(hi_in - best_vec[0]) < search_range * 0.002
            || (best_vec[1] - lo_out).min(hi_out - best_vec[1]) < search_range * 0.002;
        if on_boundary {
            warnings.push(
                "Решение Boundary упёрлось в границу окна поиска — уточните радиусы в Coarse и проверьте разметку.".into(),
            );
        }
        if best_eval.rms_mm > 0.15 || best_eval.max_mm > (0.3_f64).max(best_eval.rms_mm * 4.0) {
            warnings.push(
                "Фрагменты границы не согласуются с одной моделью диска — проверьте ошибочные точки, коррекцию перспективы и не пересекает ли фрагмент другую границу.".into(),
            );
        }
        let noise = best_eval.rms_mm.max(0.02);
        let eff_n = effective_point_count(&data).min((prep.independent_regions * 5) as f64);
        let ambiguity_gap = noise * noise * 12.0 / (eff_n - 3.0).max(1.0);
        if distinct_sols.iter().skip(1).any(|(sv, ev)| {
            ev.rms_mm * ev.rms_mm <= best_eval.rms_mm * best_eval.rms_mm + ambiguity_gap
                && (sv[0] - best_vec[0]).abs().max((sv[1] - best_vec[1]).abs()) > 0.00015
        }) {
            ambiguous_winding = true;
            warnings.push(
                "Обнаружены конкурирующие витки с близкой ошибкой — удлините разметку волны ближе к R_in/R_out.".into(),
            );
        }
    }

    // Adaptive Huber scale pass (C# CalibrationCrossFitter parity):
    // if a minority of bad clicks inflates RMS far above the median residual, tighten delta and re-refine 2-DOF.
    let mut effective_delta = delta_mm;
    if !best_eval.residuals.is_empty() {
        let mut abs_res: Vec<f64> = best_eval.residuals.iter().map(|r| r.abs()).collect();
        abs_res.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median_abs = if abs_res.len() % 2 == 1 {
            abs_res[abs_res.len() / 2]
        } else {
            0.5 * (abs_res[abs_res.len() / 2 - 1] + abs_res[abs_res.len() / 2])
        };
        if best_eval.rms_mm > median_abs * 2.5 {
            let tight = (3.0 * 1.4826 * median_abs).clamp(0.01, delta_mm);
            if tight < delta_mm * 0.75 {
                if let Some((vt, evt)) = refine_curve_lm(
                    &best_vec,
                    2,
                    &data,
                    group_count,
                    &gen_geom,
                    gen_params,
                    pattern,
                    symmetry_arms,
                    tight,
                    lo_in,
                    hi_in,
                    lo_out,
                    hi_out,
                ) {
                    best_vec = vt;
                    best_eval = evt;
                    effective_delta = tight;
                }
            }
        }
    }

    // 2. Optional 5-DOF Cubic Pitch Refinement (R_in, R_out, c1, c2, c3)
    // C# CalibrationCubicFitter parity: >= 12 distinct radial levels & >= 60% radial coverage.
    if fit_cubic && pattern == CalibrationPattern::Fine {
        let mut radial_levels: Vec<i64> = data.iter().map(|d| (d.r * 1e4).round() as i64).collect();
        radial_levels.sort_unstable();
        radial_levels.dedup();
        if radial_levels.len() >= 12 && span / target_span >= 0.60 {
            let c_lo_in = (best_vec[0] - search_range).max(16.0);
            let c_hi_in = (best_vec[0] + search_range).min(38.0);
            let c_lo_out = (best_vec[1] - search_range).max(c_lo_in + 10.0);
            let c_hi_out = (best_vec[1] + search_range).min(60.0);
            if let Some((v5, ev5)) = refine_curve_lm(
                &best_vec,
                5,
                &data,
                group_count,
                &gen_geom,
                gen_params,
                pattern,
                symmetry_arms,
                effective_delta,
                c_lo_in,
                c_hi_in,
                c_lo_out,
                c_hi_out,
            ) {
                let eval_v5 = |v: &[f64; 5]| -> Option<CurveEval> {
                    if v[0] < c_lo_in
                        || v[0] > c_hi_in
                        || v[1] < c_lo_out
                        || v[1] > c_hi_out
                        || v[1] <= v[0] + 5.0
                        || (v[2] - best_vec[2]).abs() > 0.05
                        || (v[3] - best_vec[3]).abs() > 0.05
                        || (v[4] - best_vec[4]).abs() > 0.05
                    {
                        return None;
                    }
                    let mut p = gen_params.clone();
                    p.inner_radius_mm = v[0];
                    p.outer_radius_mm = v[1];
                    p.pitch_linear = v[2];
                    p.pitch_quadratic = v[3];
                    p.pitch_cubic = v[4];
                    eval_curve_model(
                        &data,
                        group_count,
                        &gen_geom,
                        gen_params,
                        &p,
                        pattern,
                        symmetry_arms,
                        effective_delta,
                    )
                };
                let indep_val = compute_curve_jacobian(&v5, &ev5, 5, &eval_v5)
                    .map(|jac| jacobian_independence(&jac, &data, 5))
                    .unwrap_or(-1.0);
                let independent = indep_val >= 1e-7;
                if ev5.cost < best_eval.cost * 0.995 && independent {
                    best_vec = v5;
                    best_eval = ev5;
                } else if ev5.cost < best_eval.cost * 0.995 && !independent {
                    warnings.push(
                        "Точек недостаточно для разделения c1..c3 и радиусов R_in/R_out — сохранены уточнённые радиусы.".into(),
                    );
                }
            }
        } else {
            warnings.push(
                "Для кубического шага c1..c3 нужно >= 12 различных радиусов и >= 60% покрытия (уточнены R_in и R_out).".into(),
            );
        }
    }

    // C#-parity winding ambiguity gate for the label-free Fine workflow: a competing
    // well with comparable RMS means the turn count is not confirmed — block application.
    if pattern == CalibrationPattern::Fine {
        let noise = best_eval.rms_mm.max(0.02);
        let eff_n = effective_point_count(&data).min((prep.independent_regions * 5) as f64);
        let ambiguity_gap = noise * noise * 12.0 / (eff_n - 3.0).max(1.0);
        if distinct_sols.iter().skip(1).any(|(sv, ev)| {
            ev.rms_mm * ev.rms_mm <= best_eval.rms_mm * best_eval.rms_mm + ambiguity_gap
                && (sv[0] - best_vec[0]).abs().max((sv[1] - best_vec[1]).abs()) > 0.00015
        }) {
            ambiguous_winding = true;
            warnings.push(
                "Обнаружены конкурирующие витки креста с близкой ошибкой — результат НЕ применён. Удлините лучи или добавьте фрагменты на других радиусах.".into(),
            );
        }
    }

    let mut updated = gen_params.clone();
    updated.inner_radius_mm = best_vec[0];
    updated.outer_radius_mm = best_vec[1];
    updated.pitch_linear = best_vec[2];
    updated.pitch_quadratic = best_vec[3];
    updated.pitch_cubic = best_vec[4];
    updated.validate()?;

    if best_eval.rms_mm > 0.35 {
        warnings.push(format!(
            "Высокая невязка кривой RMS={:.3} мм — проверьте совпадение точек и перспективу диска.",
            best_eval.rms_mm
        ));
    }
    let predicted_curves = predict_calibration_curves(gen_params, &updated, pattern, best_eval.rotation);
    let point_errors = data
        .iter()
        .zip(&best_eval.residuals)
        .map(|(d, &residual)| CurvePointError {
            segment_id: prep.group_ids[d.group],
            x_mm: d.x_mm,
            y_mm: d.y_mm,
            error_mm: residual.abs(),
        })
        .collect();

    // C# CalibrationBoundaryFitter: ANY warning means the winding is not confirmed and the
    // result must not be applied or propagated. Fine blocks only on winding ambiguity;
    // its other warnings (cubic coverage, high RMS) stay informational.
    let succeeded = if pattern == CalibrationPattern::Boundary {
        warnings.is_empty()
    } else {
        !ambiguous_winding
    };
    Ok(CurveFitResult {
        succeeded,
        updated_params: updated,
        rotation_rad: best_eval.rotation,
        rms_error_mm: best_eval.rms_mm,
        max_error_mm: best_eval.max_mm,
        predicted_curves,
        point_errors,
        warnings,
    })
}

fn estimate_cross_shape_seeds(
    data: &[PhaseDatum],
    group_count: usize,
    gen_geom: &DiscGeometry,
    gen_params: &DiscParameters,
) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    if group_count == 0 || data.len() < 4 {
        return out;
    }
    let sign = gen_geom.spiral_angle_sign();
    let mut weights = vec![0.0; group_count];
    let mut radii = vec![0.0; group_count];
    let mut invs = vec![0.0; group_count];
    let mut angles = vec![0.0; group_count];
    let mut w_tot = 0.0;
    let mut r_sum = 0.0;

    for d in data {
        let w = d.weight * d.ang_scale * d.ang_scale;
        weights[d.group] += w;
        radii[d.group] += w * d.r;
        invs[d.group] += w / d.r;
        angles[d.group] += w * (d.theta * sign);
        w_tot += w;
        r_sum += w * d.r;
    }
    if w_tot <= 0.0 {
        return out;
    }
    let r_scale = r_sum / w_tot;
    if !r_scale.is_finite() || r_scale <= 0.0 {
        return out;
    }
    for g in 0..group_count {
        if weights[g] <= 0.0 {
            return out;
        }
        radii[g] /= weights[g];
        invs[g] /= weights[g];
        angles[g] /= weights[g];
    }

    let mut uu = 0.0;
    let mut uv = 0.0;
    let mut vv = 0.0;
    let mut uy = 0.0;
    for d in data {
        let w = d.weight * d.ang_scale * d.ang_scale;
        let u = (d.r - radii[d.group]) / r_scale;
        let v = (1.0 / d.r - invs[d.group]) * r_scale;
        let y = d.theta * sign - angles[d.group];
        uu += w * u * u;
        uv += w * u * v;
        vv += w * v * v;
        uy += w * u * y;
    }
    if uu <= 0.0 || vv <= 0.0 {
        return out;
    }
    let proj = uv / uu;
    let mut perp2 = 0.0;
    let mut perp_y = 0.0;
    for d in data {
        let w = d.weight * d.ang_scale * d.ang_scale;
        let u = (d.r - radii[d.group]) / r_scale;
        let v = (1.0 / d.r - invs[d.group]) * r_scale - proj * u;
        let y = d.theta * sign - angles[d.group];
        perp2 += w * v * v;
        perp_y += w * v * y;
    }
    if !perp2.is_finite() || perp2 <= vv * 1e-14 {
        return out;
    }
    let inv_coef = perp_y / perp2;
    let alpha = (uy - inv_coef * uv) / (uu * r_scale);
    let beta = inv_coef * r_scale;
    let bg = (gen_params.outer_radius_mm - gen_params.inner_radius_mm)
        * (gen_params.outer_radius_mm + gen_params.inner_radius_mm)
        / (2.0 * gen_params.track_length_mm());
    let disc = 1.0 + 4.0 * alpha * bg;
    if !alpha.is_finite() || !beta.is_finite() || !disc.is_finite() || disc < 0.0 {
        return out;
    }
    let q = (1.0 + disc.sqrt()) * 0.5;
    for z in [q, -alpha * bg / q] {
        if !z.is_finite() || z <= 0.0 {
            continue;
        }
        let k = z * z;
        let d_off = -2.0 * z * bg * beta;
        let ri2 = (gen_params.inner_radius_mm.powi(2) - d_off) / k;
        let ro2 = (gen_params.outer_radius_mm.powi(2) - d_off) / k;
        if ri2.is_finite() && ro2.is_finite() && ri2 > 0.0 && ro2 > ri2 {
            out.push((ri2.sqrt(), ro2.sqrt()));
        }
    }
    out
}

/// Computes central-difference Jacobian (falling back to one-sided at bounds) for `dim` in {2, 5}.
fn compute_curve_jacobian<F>(
    cur: &[f64; 5],
    cur_ev: &CurveEval,
    dim: usize,
    eval_vec: &F,
) -> Option<Vec<[f64; 5]>>
where
    F: Fn(&[f64; 5]) -> Option<CurveEval>,
{
    let m = cur_ev.residuals.len();
    let mut jac = vec![[0.0f64; 5]; m];
    for k in 0..dim {
        let eps = if k < 2 { 2e-6 } else { 2e-7 };
        let mut vp = *cur;
        vp[k] += eps;
        let fwd = eval_vec(&vp);
        let mut vm = *cur;
        vm[k] -= eps;
        let bwd = eval_vec(&vm);
        match (fwd, bwd) {
            (Some(ev_p), Some(ev_m)) => {
                let span = 2.0 * eps;
                for i in 0..m {
                    jac[i][k] = (ev_p.residuals[i] - ev_m.residuals[i]) / span;
                }
            }
            (Some(ev_p), None) => {
                for i in 0..m {
                    jac[i][k] = (ev_p.residuals[i] - cur_ev.residuals[i]) / eps;
                }
            }
            (None, Some(ev_m)) => {
                for i in 0..m {
                    jac[i][k] = (cur_ev.residuals[i] - ev_m.residuals[i]) / eps;
                }
            }
            (None, None) => return None,
        }
    }
    Some(jac)
}

/// Modified Gram-Schmidt independence test (2 orthogonalization passes) matching C# `CalibrationCubicFitter`.
fn jacobian_independence(jac: &[[f64; 5]], data: &[PhaseDatum], dim: usize) -> f64 {
    let m = data.len();
    if m == 0 || jac.len() != m {
        return 0.0;
    }
    let mut basis: Vec<Vec<f64>> = Vec::with_capacity(dim);
    let mut independence = 1.0_f64;
    for k in 0..dim {
        let mut col: Vec<f64> = (0..m)
            .map(|i| jac[i][k] * data[i].weight.max(0.0).sqrt())
            .collect();
        let norm = col.iter().map(|v| v * v).sum::<f64>().sqrt();
        if !norm.is_finite() || norm <= 0.0 {
            return 0.0;
        }
        for v in &mut col {
            *v /= norm;
        }
        for _ in 0..2 {
            for prev in &basis {
                let proj: f64 = col.iter().zip(prev.iter()).map(|(a, b)| a * b).sum();
                for (a, b) in col.iter_mut().zip(prev.iter()) {
                    *a -= proj * b;
                }
            }
        }
        let rem = col.iter().map(|v| v * v).sum::<f64>().sqrt();
        independence = independence.min(rem);
        if !rem.is_finite() || rem < 1e-12 {
            return 0.0;
        }
        for v in &mut col {
            *v /= rem;
        }
        basis.push(col);
    }
    independence
}

/// Solves diagonally scaled Levenberg-Marquardt normal equations for `D` in {2, 5}.
fn solve_scaled_lm_step<const D: usize>(
    jac: &[[f64; 5]],
    residuals: &[f64],
    data: &[PhaseDatum],
    delta_mm: f64,
    lambda: f64,
) -> Option<[f64; 5]> {
    let mut jtj = [[0.0f64; D]; D];
    let mut jtr = [0.0f64; D];
    for (i, d) in data.iter().enumerate() {
        let err = residuals[i].abs();
        let hw = d.weight * if err <= delta_mm { 1.0 } else { delta_mm / err };
        for a in 0..D {
            jtr[a] -= hw * jac[i][a] * residuals[i];
            for b in 0..=a {
                jtj[a][b] += hw * jac[i][a] * jac[i][b];
            }
        }
    }
    let mut scales = [1.0f64; D];
    for a in 0..D {
        scales[a] = jtj[a][a].max(1e-30).sqrt();
    }
    for a in 0..D {
        jtr[a] /= scales[a];
        for b in 0..=a {
            let v = jtj[a][b] / (scales[a] * scales[b]);
            jtj[a][b] = v;
            jtj[b][a] = v;
        }
        jtj[a][a] += lambda;
    }
    let s = solve_linear_system::<D>(&mut jtj, &mut jtr)?;
    let mut out = [0.0f64; 5];
    for a in 0..D {
        out[a] = s[a] / scales[a];
    }
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn refine_curve_lm(
    start: &[f64; 5],
    dim: usize,
    data: &[PhaseDatum],
    group_count: usize,
    gen_geom: &DiscGeometry,
    gen_params: &DiscParameters,
    pattern: CalibrationPattern,
    symmetry_arms: usize,
    delta_mm: f64,
    lo_in: f64,
    hi_in: f64,
    lo_out: f64,
    hi_out: f64,
) -> Option<([f64; 5], CurveEval)> {
    let eval_vec = |v: &[f64; 5]| -> Option<CurveEval> {
        if v[0] < lo_in
            || v[0] > hi_in
            || v[1] < lo_out
            || v[1] > hi_out
            || v[1] <= v[0] + 5.0
            || (v[2] - start[2]).abs() > 0.05
            || (v[3] - start[3]).abs() > 0.05
            || (v[4] - start[4]).abs() > 0.05
        {
            return None;
        }
        let mut p = gen_params.clone();
        p.inner_radius_mm = v[0];
        p.outer_radius_mm = v[1];
        p.pitch_linear = v[2];
        p.pitch_quadratic = v[3];
        p.pitch_cubic = v[4];
        eval_curve_model(
            data,
            group_count,
            gen_geom,
            gen_params,
            &p,
            pattern,
            symmetry_arms,
            delta_mm,
        )
    };

    let mut cur = *start;
    let mut cur_ev = eval_vec(&cur)?;
    let mut lambda = if dim == 5 { 1e-5 } else { 1e-4 };
    let max_iters = if dim == 5 { 120 } else { 60 };
    let min_rms = if dim == 5 { 1e-7 } else { 1e-6 };
    let min_diff = if dim == 5 { 1e-17 } else { 1e-13 };
    let max_backtrack = if dim == 5 { 12 } else { 6 };
    let max_lambda = if dim == 5 { 1e10 } else { 1e8 };

    for _ in 0..max_iters {
        if cur_ev.rms_mm < min_rms {
            break;
        }
        let Some(jac) = compute_curve_jacobian(&cur, &cur_ev, dim, &eval_vec) else {
            break;
        };

        let step = if dim == 2 {
            solve_scaled_lm_step::<2>(&jac, &cur_ev.residuals, data, delta_mm, lambda)
        } else {
            solve_scaled_lm_step::<5>(&jac, &cur_ev.residuals, data, delta_mm, lambda)
        };
        let Some(step) = step else {
            break;
        };

        let mut improved = false;
        for bk in 0..max_backtrack {
            let scale = 0.5_f64.powi(bk);
            let mut cand = cur;
            for k in 0..dim {
                cand[k] += step[k] * scale;
            }
            if let Some(cand_ev) = eval_vec(&cand) {
                if cand_ev.cost < cur_ev.cost {
                    let diff = cur_ev.cost - cand_ev.cost;
                    cur = cand;
                    cur_ev = cand_ev;
                    lambda = (lambda * 0.35).max(1e-12);
                    improved = true;
                    if diff < min_diff {
                        return Some((cur, cur_ev));
                    }
                    break;
                }
            }
        }
        if !improved {
            lambda *= 8.0;
            if lambda > max_lambda {
                break;
            }
        }
    }
    Some((cur, cur_ev))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoTraceResult {
    pub band_points_mm: Vec<(f64, f64)>,
    pub curve_segments: Vec<CurveTraceSegment>,
    #[serde(default)]
    pub ring_radii_mm: Vec<f64>,
    pub confidence: f64,
    pub note: String,
}

#[inline]
fn rgba_luma(rgba: &[u8], w: usize, x: usize, y: usize) -> f64 {
    let idx = (y * w + x) * 4;
    let r = rgba[idx] as f64;
    let g = rgba[idx + 1] as f64;
    let b = rgba[idx + 2] as f64;
    (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0
}

fn bilinear_luma(luma: &[f64], w: usize, h: usize, x: f64, y: f64) -> f64 {
    if !x.is_finite() || !y.is_finite() || w < 2 || h < 2 {
        return 0.5;
    }
    let xc = x.clamp(0.0, (w - 2) as f64);
    let yc = y.clamp(0.0, (h - 2) as f64);
    let x0 = xc.floor() as usize;
    let y0 = yc.floor() as usize;
    let fx = xc - x0 as f64;
    let fy = yc - y0 as f64;
    let v00 = luma[y0 * w + x0];
    let v10 = luma[y0 * w + x0 + 1];
    let v01 = luma[(y0 + 1) * w + x0];
    let v11 = luma[(y0 + 1) * w + x0 + 1];
    (v00 * (1.0 - fx) + v10 * fx) * (1.0 - fy) + (v01 * (1.0 - fx) + v11 * fx) * fy
}

/// Computer-vision auto-detector for the outer rim and central hole of a photographed disc.
/// Uses edge contrast + radial gradient voting + RANSAC-style Pratt circle pruning.
pub fn auto_detect_disc_contours(
    rgba: &[u8],
    width: usize,
    height: usize,
    physical_outer_mm: f64,
    physical_hole_mm: f64,
) -> Result<(Vec<(f64, f64)>, Vec<(f64, f64)>)> {
    if width < 32 || height < 32 || rgba.len() < width * height * 4 {
        return Err(DiscError::InvalidGeometry("Слишком маленькое или пустое фото для автодетекции".into()));
    }
    let mut luma = vec![0.0f64; width * height];
    for y in 0..height {
        for x in 0..width {
            luma[y * width + x] = rgba_luma(rgba, width, x, y);
        }
    }

    // Background luminance from border strip
    let mut bg_samples = Vec::new();
    let bx = (width / 20).max(2);
    let by = (height / 20).max(2);
    for y in (0..height).step_by(4) {
        for x in (0..width).step_by(4) {
            if x < bx || x + bx >= width || y < by || y + by >= height {
                bg_samples.push(luma[y * width + x]);
            }
        }
    }
    bg_samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let bg_lum = bg_samples[bg_samples.len() / 2];

    // Unweighted geometric bounding-box centroid of silhouette (immune to asymmetric light/dark art halves!)
    let mut fg_count = 0usize;
    let mut sum_x = 0.0;
    let mut sum_y = 0.0;
    let mut min_x = width as f64;
    let mut max_x = 0.0f64;
    let mut min_y = height as f64;
    let mut max_y = 0.0f64;
    for y in (by..(height - by)).step_by(2) {
        for x in (bx..(width - bx)).step_by(2) {
            let diff = (luma[y * width + x] - bg_lum).abs();
            if diff > 0.14 {
                let xf = x as f64;
                let yf = y as f64;
                fg_count += 1;
                sum_x += xf;
                sum_y += yf;
                min_x = min_x.min(xf);
                max_x = max_x.max(xf);
                min_y = min_y.min(yf);
                max_y = max_y.max(yf);
            }
        }
    }
    let (cx0, cy0, r0) = if fg_count > 30 && max_x > min_x + 20.0 && max_y > min_y + 20.0 {
        let _ = (sum_x, sum_y);
        (
            0.5 * (min_x + max_x),
            0.5 * (min_y + max_y),
            0.25 * ((max_x - min_x) + (max_y - min_y)),
        )
    } else {
        (width as f64 * 0.5, height as f64 * 0.5, (width.min(height) as f64) * 0.42)
    };

    // Cast radial rays OUTSIDE-IN so interior artwork never eclipses the physical outer rim
    let n_outer_rays = 36usize;
    let r_min = (r0 * 0.72).max(12.0);
    let r_max = (r0 * 1.28).min((width.max(height) as f64) * 0.72);
    let mut outer_candidates = Vec::new();
    for k in 0..n_outer_rays {
        let ang = (k as f64) * 2.0 * PI / (n_outer_rays as f64);
        let ca = ang.cos();
        let sa = ang.sin();
        let mut best_g = 0.0f64;
        let mut best_r = r0;
        let steps = 90usize;
        for s in (1..(steps - 1)).rev() {
            let r = r_min + (r_max - r_min) * (s as f64) / ((steps - 1) as f64);
            let xp = cx0 + r * ca;
            let yp = cy0 + r * sa;
            if xp < 3.0 || yp < 3.0 || xp >= (width - 3) as f64 || yp >= (height - 3) as f64 {
                continue;
            }
            let lin = bilinear_luma(&luma, width, height, cx0 + (r - 2.0) * ca, cy0 + (r - 2.0) * sa);
            let lout = bilinear_luma(&luma, width, height, cx0 + (r + 2.0) * ca, cy0 + (r + 2.0) * sa);
            let g = (lout - lin).abs();
            // Pick the first strong rim edge stepping inward from background
            if (lin - bg_lum).abs() > 0.14 && g > 0.10 {
                best_g = g;
                best_r = r;
                break;
            }
            if g > best_g {
                best_g = g;
                best_r = r;
            }
        }
        if best_g > 0.05 {
            outer_candidates.push((cx0 + best_r * ca, cy0 + best_r * sa));
        }
    }

    if outer_candidates.len() < 6 {
        return Ok(suggest_photo_contours(width, height, 6));
    }

    // Prune worst 25% outliers via Pratt fit, then do Pass 2 tight-band radial refinement around fitted center
    let fit0 = fit_circle_pratt(&outer_candidates)?;
    outer_candidates.sort_by(|a, b| {
        let ea = ((a.0 - fit0.cx).hypot(a.1 - fit0.cy) - fit0.r).abs();
        let eb = ((b.0 - fit0.cx).hypot(b.1 - fit0.cy) - fit0.r).abs();
        ea.partial_cmp(&eb).unwrap_or(std::cmp::Ordering::Equal)
    });
    let keep_out = ((outer_candidates.len() * 3) / 4).max(6);
    let fit1 = fit_circle_pratt(&outer_candidates[..keep_out])?;

    let mut pass2 = Vec::new();
    let p2_lo = (fit1.r * 0.85).max(8.0);
    let p2_hi = (fit1.r * 1.15).min((width.max(height) as f64) * 0.72);
    for k in 0..48usize {
        let ang = (k as f64) * 2.0 * PI / 48.0;
        let ca = ang.cos();
        let sa = ang.sin();
        let mut best_g = 0.0f64;
        let mut best_r = fit1.r;
        for s in 1..40usize {
            let r = p2_lo + (p2_hi - p2_lo) * (s as f64) / 39.0;
            let xp = fit1.cx + r * ca;
            let yp = fit1.cy + r * sa;
            if xp < 3.0 || yp < 3.0 || xp >= (width - 3) as f64 || yp >= (height - 3) as f64 {
                continue;
            }
            let lin = bilinear_luma(&luma, width, height, fit1.cx + (r - 2.0) * ca, fit1.cy + (r - 2.0) * sa);
            let lout = bilinear_luma(&luma, width, height, fit1.cx + (r + 2.0) * ca, fit1.cy + (r + 2.0) * sa);
            let g = (lout - lin).abs();
            if g > best_g {
                best_g = g;
                best_r = r;
            }
        }
        if best_g > 0.04 {
            pass2.push((fit1.cx + best_r * ca, fit1.cy + best_r * sa));
        }
    }
    let outer_fit = if pass2.len() >= 8 {
        let f2 = fit_circle_pratt(&pass2)?;
        pass2.sort_by(|a, b| {
            let ea = ((a.0 - f2.cx).hypot(a.1 - f2.cy) - f2.r).abs();
            let eb = ((b.0 - f2.cx).hypot(b.1 - f2.cy) - f2.r).abs();
            ea.partial_cmp(&eb).unwrap_or(std::cmp::Ordering::Equal)
        });
        let k2 = ((pass2.len() * 3) / 4).max(6);
        fit_circle_pratt(&pass2[..k2])?
    } else {
        fit1
    };

    // Detect center hole independently (find dark/contrast hub hole centroid inside inner 30% of outer_fit)
    let hole_r_est = outer_fit.r * (physical_hole_mm / physical_outer_mm.max(10.0));
    let mut ring_lums = Vec::new();
    for k in 0..24usize {
        let ang = (k as f64) * 2.0 * PI / 24.0;
        let rx = outer_fit.cx + (hole_r_est * 2.1) * ang.cos();
        let ry = outer_fit.cy + (hole_r_est * 2.1) * ang.sin();
        if rx >= 1.0 && ry >= 1.0 && rx < (width - 1) as f64 && ry < (height - 1) as f64 {
            ring_lums.push(bilinear_luma(&luma, width, height, rx, ry));
        }
    }
    ring_lums.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let hub_lum = ring_lums.get(ring_lums.len() / 2).copied().unwrap_or(0.75);

    let search_box = (hole_r_est * 2.2).ceil() as isize;
    let mut h_sw = 0.0;
    let mut h_sx = 0.0;
    let mut h_sy = 0.0;
    let ocx_i = outer_fit.cx.round() as isize;
    let ocy_i = outer_fit.cy.round() as isize;
    for dy in -search_box..=search_box {
        for dx in -search_box..=search_box {
            let xx = ocx_i + dx;
            let yy = ocy_i + dy;
            if xx < 0 || yy < 0 || xx >= width as isize || yy >= height as isize {
                continue;
            }
            if ((dx * dx + dy * dy) as f64) > (hole_r_est * 2.1).powi(2) {
                continue;
            }
            let diff = (luma[yy as usize * width + xx as usize] - hub_lum).abs();
            if diff > 0.16 {
                h_sw += diff;
                h_sx += diff * (xx as f64);
                h_sy += diff * (yy as f64);
            }
        }
    }
    let (hcx0, hcy0) = if h_sw > 4.0 {
        (h_sx / h_sw, h_sy / h_sw)
    } else {
        (outer_fit.cx, outer_fit.cy)
    };

    let hr_min = (hole_r_est * 0.55).max(3.0);
    let hr_max = (hole_r_est * 1.65).min(outer_fit.r * 0.45);
    let mut hole_candidates = Vec::new();
    for k in 0..24usize {
        let ang = (k as f64) * 2.0 * PI / 24.0;
        let ca = ang.cos();
        let sa = ang.sin();
        let mut best_g = 0.0f64;
        let mut best_r = hole_r_est;
        let steps = 50usize;
        for s in 1..(steps - 1) {
            let r = hr_min + (hr_max - hr_min) * (s as f64) / ((steps - 1) as f64);
            let lin = bilinear_luma(&luma, width, height, hcx0 + (r - 1.5) * ca, hcy0 + (r - 1.5) * sa);
            let lout = bilinear_luma(&luma, width, height, hcx0 + (r + 1.5) * ca, hcy0 + (r + 1.5) * sa);
            let g = (lout - lin).abs();
            if g > best_g {
                best_g = g;
                best_r = r;
            }
        }
        if best_g > 0.04 {
            hole_candidates.push((hcx0 + best_r * ca, hcy0 + best_r * sa));
        }
    }

    let outer_pts: Vec<(f64, f64)> = (0..8)
        .map(|i| {
            let a = (i as f64) * 2.0 * PI / 8.0;
            (outer_fit.cx + outer_fit.r * a.cos(), outer_fit.cy + outer_fit.r * a.sin())
        })
        .collect();

    let hole_pts = if hole_candidates.len() >= 5 {
        let h0 = fit_circle_pratt(&hole_candidates)?;
        hole_candidates.sort_by(|a, b| {
            let ea = ((a.0 - h0.cx).hypot(a.1 - h0.cy) - h0.r).abs();
            let eb = ((b.0 - h0.cx).hypot(b.1 - h0.cy) - h0.r).abs();
            ea.partial_cmp(&eb).unwrap_or(std::cmp::Ordering::Equal)
        });
        let keep_h = ((hole_candidates.len() * 3) / 4).max(5);
        let hf = fit_circle_pratt(&hole_candidates[..keep_h])?;
        (0..6)
            .map(|i| {
                let a = (i as f64) * 2.0 * PI / 6.0;
                (hf.cx + hf.r * a.cos(), hf.cy + hf.r * a.sin())
            })
            .collect()
    } else {
        (0..6)
            .map(|i| {
                let a = (i as f64) * 2.0 * PI / 6.0;
                (outer_fit.cx + hole_r_est * a.cos(), outer_fit.cy + hole_r_est * a.sin())
            })
            .collect()
    };

    Ok((outer_pts, hole_pts))
}

/// Computer-vision auto-tracer for Coarse bands, Boundary S-curves, or Fine cross arms on a rectified disc image.
pub fn auto_trace_pattern_curves(
    rect_rgba: &[u8],
    dim: usize,
    canvas_radius_mm: f64,
    approx_params: &DiscParameters,
    pattern: CalibrationPattern,
) -> Result<AutoTraceResult> {
    if dim < 64 || rect_rgba.len() < dim * dim * 4 || canvas_radius_mm <= 10.0 {
        return Err(DiscError::InvalidGeometry("Выровненное изображение диска отсутствует или слишком мало".into()));
    }
    let mut luma = vec![0.0f64; dim * dim];
    for y in 0..dim {
        for x in 0..dim {
            luma[y * dim + x] = rgba_luma(rect_rgba, dim, x, y);
        }
    }
    let half = (dim as f64) * 0.5;
    let px_per_mm = half / canvas_radius_mm;
    let sample_mm = |xm: f64, ym: f64| -> f64 {
        bilinear_luma(&luma, dim, dim, half + xm * px_per_mm, half + ym * px_per_mm)
    };

    let r_in = approx_params.inner_radius_mm;
    let r_out = approx_params.outer_radius_mm;

    match pattern {
        CalibrationPattern::Coarse => {
            let coarse_p = params_for_coarse_geometry(approx_params);
            let expected_r: Vec<f64> = coarse_band_edge_progress(&coarse_p)
                .iter()
                .map(|&p| (r_in * r_in + p * (r_out * r_out - r_in * r_in)).sqrt())
                .collect();

            // Solid 14% guard strips form continuous 360-deg rings at all 6 edges B1..B6!
            // Scan 36 azimuths, determine dominant polarity (dark bands on light or inverted),
            // and take the robust median radius per edge + cleanest ray azimuth.
            let n_rays = 36usize;
            // Track both positive and negative gradient peaks per (ray, edge) so opposite-polarity
            // guard boundaries and disc outer borders can never hijack an edge of known polarity.
            let mut per_edge_peaks: [Vec<(f64, f64, f64, f64)>; 6] = Default::default();
            let mut normal_score = 0.0;
            let mut invert_score = 0.0;

            for ray_i in 0..n_rays {
                let ang = (ray_i as f64) * (2.0 * PI / (n_rays as f64));
                let ca = ang.cos();
                let sa = ang.sin();
                for (bi, &er) in expected_r.iter().enumerate() {
                    let sign_dir = if bi % 2 == 0 { -1.0 } else { 1.0 };
                    let search_lo = (er - 2.6).max(r_in - 2.0);
                    let search_hi = (er + 2.6).min(r_out + 1.5);
                    let mut best_pos_g = 0.0f64;
                    let mut best_pos_r = er;
                    let mut best_neg_g = 0.0f64;
                    let mut best_neg_r = er;
                    let steps = 104usize;
                    for s in 0..=steps {
                        let r = search_lo + (search_hi - search_lo) * (s as f64) / (steps as f64);
                        let g = sample_mm((r + 0.22) * ca, (r + 0.22) * sa)
                            - sample_mm((r - 0.22) * ca, (r - 0.22) * sa);
                        if g > best_pos_g {
                            best_pos_g = g;
                            best_pos_r = r;
                        }
                        if -g > best_neg_g {
                            best_neg_g = -g;
                            best_neg_r = r;
                        }
                    }
                    let (norm_r, norm_s, inv_r, inv_s) = if sign_dir < 0.0 {
                        (best_neg_r, best_neg_g, best_pos_r, best_pos_g)
                    } else {
                        (best_pos_r, best_pos_g, best_neg_r, best_neg_g)
                    };
                    normal_score += norm_s;
                    invert_score += inv_s;
                    per_edge_peaks[bi].push((norm_r, norm_s, inv_r, inv_s));
                }
            }

            let use_normal = normal_score >= invert_score;
            let mut edge_radii = [0.0f64; 6];
            let mut ray_scores = vec![0.0f64; n_rays];
            let mut conf_sum = 0.0;

            for bi in 0..6 {
                let mut valid_r: Vec<f64> = per_edge_peaks[bi]
                    .iter()
                    .enumerate()
                    .filter_map(|(ri, &(nr, ns, ir, is_))| {
                        let (r, strength) = if use_normal { (nr, ns) } else { (ir, is_) };
                        if strength > 0.015 {
                            ray_scores[ri] += strength;
                            Some(r)
                        } else {
                            None
                        }
                    })
                    .collect();
                if valid_r.is_empty() {
                    valid_r = per_edge_peaks[bi]
                        .iter()
                        .map(|&(nr, _, ir, _)| if use_normal { nr } else { ir })
                        .collect();
                }
                valid_r.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                edge_radii[bi] = valid_r[valid_r.len() / 2];
                conf_sum += per_edge_peaks[bi]
                    .iter()
                    .map(|&(_, ns, _, is_)| if use_normal { ns } else { is_ })
                    .sum::<f64>()
                    / (n_rays as f64);
            }

            let best_ray_idx = ray_scores
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(i, _)| i)
                .unwrap_or(0);
            let best_ang = (best_ray_idx as f64) * (2.0 * PI / (n_rays as f64));
            let (ca, sa) = (best_ang.cos(), best_ang.sin());
            let best_pts: Vec<(f64, f64)> = edge_radii.iter().map(|&r| (r * ca, r * sa)).collect();

            Ok(AutoTraceResult {
                band_points_mm: best_pts,
                curve_segments: Vec::new(),
                ring_radii_mm: Vec::new(),
                confidence: (conf_sum / 6.0 / 0.25).clamp(0.0, 1.0),
                note: format!(
                    "Авто-разметка сплошных краёв Coarse B1..B6 (сектор {:.0}°)",
                    best_ang.to_degrees()
                ),
            })
        }
        CalibrationPattern::Boundary => {
            let n_r = 26usize;
            let n_ang = 360usize;
            let mut seg0 = Vec::with_capacity(n_r);
            let mut seg1 = Vec::with_capacity(n_r);
            let hw = 10usize;
            let mut conf_sum = 0.0;

            for ri in 0..n_r {
                let r = (r_in + 0.6) + (r_out - r_in - 1.2) * (ri as f64) / ((n_r - 1) as f64);
                let ring: Vec<f64> = (0..n_ang)
                    .map(|ai| {
                        let th = (ai as f64) * (2.0 * PI) / (n_ang as f64);
                        sample_mm(r * th.cos(), r * th.sin())
                    })
                    .collect();

                let mut best_pos_idx = 0usize;
                let mut best_pos_val = f64::NEG_INFINITY;
                let mut best_neg_idx = 0usize;
                let mut best_neg_val = f64::INFINITY;
                for ai in 0..n_ang {
                    let mut left = 0.0;
                    let mut right = 0.0;
                    for d in 1..=hw {
                        left += ring[(ai + n_ang - d) % n_ang];
                        right += ring[(ai + d) % n_ang];
                    }
                    let resp = (right - left) / (hw as f64);
                    if resp > best_pos_val {
                        best_pos_val = resp;
                        best_pos_idx = ai;
                    }
                    if resp < best_neg_val {
                        best_neg_val = resp;
                        best_neg_idx = ai;
                    }
                }
                let t0 = (best_pos_idx as f64) * (2.0 * PI) / (n_ang as f64);
                let t1 = (best_neg_idx as f64) * (2.0 * PI) / (n_ang as f64);
                seg0.push((r * t0.cos(), r * t0.sin()));
                seg1.push((r * t1.cos(), r * t1.sin()));
                conf_sum += (best_pos_val.abs() + best_neg_val.abs()) * 0.5;
            }
            Ok(AutoTraceResult {
                band_points_mm: Vec::new(),
                curve_segments: vec![
                    CurveTraceSegment { id: 0, points_mm: seg0 },
                    CurveTraceSegment { id: 1, points_mm: seg1 },
                ],
                ring_radii_mm: Vec::new(),
                confidence: (conf_sum / n_r as f64).clamp(0.0, 1.0),
                note: "Авто-трассировка Boundary (2 противоположные S-границы)".into(),
            })
        }
        CalibrationPattern::Fine => {
            // 1. Detect concentric rings (median azimuthal luma ignores the narrow crosshairs)
            let nom_rings = fine_ring_radii_mm(approx_params);
            let ring_median = |rad: f64| -> f64 {
                let mut vals = [0.0f64; 36];
                for (i, slot) in vals.iter_mut().enumerate() {
                    let th = (i as f64) * (2.0 * PI / 36.0);
                    *slot = sample_mm(rad * th.cos(), rad * th.sin());
                }
                vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                vals[18]
            };
            let mut detected_rings = Vec::with_capacity(nom_rings.len());
            for &er in &nom_rings {
                let bg_lo = ring_median((er - 1.7).clamp(r_in + 0.15, r_out - 0.15));
                let bg_hi = ring_median((er + 1.7).clamp(r_in + 0.15, r_out - 0.15));
                let bg = 0.5 * (bg_lo + bg_hi);
                let lo = (er - 1.4).max(r_in + 0.2);
                let hi = (er + 1.4).min(r_out - 0.2);
                let mut best_r = er;
                let mut best_diff = 0.0;
                for s in 0..29 {
                    let r = lo + (hi - lo) * (s as f64) / 28.0;
                    let diff = (ring_median(r) - bg).abs();
                    if diff > best_diff {
                        best_diff = diff;
                        best_r = r;
                    }
                }
                if best_diff > 0.04 {
                    detected_rings.push(best_r);
                }
            }

            // 2. Trace 4 spiral cross arms between the concentric rings
            let avoid_rings = if detected_rings.is_empty() {
                &nom_rings
            } else {
                &detected_rings
            };
            let n_r = 36usize;
            let n_ang = 360usize;
            let q = n_ang / 4; // 90 deg
            let half_q = n_ang / 8; // 45 deg diagonal reference
            let mut arms: [Vec<(f64, f64)>; 4] = Default::default();
            let mut arm_scores = [0.0f64; 4];
            let mut prev_qi: Option<f64> = None;
            let mut arm_deg = [0.0f64; 4];
            let mut conf_sum = 0.0;
            let mut valid_steps = 0usize;
            let pol_sign = if approx_params.transform.invert_colors { -1.0 } else { 1.0 };

            for ri in 0..n_r {
                let r = (r_in + 0.8) + (r_out - r_in - 1.6) * (ri as f64) / ((n_r - 1) as f64);
                if avoid_rings.iter().any(|&rr| (r - rr).abs() < 0.90) {
                    continue;
                }
                let ring: Vec<f64> = (0..n_ang)
                    .map(|ai| {
                        let th = (ai as f64) * (2.0 * PI) / (n_ang as f64);
                        sample_mm(r * th.cos(), r * th.sin())
                    })
                    .collect();
                let mut scores = vec![0.0f64; q];
                let mut per_arm_all = vec![[0.0f64; 4]; q];
                for qi in 0..q {
                    let mut s = 0.0;
                    for k in 0..4 {
                        let arm_v = ring[(qi + k * q) % n_ang];
                        let diag_v = ring[(qi + half_q + k * q) % n_ang];
                        let c = pol_sign * (diag_v - arm_v);
                        per_arm_all[qi][k] = c;
                        // Clamp negative glare inversions so 1-2 washed-out arms don't cancel visible ones
                        s += c.max(-0.08);
                    }
                    scores[qi] = s;
                }
                let mut best_qi = 0usize;
                let mut best_smooth = f64::NEG_INFINITY;
                for qi in 0..q {
                    // Continuity window +/- 18 deg when tracking outward
                    if let Some(pq) = prev_qi {
                        let d = ((qi as f64 - pq + (q as f64) * 0.5).rem_euclid(q as f64)) - (q as f64) * 0.5;
                        if d.abs() > 18.0 {
                            continue;
                        }
                    }
                    // Symmetric 5-tap smoothing places best_qi at the centerline of wider inner arms
                    let mut sm = 0.0;
                    for tap in -2isize..=2isize {
                        let idx = (qi as isize + tap).rem_euclid(q as isize) as usize;
                        sm += scores[idx];
                    }
                    if sm > best_smooth {
                        best_smooth = sm;
                        best_qi = qi;
                    }
                }
                let best_score = scores[best_qi];
                if best_score / 4.0 < 0.02 {
                    continue;
                }
                // Sub-degree centroid around best_qi across the dark stripe plateau
                let thresh = best_score * 0.80;
                let mut w_sum = 0.0;
                let mut d_sum = 0.0;
                for off in -7isize..=7isize {
                    let idx = (best_qi as isize + off).rem_euclid(q as isize) as usize;
                    let sc = scores[idx];
                    if sc >= thresh && sc > 0.0 {
                        let w = sc - thresh * 0.5;
                        w_sum += w;
                        d_sum += w * (off as f64);
                    }
                }
                let cur_deg = (best_qi as f64) + if w_sum > 0.0 { d_sum / w_sum } else { 0.0 };

                // Unwrap continuously so crossing 0°/90° never swaps arm identities!
                if let Some(pq) = prev_qi {
                    let delta = ((cur_deg - pq + (q as f64) * 0.5).rem_euclid(q as f64)) - (q as f64) * 0.5;
                    for ad in &mut arm_deg {
                        *ad += delta;
                    }
                } else {
                    for k in 0..4 {
                        arm_deg[k] = cur_deg + (k * q) as f64;
                    }
                }
                prev_qi = Some(cur_deg);
                conf_sum += best_score / 4.0;
                valid_steps += 1;
                for k in 0..4 {
                    arm_scores[k] += per_arm_all[best_qi][k];
                    let th = arm_deg[k].to_radians();
                    arms[k].push((r * th.cos(), r * th.sin()));
                }
            }

            let step_denom = valid_steps.max(1) as f64;
            let best_arm_idx = arm_scores
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(i, _)| i)
                .unwrap_or(0);
            let mut curve_segments: Vec<CurveTraceSegment> = arms
                .into_iter()
                .enumerate()
                .filter(|(k, pts)| {
                    !pts.is_empty() && (arm_scores[*k] / step_denom >= 0.015 || *k == best_arm_idx)
                })
                .map(|(id, points_mm)| CurveTraceSegment { id, points_mm })
                .collect();
            if curve_segments.is_empty() {
                curve_segments.push(CurveTraceSegment { id: 0, points_mm: Vec::new() });
            }
            let arm_count = curve_segments.iter().filter(|s| !s.points_mm.is_empty()).count();
            let note = if detected_rings.is_empty() {
                format!("Авто-трассировка Fine ({} лучей креста)", arm_count)
            } else {
                format!(
                    "Авто-трассировка Fine ({} колец + {} лучей креста)",
                    detected_rings.len(),
                    arm_count
                )
            };
            Ok(AutoTraceResult {
                band_points_mm: Vec::new(),
                curve_segments,
                ring_radii_mm: detected_rings,
                confidence: (conf_sum / valid_steps.max(1) as f64).clamp(0.0, 1.0),
                note,
            })
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibrationSession {
    pub schema_version: u32,
    pub pattern: CalibrationPattern,
    pub photo_path: String,
    pub outer_points: Vec<(f64, f64)>,
    pub hole_points: Vec<(f64, f64)>,
    #[serde(default)]
    pub band_edges: Vec<BandEdgePoint>,
    #[serde(default)]
    pub curve_segments: Vec<CurveTraceSegment>,
    #[serde(default)]
    pub fine_ring_radii_mm: Vec<f64>,
    pub physical_outer_mm: f64,
    pub physical_hole_mm: f64,
    pub center_offset_mm: f64,
    pub rms_mm: f64,
    pub parameters: DiscParameters,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub calibrated_speed: Option<f64>,
    #[serde(default)]
    pub calibrated_tool: Option<String>,
    #[serde(default)]
    pub coarse_rms_mm: Option<f64>,
    #[serde(default)]
    pub boundary_rms_mm: Option<f64>,
    #[serde(default)]
    pub fine_rms_mm: Option<f64>,
    #[serde(default)]
    pub calibrated_pattern: Option<CalibrationPattern>,
    #[serde(default)]
    pub calibrated_parameters: Option<DiscParameters>,
}

impl Default for CalibrationSession {
    fn default() -> Self {
        Self {
            schema_version: 5,
            pattern: CalibrationPattern::Coarse,
            photo_path: String::new(),
            outer_points: Vec::new(),
            hole_points: Vec::new(),
            band_edges: Vec::new(),
            curve_segments: vec![CurveTraceSegment {
                id: 0,
                points_mm: Vec::new(),
            }],
            fine_ring_radii_mm: Vec::new(),
            physical_outer_mm: 60.0,
            physical_hole_mm: 7.5,
            center_offset_mm: 0.0,
            rms_mm: 0.0,
            parameters: DiscParameters::default_dvd(),
            notes: String::new(),
            calibrated_speed: None,
            calibrated_tool: None,
            coarse_rms_mm: None,
            boundary_rms_mm: None,
            fine_rms_mm: None,
            calibrated_pattern: None,
            calibrated_parameters: None,
        }
    }
}

impl CalibrationSession {
    pub fn autosave_path() -> PathBuf {
        app_config_dir().join("autosave_calibration.json")
    }

    pub fn accept_parameters(&mut self, parameters: DiscParameters) {
        self.calibrated_pattern = Some(self.pattern);
        self.calibrated_parameters = Some(parameters);
    }

    pub fn accepted_parameters(&self) -> Option<&DiscParameters> {
        let succeeded = match self.calibrated_pattern? {
            CalibrationPattern::Coarse => self.coarse_rms_mm.is_some(),
            CalibrationPattern::Boundary => self.boundary_rms_mm.is_some(),
            CalibrationPattern::Fine => self.fine_rms_mm.is_some(),
        };
        if succeeded {
            self.calibrated_parameters.as_ref()
        } else {
            None
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        atomic_write_json(path, self)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw)?)
    }
}
