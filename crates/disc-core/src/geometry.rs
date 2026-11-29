use std::f64::consts::PI;
use crate::error::{DiscError, Result};
use crate::params::{
    DiscFamily, DiscParameters, BD_CHANNEL_BITS_PER_RECORDING_UNIT, BD_SECTORS_PER_CLUSTER,
    CD_SECTOR_BYTES, DVD_CHANNEL_BITS_PER_SECTOR,
};

// Positive half of the 8-point Gauss-Legendre quadrature rule.
const GL_NODES: [f64; 4] = [
    0.1834346424956498,
    0.5255324099163290,
    0.7966664774136267,
    0.9602898564975363,
];
const GL_WEIGHTS: [f64; 4] = [
    0.3626837833783620,
    0.3137066458778873,
    0.2223810344533745,
    0.1012285362903763,
];

const ANGLE_HERMITE_TOL: f64 = 5e-10;
const MAX_SUBDIVISION_DEPTH: u32 = 20;

#[derive(Debug, Clone, Copy)]
struct Segment {
    radius_start: f64,
    width: f64,
    arc_start: f64,
    arc_delta: f64,
    arc_deriv_start: f64,
    arc_deriv_end: f64,
    angle_start: f64,
    angle_delta: f64,
    angle_deriv_start: f64,
    angle_deriv_end: f64,
}

#[derive(Debug, Clone, Copy)]
struct IntegralVal {
    length: f64,
    angle: f64,
    derivative: f64,
}

/// Checks endpoints and interior critical points so 1 + c1*x + c2*x^2 + c3*x^3 > 0 on [0, 1].
pub fn validate_pitch_coefficients(linear: f64, quadratic: f64, cubic: f64) -> Result<()> {
    if !linear.is_finite() || !quadratic.is_finite() || !cubic.is_finite() {
        return Err(DiscError::InvalidGeometry(
            "Pitch coefficients must be finite".into(),
        ));
    }
    let eval = |x: f64| 1.0 + x * (linear + x * (quadratic + x * cubic));
    if eval(0.0) <= 0.0 || eval(1.0) <= 0.0 {
        return Err(DiscError::InvalidGeometry(
            "Pitch polynomial 1 + c1*x + c2*x^2 + c3*x^3 must remain positive at x=0 and x=1".into(),
        ));
    }
    if cubic.abs() < 1e-18 {
        if quadratic.abs() > 1e-18 {
            let x = -linear / (2.0 * quadratic);
            if x > 0.0 && x < 1.0 && eval(x) <= 0.0 {
                return Err(DiscError::InvalidGeometry(
                    "Pitch polynomial becomes non-positive inside [0, 1]".into(),
                ));
            }
        }
    } else {
        // 3*c3*x^2 + 2*c2*x + c1 = 0 => disc = c2^2 - 3*c1*c3
        let disc = quadratic * quadratic - 3.0 * linear * cubic;
        if disc >= 0.0 {
            let root = disc.sqrt();
            for x in [(-quadratic - root) / (3.0 * cubic), (-quadratic + root) / (3.0 * cubic)] {
                if x > 0.0 && x < 1.0 && eval(x) <= 0.0 {
                    return Err(DiscError::InvalidGeometry(
                        "Pitch polynomial becomes non-positive inside [0, 1]".into(),
                    ));
                }
            }
        }
    }
    Ok(())
}

#[inline]
fn primitive(r: f64, b: f64) -> f64 {
    let root = (r * r + b * b).sqrt();
    0.5 * (r * root + b * b * (r / b).asinh())
}

#[inline]
fn constant_arc(r_in: f64, r: f64, b: f64) -> f64 {
    (primitive(r, b) - primitive(r_in, b)) / b
}

#[inline]
fn hermite(t: f64, delta: f64, d0: f64, d1: f64) -> f64 {
    let t2 = t * t;
    let t3 = t2 * t;
    let h01 = -2.0 * t3 + 3.0 * t2;
    let h10 = t3 - 2.0 * t2 + t;
    let h11 = t3 - t2;
    h01 * delta + h10 * d0 + h11 * d1
}

#[inline]
fn invert_hermite(target: f64, delta: f64, d0: f64, d1: f64) -> f64 {
    let mut t = if delta > 0.0 {
        (target / delta).clamp(0.0, 1.0)
    } else {
        0.5
    };
    for _ in 0..5 {
        let val = hermite(t, delta, d0, d1) - target;
        let t2 = t * t;
        let dh01 = -6.0 * t2 + 6.0 * t;
        let dh10 = 3.0 * t2 - 4.0 * t + 1.0;
        let dh11 = 3.0 * t2 - 2.0 * t;
        let deriv = dh01 * delta + dh10 * d0 + dh11 * d1;
        if deriv.abs() > 1e-18 {
            t = (t - val / deriv).clamp(0.0, 1.0);
        }
    }
    t
}

#[inline]
fn add_compensated(sum: &mut f64, err: &mut f64, val: f64) {
    let y = val - *err;
    let t = *sum + y;
    *err = (t - *sum) - y;
    *sum = t;
}

/// Exact Archimedean / cubic-pitch track geometry matching DiscImageStudio.Core.DvdTrackGeometry.
#[derive(Debug, Clone)]
pub struct ExactSpiralGeometry {
    pub inner_radius_mm: f64,
    pub outer_radius_mm: f64,
    pub track_length_mm: f64,
    pub radial_growth_per_radian_mm: f64,
    pub total_angle_radians: f64,
    pub is_constant_pitch: bool,
    linear: f64,
    quadratic: f64,
    cubic: f64,
    range: f64,
    length_scale: f64,
    const_r_i2: f64,
    const_b2: f64,
    const_two_b: f64,
    const_inner_prim: f64,
    segments: Vec<Segment>,
}

impl ExactSpiralGeometry {
    pub fn new(
        inner_radius_mm: f64,
        outer_radius_mm: f64,
        track_length_mm: f64,
        linear: f64,
        quadratic: f64,
        cubic: f64,
    ) -> Result<Self> {
        if !inner_radius_mm.is_finite() || inner_radius_mm <= 0.0 {
            return Err(DiscError::InvalidGeometry(
                "inner_radius_mm must be positive".into(),
            ));
        }
        if !outer_radius_mm.is_finite() || outer_radius_mm <= inner_radius_mm {
            return Err(DiscError::InvalidGeometry(
                "outer_radius_mm must exceed inner_radius_mm".into(),
            ));
        }
        let range = outer_radius_mm - inner_radius_mm;
        if !track_length_mm.is_finite() || track_length_mm <= range {
            return Err(DiscError::InvalidGeometry(
                "track_length_mm must exceed radial span".into(),
            ));
        }
        validate_pitch_coefficients(linear, quadratic, cubic)?;

        let is_constant_pitch = linear == 0.0 && quadratic == 0.0 && cubic == 0.0;
        if is_constant_pitch {
            let mut low = 1e-15;
            let mut high = outer_radius_mm.max(1.0);
            while constant_arc(inner_radius_mm, outer_radius_mm, high) > track_length_mm {
                high *= 2.0;
            }
            for _ in 0..120 {
                let mid = 0.5 * (low + high);
                if constant_arc(inner_radius_mm, outer_radius_mm, mid) > track_length_mm {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            let b = 0.5 * (low + high);
            return Ok(Self {
                inner_radius_mm,
                outer_radius_mm,
                track_length_mm,
                radial_growth_per_radian_mm: b,
                total_angle_radians: range / b,
                is_constant_pitch: true,
                linear,
                quadratic,
                cubic,
                range,
                length_scale: 1.0,
                const_r_i2: inner_radius_mm * inner_radius_mm,
                const_b2: b * b,
                const_two_b: 2.0 * b,
                const_inner_prim: primitive(inner_radius_mm, b),
                segments: Vec::new(),
            });
        }

        let mut geom = Self {
            inner_radius_mm,
            outer_radius_mm,
            track_length_mm,
            radial_growth_per_radian_mm: 0.0,
            total_angle_radians: 0.0,
            is_constant_pitch: false,
            linear,
            quadratic,
            cubic,
            range,
            length_scale: 1.0,
            const_r_i2: 0.0,
            const_b2: 0.0,
            const_two_b: 0.0,
            const_inner_prim: 0.0,
            segments: Vec::new(),
        };

        let thin_len = geom.integrate_adaptive(inner_radius_mm, outer_radius_mm, 1.0, true).length;
        let mut lower = 0.0;
        let mut upper = track_length_mm / thin_len;
        let mut inv_b = upper;
        for _ in 0..80 {
            let val = geom.integrate_adaptive(inner_radius_mm, outer_radius_mm, inv_b, false);
            let err = val.length - track_length_mm;
            if err.abs() <= track_length_mm * 2e-15 {
                break;
            }
            if err > 0.0 {
                upper = inv_b;
            } else {
                lower = inv_b;
            }
            let mut next = inv_b - err / val.derivative;
            if !next.is_finite() || next <= lower || next >= upper {
                next = 0.5 * (lower + upper);
            }
            if next == inv_b {
                break;
            }
            inv_b = next;
        }
        let b = 1.0 / inv_b;
        if !b.is_finite() || b <= 0.0 {
            return Err(DiscError::InvalidGeometry(
                "Pitch coefficients cannot be resolved at this track length".into(),
            ));
        }
        geom.radial_growth_per_radian_mm = b;

        let mut segments = Vec::new();
        geom.build_segments(inner_radius_mm, outer_radius_mm, inv_b, &mut segments, 0);
        let mut arc = 0.0;
        let mut angle = 0.0;
        let mut arc_err = 0.0;
        let mut angle_err = 0.0;
        for seg in &mut segments {
            seg.arc_start = arc;
            seg.angle_start = angle;
            add_compensated(&mut arc, &mut arc_err, seg.arc_delta);
            add_compensated(&mut angle, &mut angle_err, seg.angle_delta);
        }
        geom.length_scale = track_length_mm / arc;
        geom.total_angle_radians = angle;
        geom.segments = segments;

        Ok(geom)
    }

    #[inline]
    fn shape(&self, r: f64) -> f64 {
        let x = ((r - self.inner_radius_mm) / self.range).clamp(0.0, 1.0);
        1.0 + x * (self.linear + x * (self.quadratic + x * self.cubic))
    }

    fn integrate(&self, r0: f64, r1: f64, inv_b: f64, thin: bool) -> IntegralVal {
        let mid = 0.5 * (r0 + r1);
        let half = 0.5 * (r1 - r0);
        let mut len = 0.0;
        let mut ang = 0.0;
        let mut dlen = 0.0;
        for (&node, &w) in GL_NODES.iter().zip(GL_WEIGHTS.iter()) {
            let offset = half * node;
            for r in [mid - offset, mid + offset] {
                let q = self.shape(r);
                let g_inv = inv_b / q;
                let a = r * g_inv;
                if thin {
                    len += w * a;
                    ang += w * g_inv;
                    dlen += w * (r / q);
                } else {
                    let root = (a * a + 1.0).sqrt();
                    len += w * root;
                    ang += w * g_inv;
                    dlen += w * (a / root) * (r / q);
                }
            }
        }
        IntegralVal {
            length: len * half,
            angle: ang * half,
            derivative: dlen * half,
        }
    }

    fn integrate_adaptive(&self, r0: f64, r1: f64, inv_b: f64, thin: bool) -> IntegralVal {
        self.integrate_adaptive_impl(r0, r1, inv_b, thin, 0)
    }

    fn integrate_adaptive_impl(
        &self,
        r0: f64,
        r1: f64,
        inv_b: f64,
        thin: bool,
        depth: u32,
    ) -> IntegralVal {
        let whole = self.integrate(r0, r1, inv_b, thin);
        let mid = 0.5 * (r0 + r1);
        if depth >= MAX_SUBDIVISION_DEPTH || mid == r0 || mid == r1 {
            return whole;
        }
        let left = self.integrate(r0, mid, inv_b, thin);
        let right = self.integrate(mid, r1, inv_b, thin);
        let split_len = left.length + right.length;
        let split_ang = left.angle + right.angle;
        if (split_len - whole.length).abs() <= split_len.abs() * 8e-15
            && (split_ang - whole.angle).abs() <= split_ang.abs() * 8e-15
        {
            return IntegralVal {
                length: split_len,
                angle: split_ang,
                derivative: left.derivative + right.derivative,
            };
        }
        let l_sub = self.integrate_adaptive_impl(r0, mid, inv_b, thin, depth + 1);
        let r_sub = self.integrate_adaptive_impl(mid, r1, inv_b, thin, depth + 1);
        IntegralVal {
            length: l_sub.length + r_sub.length,
            angle: l_sub.angle + r_sub.angle,
            derivative: l_sub.derivative + r_sub.derivative,
        }
    }

    fn build_segments(
        &self,
        r0: f64,
        r1: f64,
        inv_b: f64,
        out: &mut Vec<Segment>,
        depth: u32,
    ) {
        let width = r1 - r0;
        let mid = r0 + 0.5 * width;
        let whole = self.integrate(r0, r1, inv_b, false);
        let left = self.integrate(r0, mid, inv_b, false);
        let right = self.integrate(mid, r1, inv_b, false);
        let split_len = left.length + right.length;
        let split_ang = left.angle + right.angle;
        let g0 = inv_b / self.shape(r0);
        let g1 = inv_b / self.shape(r1);
        let s0 = ((r0 * g0).powi(2) + 1.0).sqrt();
        let s1 = ((r1 * g1).powi(2) + 1.0).sqrt();

        // Validate Hermite interpolation at quarter points as well as midpoint
        // (odd cubic-pitch error can vanish at the midpoint).
        let length_tol = ANGLE_HERMITE_TOL * self.inner_radius_mm;
        let mut accepted = (split_ang - whole.angle).abs() < ANGLE_HERMITE_TOL / 16.0
            && (split_len - whole.length).abs() < length_tol / 16.0;
        for i in 1..=3 {
            if !accepted {
                break;
            }
            let t = (i as f64) * 0.25;
            let actual = if i == 2 {
                left
            } else {
                self.integrate(r0, r0 + width * t, inv_b, false)
            };
            let h_ang = hermite(t, split_ang, width * g0, width * g1);
            let h_len = hermite(t, split_len, width * s0, width * s1);
            accepted = (h_ang - actual.angle).abs() < ANGLE_HERMITE_TOL
                && (h_len - actual.length).abs() < length_tol;
        }

        if accepted || depth >= MAX_SUBDIVISION_DEPTH || mid == r0 || mid == r1 {
            out.push(Segment {
                radius_start: r0,
                width,
                arc_start: 0.0,
                arc_delta: split_len,
                arc_deriv_start: s0,
                arc_deriv_end: s1,
                angle_start: 0.0,
                angle_delta: split_ang,
                angle_deriv_start: g0,
                angle_deriv_end: g1,
            });
        } else {
            self.build_segments(r0, mid, inv_b, out, depth + 1);
            self.build_segments(mid, r1, inv_b, out, depth + 1);
        }
    }

    fn find_segment_by_arc(&self, unscaled_arc: f64) -> usize {
        let mut lo = 0usize;
        let mut hi = self.segments.len();
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if self.segments[mid].arc_start <= unscaled_arc {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    fn find_segment_by_radius(&self, radius: f64) -> usize {
        let mut lo = 0usize;
        let mut hi = self.segments.len();
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if self.segments[mid].radius_start <= radius {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    #[inline]
    pub fn at_arc_length(&self, arc_length_mm: f64) -> (f64, f64) {
        if arc_length_mm <= 0.0 {
            return (self.inner_radius_mm, 0.0);
        }
        if arc_length_mm >= self.track_length_mm {
            return (self.outer_radius_mm, self.total_angle_radians);
        }
        if self.is_constant_pitch {
            let b = self.radial_growth_per_radian_mm;
            let r_init = (self.const_r_i2 + self.const_two_b * arc_length_mm)
                .sqrt()
                .clamp(self.inner_radius_mm, self.outer_radius_mm);
            let root = (r_init * r_init + self.const_b2).sqrt();
            let prim = 0.5 * (r_init * root + self.const_b2 * (r_init / b).asinh());
            let err = (prim - self.const_inner_prim) / b - arc_length_mm;
            let deriv = root / b;
            let r = (r_init - err / deriv).clamp(self.inner_radius_mm, self.outer_radius_mm);
            return (r, (r - self.inner_radius_mm) / b);
        }

        let unscaled = arc_length_mm / self.length_scale;
        let seg = &self.segments[self.find_segment_by_arc(unscaled)];
        let t = invert_hermite(
            unscaled - seg.arc_start,
            seg.arc_delta,
            seg.width * seg.arc_deriv_start,
            seg.width * seg.arc_deriv_end,
        );
        let r = seg.radius_start + seg.width * t;
        let ang = seg.angle_start
            + hermite(
                t,
                seg.angle_delta,
                seg.width * seg.angle_deriv_start,
                seg.width * seg.angle_deriv_end,
            );
        (r, ang)
    }

    pub fn angle_at_radius(&self, radius: f64) -> f64 {
        let r = radius.clamp(self.inner_radius_mm, self.outer_radius_mm);
        if self.is_constant_pitch {
            return (r - self.inner_radius_mm) / self.radial_growth_per_radian_mm;
        }
        let seg = &self.segments[self.find_segment_by_radius(r)];
        let t = (r - seg.radius_start) / seg.width;
        seg.angle_start
            + hermite(
                t,
                seg.angle_delta,
                seg.width * seg.angle_deriv_start,
                seg.width * seg.angle_deriv_end,
            )
    }

    pub fn arc_length_at_radius(&self, radius: f64) -> f64 {
        let r = radius.clamp(self.inner_radius_mm, self.outer_radius_mm);
        if self.is_constant_pitch {
            return constant_arc(self.inner_radius_mm, r, self.radial_growth_per_radian_mm);
        }
        if r >= self.outer_radius_mm {
            return self.track_length_mm;
        }
        let seg = &self.segments[self.find_segment_by_radius(r)];
        let t = (r - seg.radius_start) / seg.width;
        self.length_scale
            * (seg.arc_start
                + hermite(
                    t,
                    seg.arc_delta,
                    seg.width * seg.arc_deriv_start,
                    seg.width * seg.arc_deriv_end,
                ))
    }

    pub fn track_pitch_um(&self) -> f64 {
        2.0 * PI * self.radial_growth_per_radian_mm * 1000.0
    }

    pub fn total_turns(&self) -> f64 {
        self.total_angle_radians / (2.0 * PI)
    }

    #[inline]
    fn shape_ext(&self, r: f64) -> Option<f64> {
        let x = (r - self.inner_radius_mm) / self.range;
        let q = 1.0 + x * (self.linear + x * (self.quadratic + x * self.cubic));
        if q.is_finite() && q > 1e-4 { Some(q) } else { None }
    }

    pub fn angle_at_radius_ext(&self, r: f64) -> Option<f64> {
        if !r.is_finite() || r <= 0.0 {
            return None;
        }
        if self.is_constant_pitch {
            return Some((r - self.inner_radius_mm) / self.radial_growth_per_radian_mm);
        }
        if r >= self.inner_radius_mm && r <= self.outer_radius_mm {
            return Some(self.angle_at_radius(r));
        }
        let inv_b = 1.0 / self.radial_growth_per_radian_mm;
        if r < self.inner_radius_mm {
            self.shape_ext(r)?;
            let val = self.integrate_ext(r, self.inner_radius_mm, inv_b)?;
            Some(-val.angle)
        } else {
            self.shape_ext(r)?;
            let val = self.integrate_ext(self.outer_radius_mm, r, inv_b)?;
            Some(self.total_angle_radians + val.angle)
        }
    }

    pub fn progress_at_radius_ext(&self, r: f64) -> Option<f64> {
        if !r.is_finite() || r <= 0.0 {
            return None;
        }
        if self.is_constant_pitch {
            return Some(
                constant_arc(self.inner_radius_mm, r, self.radial_growth_per_radian_mm)
                    / self.track_length_mm,
            );
        }
        if r >= self.inner_radius_mm && r <= self.outer_radius_mm {
            return Some(self.arc_length_at_radius(r) / self.track_length_mm);
        }
        let inv_b = 1.0 / self.radial_growth_per_radian_mm;
        if r < self.inner_radius_mm {
            self.shape_ext(r)?;
            let val = self.integrate_ext(r, self.inner_radius_mm, inv_b)?;
            Some((-val.length * self.length_scale) / self.track_length_mm)
        } else {
            self.shape_ext(r)?;
            let val = self.integrate_ext(self.outer_radius_mm, r, inv_b)?;
            Some((self.track_length_mm + val.length * self.length_scale) / self.track_length_mm)
        }
    }

    pub fn at_progress_ext(&self, progress: f64) -> Option<(f64, f64)> {
        if !progress.is_finite() {
            return None;
        }
        let arc_mm = progress * self.track_length_mm;
        if progress >= 0.0 && progress <= 1.0 {
            return Some(self.at_arc_length(arc_mm));
        }
        if self.is_constant_pitch {
            let b = self.radial_growth_per_radian_mm;
            let rad2 = (self.const_r_i2 + self.const_two_b * arc_mm).max(0.25);
            let mut r = rad2.sqrt();
            for _ in 0..8 {
                let root = (r * r + self.const_b2).sqrt();
                let prim = 0.5 * (r * root + self.const_b2 * (r / b).asinh());
                let err = (prim - self.const_inner_prim) / b - arc_mm;
                let deriv = root / b;
                r = (r - err / deriv).max(0.1);
            }
            return Some((r, (r - self.inner_radius_mm) / b));
        }
        // Bisect/secant using progress_at_radius_ext near boundaries
        let mut r = if progress < 0.0 {
            self.inner_radius_mm + arc_mm / (self.inner_radius_mm / self.radial_growth_per_radian_mm)
        } else {
            self.outer_radius_mm
                + (arc_mm - self.track_length_mm)
                    / (self.outer_radius_mm / self.radial_growth_per_radian_mm)
        }
        .max(0.5);
        for _ in 0..8 {
            let p_cur = self.progress_at_radius_ext(r)?;
            let dp_dr = (self.progress_at_radius_ext(r + 1e-4)? - p_cur) / 1e-4;
            if dp_dr.abs() < 1e-12 {
                break;
            }
            r = (r - (p_cur - progress) / dp_dr).max(0.5);
        }
        let ang = self.angle_at_radius_ext(r)?;
        Some((r, ang))
    }

    fn integrate_ext(&self, r0: f64, r1: f64, inv_b: f64) -> Option<IntegralVal> {
        let mid = 0.5 * (r0 + r1);
        let half = 0.5 * (r1 - r0);
        let mut len = 0.0;
        let mut ang = 0.0;
        for (&node, &w) in GL_NODES.iter().zip(GL_WEIGHTS.iter()) {
            let offset = half * node;
            for r in [mid - offset, mid + offset] {
                let q = self.shape_ext(r)?;
                let g_inv = inv_b / q;
                let a = r * g_inv;
                len += w * (a * a + 1.0).sqrt();
                ang += w * g_inv;
            }
        }
        Some(IntegralVal {
            length: len * half,
            angle: ang * half,
            derivative: 0.0,
        })
    }
}

/// Unified geometry across CD, DVD and Blu-ray.
#[derive(Debug, Clone)]
pub struct DiscGeometry {
    pub family: DiscFamily,
    pub inner_radius_mm: f64,
    pub outer_radius_mm: f64,
    pub track_length_mm: f64,
    pub start_angle_rad: f64,
    pub clockwise: bool,
    // Exact spiral for DVD, Blu-ray, and variable-pitch CD.
    // None only for constant-pitch CD (which uses area formula matching ECMA-130 DiscImageStudio.Cd).
    spiral: Option<ExactSpiralGeometry>,
    cd_r_i2: f64,
    cd_r2_span: f64,
    cd_b: f64,
}

impl DiscGeometry {
    pub fn new(params: &DiscParameters) -> Result<Self> {
        let track_length_mm = params.track_length_mm();
        let start_angle_rad = (params.start_angle_deg % 360.0) * (PI / 180.0);
        let use_area_cd = params.family == DiscFamily::Cd && !params.has_variable_pitch();

        let spiral = if use_area_cd {
            None
        } else {
            Some(ExactSpiralGeometry::new(
                params.inner_radius_mm,
                params.outer_radius_mm,
                track_length_mm,
                params.pitch_linear,
                params.pitch_quadratic,
                params.pitch_cubic,
            )?)
        };

        let r_i2 = params.inner_radius_mm * params.inner_radius_mm;
        let r2_span = params.outer_radius_mm * params.outer_radius_mm - r_i2;
        let cd_b = r2_span / (2.0 * track_length_mm);

        Ok(Self {
            family: params.family,
            inner_radius_mm: params.inner_radius_mm,
            outer_radius_mm: params.outer_radius_mm,
            track_length_mm,
            start_angle_rad,
            clockwise: params.clockwise,
            spiral,
            cd_r_i2: r_i2,
            cd_r2_span: r2_span,
            cd_b,
        })
    }

    pub fn track_pitch_um(&self) -> f64 {
        match &self.spiral {
            Some(s) => s.track_pitch_um(),
            None => 2.0 * PI * self.cd_b * 1000.0,
        }
    }

    pub fn total_turns(&self) -> f64 {
        match &self.spiral {
            Some(s) => s.total_turns(),
            None => ((self.outer_radius_mm - self.inner_radius_mm) / self.cd_b) / (2.0 * PI),
        }
    }

    #[inline]
    pub fn at_progress(&self, progress: f64) -> (f64, f64) {
        let p = progress.clamp(0.0, 1.0);
        match &self.spiral {
            Some(s) => s.at_arc_length(p * self.track_length_mm),
            None => {
                let r = (self.cd_r_i2 + p * self.cd_r2_span).sqrt();
                let theta = (r - self.inner_radius_mm) / self.cd_b;
                (r, theta)
            }
        }
    }

    #[inline]
    pub fn at_arc_length(&self, arc_mm: f64) -> (f64, f64) {
        match &self.spiral {
            Some(s) => s.at_arc_length(arc_mm),
            None => self.at_progress(arc_mm / self.track_length_mm),
        }
    }

    #[inline]
    pub fn polar_to_xy(&self, r: f64, theta: f64) -> (f64, f64) {
        // C# parity: one winding convention for every family. The DVD writer applies an
        // extra `-y_mm` flip (FastDispersionImageWriter `-yMm`), so `clockwise: true`
        // lands the pattern at +theta in y-down sample space; CD/BD sample without a
        // flip, so their default `clockwise: false` must also produce +theta here.
        let angle = if self.clockwise {
            self.start_angle_rad - theta
        } else {
            self.start_angle_rad + theta
        };
        (r * angle.cos(), r * angle.sin())
    }

    #[inline]
    pub fn dvd_channel_to_xy(&self, channel_bit: u64, channel_bit_nm: f64) -> (f64, f64) {
        let arc_mm = (channel_bit as f64) * channel_bit_nm * 1e-6;
        let (r, theta) = self.at_arc_length(arc_mm);
        self.polar_to_xy(r, theta)
    }

    #[inline]
    pub fn cd_byte_to_xy(&self, global_byte: u64, total_sectors: u32) -> (f64, f64) {
        let total_bytes = (total_sectors as f64) * (CD_SECTOR_BYTES as f64);
        let prog = (global_byte as f64) / total_bytes;
        let (r, theta) = self.at_progress(prog);
        self.polar_to_xy(r, theta)
    }

    #[inline]
    pub fn bd_sector_to_xy(&self, sector_pos: f64, total_sectors: u32) -> (f64, f64) {
        let prog = sector_pos / (total_sectors as f64);
        let (r, theta) = self.at_progress(prog);
        self.polar_to_xy(r, theta)
    }

    pub fn usable_outer_radius_mm(&self, params: &DiscParameters) -> f64 {
        if params.usable_sectors >= params.total_sectors {
            return params.outer_radius_mm;
        }
        let frac = (params.usable_sectors as f64) / (params.total_sectors as f64);
        self.at_progress(frac).0
    }

    pub fn progress_at_radius(&self, radius: f64) -> f64 {
        let r = radius.clamp(self.inner_radius_mm, self.outer_radius_mm);
        match &self.spiral {
            Some(s) => (s.arc_length_at_radius(r) / self.track_length_mm).clamp(0.0, 1.0),
            None => ((r * r - self.cd_r_i2) / self.cd_r2_span).clamp(0.0, 1.0),
        }
    }

    /// Positive-radius continuous extension for calibration curve solvers.
    pub fn progress_at_radius_ext(&self, r: f64) -> Option<f64> {
        if !r.is_finite() || r <= 0.0 {
            return None;
        }
        match &self.spiral {
            Some(s) => s.progress_at_radius_ext(r),
            None => Some((r * r - self.cd_r_i2) / self.cd_r2_span),
        }
    }

    pub fn at_progress_ext(&self, progress: f64) -> Option<(f64, f64)> {
        if !progress.is_finite() {
            return None;
        }
        match &self.spiral {
            Some(s) => s.at_progress_ext(progress),
            None => {
                let r2 = self.cd_r_i2 + progress * self.cd_r2_span;
                if !r2.is_finite() || r2 <= 0.0 {
                    return None;
                }
                let r = r2.sqrt();
                Some((r, (r - self.inner_radius_mm) / self.cd_b))
            }
        }
    }

    pub fn angle_at_radius_ext(&self, r: f64) -> Option<f64> {
        if !r.is_finite() || r <= 0.0 {
            return None;
        }
        match &self.spiral {
            Some(s) => s.angle_at_radius_ext(r),
            None => Some((r - self.inner_radius_mm) / self.cd_b),
        }
    }

    /// Spatial angle sign for track spiral progression (+1 or -1) in Y-down rectified disc space.
    /// Note: DVD applies `-y_mm` in `dvd.rs` (matching `FastDispersionImageWriter.cs`), so `clockwise: true`
    /// produces `+theta` in Y-down coordinates; CD and Blu-ray sample without a y-flip, so their
    /// default `clockwise: false` also produces `+theta`, matching the C# solver which uses one
    /// unsigned phase model (`actual.AngleAtRadius - source.Angle`) for every family.
    #[inline]
    pub fn spiral_angle_sign(&self) -> f64 {
        if self.family == DiscFamily::Dvd {
            if self.clockwise { 1.0 } else { -1.0 }
        } else if self.clockwise {
            -1.0
        } else {
            1.0
        }
    }

    pub fn dvd_total_channel_bits(total_sectors: u32) -> u64 {
        (total_sectors as u64) * DVD_CHANNEL_BITS_PER_SECTOR
    }

    pub fn bd_total_channel_bits(total_sectors: u32) -> u64 {
        ((total_sectors as u64) / (BD_SECTORS_PER_CLUSTER as u64))
            * BD_CHANNEL_BITS_PER_RECORDING_UNIT
    }
}
