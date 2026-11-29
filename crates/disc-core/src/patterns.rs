use std::f64::consts::PI;
use serde::{Deserialize, Serialize};
use crate::geometry::DiscGeometry;
use crate::params::DiscParameters;

pub const COARSE_BANDS_PROGRESS: [(f64, f64); 3] = [
    (0.035, 0.170),
    (0.305, 0.510),
    (0.705, 0.955),
];

pub const COARSE_BAND_EDGES: [f64; 6] = [0.035, 0.170, 0.305, 0.510, 0.705, 0.955];

/// Permille intervals matching `CalibrationWideBandPattern.AlternatingBands` in C#.
const COARSE_BAND_PERMILLE: [(u64, u64); 3] = [(35, 170), (305, 510), (705, 955)];

/// Solid dark guard strips at both inner and outer edges of each Coarse band (14% of band width each).
pub const COARSE_GUARD_FRACTION: f64 = 0.14;

/// Virtual-radius chirp offset (mm) around nominal band radius in each AngleSweep station (+/- 0.65 mm).
pub const COARSE_SWEEP_VIRTUAL_OFFSET_MM: f64 = 0.65;

/// Forces zero cubic pitch terms when modeling/building Coarse wide-band targets (C# `ParametersForGeometry`).
pub fn params_for_coarse_geometry(params: &DiscParameters) -> DiscParameters {
    let mut p = params.clone();
    p.pitch_linear = 0.0;
    p.pitch_quadratic = 0.0;
    p.pitch_cubic = 0.0;
    p
}

/// Sector-aligned normalized progress intervals `[start, end)` for the 3 Coarse bands.
pub fn coarse_band_progress_ranges(params: &DiscParameters) -> [(f64, f64); 3] {
    let total = params.total_sectors;
    let usable = params.usable_sectors.min(total);
    let unit = if params.family == crate::params::DiscFamily::BluRay {
        32u64
    } else {
        1u64
    };
    let units = u64::from(usable) / unit;
    if total == 0 || units < 23 {
        return COARSE_BANDS_PROGRESS;
    }
    let total_f = f64::from(total);
    let mut out = COARSE_BANDS_PROGRESS;
    for (i, &(sp, ep)) in COARSE_BAND_PERMILLE.iter().enumerate() {
        let rs = (units * sp + 999) / 1000;
        let re = (units * ep + 999) / 1000;
        if re > rs {
            out[i] = (((unit * rs) as f64) / total_f, ((unit * re) as f64) / total_f);
        }
    }
    out
}

/// Returns the 6 monotonic radial edge progress coordinates `[B1_in, B1_out, B2_in, B2_out, B3_in, B3_out]`.
pub fn coarse_band_edge_progress(params: &DiscParameters) -> [f64; 6] {
    let r = coarse_band_progress_ranges(params);
    [r[0].0, r[0].1, r[1].0, r[1].1, r[2].0, r[2].1]
}

/// Chirped angular pilot inside one Coarse band (`CalibrationAngleSweepStation` in C#).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoarseAngleSweepStation {
    pub band_index: usize,
    pub band_start_q: f64,
    pub band_end_q: f64,
    pub start_progress: f64,
    pub end_progress: f64,
    pub start_virtual_radius_mm: f64,
    pub end_virtual_radius_mm: f64,
    pub track_length_mm: f64,
    pub squared_slope: f64,
}

impl CoarseAngleSweepStation {
    /// Builds the 3 AngleSweep stations inside `[start_q + 14%, end_q - 14%]` using zero-pitch geometry.
    pub fn build_all(params: &DiscParameters) -> Option<[Self; 3]> {
        let coarse_p = params_for_coarse_geometry(params);
        let geom = DiscGeometry::new(&coarse_p).ok()?;
        let ranges = coarse_band_progress_ranges(&coarse_p);
        let track_len = coarse_p.track_length_mm();
        if !track_len.is_finite() || track_len <= 0.0 {
            return None;
        }
        let make_station = |i: usize| {
            let (b_start, b_end) = ranges[i];
            let guard = COARSE_GUARD_FRACTION * (b_end - b_start);
            let s = b_start + guard;
            let e = b_end - guard;
            let offset = if i % 2 == 0 {
                COARSE_SWEEP_VIRTUAL_OFFSET_MM
            } else {
                -COARSE_SWEEP_VIRTUAL_OFFSET_MM
            };
            let v_s = (geom.at_progress(s).0 - offset).max(1.0);
            let v_e = (geom.at_progress(e).0 + offset).max(1.0);
            let sq_slope = (v_e - v_s) * (v_e + v_s) / (e - s).max(1e-12);
            Self {
                band_index: i,
                band_start_q: b_start,
                band_end_q: b_end,
                start_progress: s,
                end_progress: e,
                start_virtual_radius_mm: v_s,
                end_virtual_radius_mm: v_e,
                track_length_mm: track_len,
                squared_slope: sq_slope,
            }
        };
        Some([make_station(0), make_station(1), make_station(2)])
    }

    #[inline]
    pub fn virtual_radius_at(&self, progress: f64) -> f64 {
        (self.start_virtual_radius_mm * self.start_virtual_radius_mm
            + (progress - self.start_progress) * self.squared_slope)
            .max(1e-6)
            .sqrt()
    }

    #[inline]
    pub fn phase_at(&self, progress: f64) -> f64 {
        2.0 * self.track_length_mm * (progress - self.start_progress)
            / (self.start_virtual_radius_mm + self.virtual_radius_at(progress))
    }

    #[inline]
    pub fn tone_is_dark(radians: f64) -> bool {
        radians.rem_euclid(2.0 * PI) < PI
    }
}

/// Evaluates whether a whole DVD sector is dark (`true`) or light (`false`) for `AngleSweep` Coarse.
#[inline]
pub fn coarse_sector_is_dark(
    sector_index: u32,
    total_sectors: u32,
    stations: &[CoarseAngleSweepStation; 3],
    invert_colors: bool,
) -> bool {
    let q = (f64::from(sector_index) + 0.5) / f64::from(total_sectors.max(1));
    let mut dark = false;
    for st in stations {
        if q >= st.band_start_q && q < st.band_end_q {
            dark = if q >= st.start_progress && q < st.end_progress {
                CoarseAngleSweepStation::tone_is_dark(st.phase_at(q))
            } else {
                // Solid 14% guard strips at both band edges
                true
            };
            break;
        }
    }
    if invert_colors { !dark } else { dark }
}

/// Precomputed sampler for fast tight-loop evaluation (ISO generation, preview, readback).
pub struct CalibrationSampler {
    pattern: CalibrationPattern,
    params: DiscParameters,
    geom: DiscGeometry,
    coarse_geom: Option<DiscGeometry>,
    coarse_stations: Option<[CoarseAngleSweepStation; 3]>,
}

impl CalibrationSampler {
    pub fn new(pattern: CalibrationPattern, params: &DiscParameters) -> crate::error::Result<Self> {
        let geom = DiscGeometry::new(params)?;
        let (coarse_geom, coarse_stations) = if pattern == CalibrationPattern::Coarse {
            let cp = params_for_coarse_geometry(params);
            let cg = if params.pitch_linear == 0.0
                && params.pitch_quadratic == 0.0
                && params.pitch_cubic == 0.0
            {
                None
            } else {
                DiscGeometry::new(&cp).ok()
            };
            (cg, CoarseAngleSweepStation::build_all(&cp))
        } else {
            (None, None)
        };
        Ok(Self {
            pattern,
            params: params.clone(),
            geom,
            coarse_geom,
            coarse_stations,
        })
    }

    #[inline]
    pub fn coarse_stations(&self) -> Option<&[CoarseAngleSweepStation; 3]> {
        self.coarse_stations.as_ref()
    }

    #[inline]
    pub fn sample_xy(&self, x_mm: f64, y_mm: f64) -> bool {
        let r = (x_mm * x_mm + y_mm * y_mm).sqrt();
        if r < self.params.inner_radius_mm - 1e-6 || r > self.params.outer_radius_mm + 1e-6 {
            return false;
        }
        let r = r.clamp(self.params.inner_radius_mm, self.params.outer_radius_mm);
        let dark = match self.pattern {
            CalibrationPattern::Coarse => {
                let cg = self.coarse_geom.as_ref().unwrap_or(&self.geom);
                sample_coarse_with_stations(
                    x_mm,
                    y_mm,
                    r,
                    cg,
                    self.coarse_stations.as_ref(),
                    &self.params,
                )
            }
            CalibrationPattern::Boundary => sample_boundary(x_mm, y_mm, r, &self.params),
            CalibrationPattern::Fine => sample_fine(x_mm, y_mm, r, &self.params),
        };
        if self.params.transform.invert_colors { !dark } else { dark }
    }
}

pub const FINE_RING_STEP_MM: f64 = 4.0;
pub const FINE_RING_OFFSET_MM: f64 = 1.5;
pub const FINE_RING_HALF_WIDTH_MM: f64 = 0.55;
pub const FINE_CROSS_HALF_WIDTH_MM: f64 = 0.85;
pub const FINE_CROSS_HALF_WIDTH_INNER_MM: f64 = 1.35;

/// Returns nominal concentric ring radii (mm) for the Fine calibration pattern.
pub fn fine_ring_radii_mm(params: &DiscParameters) -> Vec<f64> {
    let mut radii = Vec::new();
    let mut r = params.inner_radius_mm + FINE_RING_OFFSET_MM;
    let max_r = params.outer_radius_mm - 0.5 + 1e-6;
    while r <= max_r {
        radii.push(r);
        r += FINE_RING_STEP_MM;
    }
    radii
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CalibrationPattern {
    /// 3 radial bands (3.5%-17%, 30.5%-51%, 70.5%-95.5%) with 50% AngleSweep modulation + cardinal ticks
    Coarse,
    /// Sinusoidal oscillating half-disc boundary (3 periods, +/- 90 deg)
    Boundary,
    /// Concentric rings every 4 mm (1.1 mm wide) + 0/90/180/270 deg radial crosshairs (~1.7-2.7 mm wide)
    Fine,
}

impl CalibrationPattern {
    pub const ALL: [CalibrationPattern; 3] = [
        CalibrationPattern::Coarse,
        CalibrationPattern::Boundary,
        CalibrationPattern::Fine,
    ];

    pub fn id(self) -> &'static str {
        match self {
            CalibrationPattern::Coarse => "coarse",
            CalibrationPattern::Boundary => "boundary",
            CalibrationPattern::Fine => "fine",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "coarse" | "0" => Some(Self::Coarse),
            "boundary" | "1" => Some(Self::Boundary),
            "fine" | "2" => Some(Self::Fine),
            _ => None,
        }
    }

    pub fn name_ru(self) -> &'static str {
        match self {
            CalibrationPattern::Coarse => "1. Грубая (Coarse — 3 полосы + угловой сдвиг)",
            CalibrationPattern::Boundary => "2. Граница (Boundary — S-кривая полудиска)",
            CalibrationPattern::Fine => "3. Точная (Fine — кольца + крест)",
        }
    }

    pub fn description_ru(self) -> &'static str {
        match self {
            CalibrationPattern::Coarse => {
                "Три широкие полосы со сплошными краями (14%) и угловой меткой внутри — надёжный поиск реальных R_in и R_out."
            }
            CalibrationPattern::Boundary => {
                "Синусоидальная граница полудиска (3 периода) — уточнение R_in и R_out (выполняется после Coarse)."
            }
            CalibrationPattern::Fine => {
                "Концентрические кольца каждые 4 мм и перекрестия 0°/90°/180°/270° для финального расчёта R_in, R_out и шага c1..c3."
            }
        }
    }

    /// Samples whether point (x_mm, y_mm) should be dark (`true`) or light (`false`).
    /// Uses exact track geometry progress for Coarse bands so variable pitch / CD / BD match physical radii!
    #[inline]
    pub fn sample_with_geom(
        self,
        x_mm: f64,
        y_mm: f64,
        params: &DiscParameters,
        geom: &DiscGeometry,
    ) -> bool {
        let r = (x_mm * x_mm + y_mm * y_mm).sqrt();
        if r < params.inner_radius_mm - 1e-6 || r > params.outer_radius_mm + 1e-6 {
            return false;
        }
        let r = r.clamp(params.inner_radius_mm, params.outer_radius_mm);

        let dark = match self {
            CalibrationPattern::Coarse => {
                let stations = CoarseAngleSweepStation::build_all(params);
                sample_coarse_with_stations(x_mm, y_mm, r, geom, stations.as_ref(), params)
            }
            CalibrationPattern::Boundary => sample_boundary(x_mm, y_mm, r, params),
            CalibrationPattern::Fine => sample_fine(x_mm, y_mm, r, params),
        };

        if params.transform.invert_colors {
            !dark
        } else {
            dark
        }
    }
}

#[inline]
fn sample_coarse_with_stations(
    x_mm: f64,
    y_mm: f64,
    r: f64,
    coarse_geom: &DiscGeometry,
    stations: Option<&[CoarseAngleSweepStation; 3]>,
    params: &DiscParameters,
) -> bool {
    let q = if params.pitch_linear == 0.0 && params.pitch_quadratic == 0.0 && params.pitch_cubic == 0.0 {
        coarse_geom.progress_at_radius(r)
    } else {
        let r_i2 = params.inner_radius_mm * params.inner_radius_mm;
        let span = params.outer_radius_mm * params.outer_radius_mm - r_i2;
        if span > 0.0 {
            ((r * r - r_i2) / span).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };

    if let Some(sts) = stations {
        for st in sts {
            if q >= st.band_start_q && q < st.band_end_q {
                if q >= st.start_progress && q < st.end_progress {
                    let theta = y_mm.atan2(x_mm);
                    let ang = coarse_geom.angle_at_radius_ext(r).unwrap_or(0.0);
                    let phase = coarse_geom.spiral_angle_sign() * theta - ang + st.phase_at(q);
                    return CoarseAngleSweepStation::tone_is_dark(phase);
                }
                return true;
            }
        }
        return false;
    }

    coarse_band_progress_ranges(params)
        .iter()
        .any(|&(s, e)| q >= s && q < e)
}

#[inline]
pub fn boundary_phase_at_radius(r: f64, params: &DiscParameters) -> f64 {
    let span = params.outer_radius_mm - params.inner_radius_mm;
    if span <= 0.0 {
        return 0.0;
    }
    let norm_r = ((r - params.inner_radius_mm) / span).clamp(0.0, 1.0);
    (PI * 0.5) * (2.0 * PI * 3.0 * norm_r).sin()
}

#[inline]
fn sample_boundary(x_mm: f64, y_mm: f64, r: f64, params: &DiscParameters) -> bool {
    let phase = boundary_phase_at_radius(r, params);
    (x_mm * phase.cos() + y_mm * phase.sin()) < 0.0
}

/// Concentric rings every 4 mm (~1.1 mm wide) + four-arm reference cross (0/90/180/270 deg).
/// Cross arms taper slightly wider toward the inner radius (from ~1.7 mm at R_out to ~2.7 mm at R_in)
/// while keeping the exact 0/90/180/270 deg centerlines, so strongly sheared spirals stay visible near R_in.
#[inline]
fn sample_fine(x_mm: f64, y_mm: f64, r: f64, params: &DiscParameters) -> bool {
    let span = (params.outer_radius_mm - params.inner_radius_mm).max(1.0);
    let inner_t = ((params.outer_radius_mm - r) / span).clamp(0.0, 1.0);
    let cross_hw = FINE_CROSS_HALF_WIDTH_MM
        + inner_t * (FINE_CROSS_HALF_WIDTH_INNER_MM - FINE_CROSS_HALF_WIDTH_MM);
    if x_mm.abs() <= cross_hw || y_mm.abs() <= cross_hw {
        return true;
    }

    let start_r = params.inner_radius_mm + FINE_RING_OFFSET_MM;
    let max_ring_r = params.outer_radius_mm - 0.5;
    if r >= start_r - FINE_RING_HALF_WIDTH_MM && r <= max_ring_r + FINE_RING_HALF_WIDTH_MM {
        let rel = (r - start_r).max(0.0);
        let ring_idx = (rel / FINE_RING_STEP_MM).round();
        let ring_r = start_r + ring_idx * FINE_RING_STEP_MM;
        if ring_r <= max_ring_r + 1e-6 && (r - ring_r).abs() <= FINE_RING_HALF_WIDTH_MM {
            return true;
        }
    }
    false
}
