use std::f64::consts::PI;
use disc_core::patterns::COARSE_BAND_EDGES;
use disc_core::preview::render_calibration_preview;
use disc_core::solver::{
    auto_detect_disc_contours, auto_trace_pattern_curves, fit_boundary_curves, fit_circle_pratt,
    fit_cubic_pitch_and_radii, fit_fine_cross_curves, predict_calibration_curves,
    rectify_disc_photo, solve_radii_from_coarse_bands, suggest_photo_contours, CalibrationSession,
    CurveTraceSegment, RadialProgressObservation,
};
use disc_core::{CalibrationPattern, DiscGeometry, DiscParameters};

#[test]
fn test_pratt_circle_fit_shifted_and_partial_arc() {
    // Large offset (x + 4000, y + 3000) and partial 120-degree arc
    let true_cx = 4123.5;
    let true_cy = 3456.25;
    let true_r = 250.0;
    let pts: Vec<(f64, f64)> = (0..12)
        .map(|i| {
            let ang = (i as f64) * (PI / 18.0);
            (true_cx + true_r * ang.cos(), true_cy + true_r * ang.sin())
        })
        .collect();

    let fit = fit_circle_pratt(&pts).unwrap();
    assert!((fit.cx - true_cx).abs() < 1e-5);
    assert!((fit.cy - true_cy).abs() < 1e-5);
    assert!((fit.r - true_r).abs() < 1e-5);
    assert!(fit.rms < 1e-6);
}

#[test]
fn test_photo_rectification_similarity_and_projective() {
    // Simulate a camera looking at a 120mm disc (R=60mm, hole=7.5mm) with translation & slight perspective
    let cx = 1000.0;
    let cy = 800.0;
    let px_per_mm = 10.0;

    let project_pt = |x_mm: f64, y_mm: f64| -> (f64, f64) {
        // Mild projective tilt
        let w = 1.0 + 0.0015 * x_mm - 0.0010 * y_mm;
        (cx + (x_mm * px_per_mm) / w, cy + (y_mm * px_per_mm) / w)
    };

    let outer_pts: Vec<(f64, f64)> = (0..16)
        .map(|i| {
            let a = (i as f64) * 2.0 * PI / 16.0;
            project_pt(60.0 * a.cos(), 60.0 * a.sin())
        })
        .collect();
    let hole_pts: Vec<(f64, f64)> = (0..12)
        .map(|i| {
            let a = (i as f64) * 2.0 * PI / 12.0;
            project_pt(7.5 * a.cos(), 7.5 * a.sin())
        })
        .collect();

    let rect = rectify_disc_photo(&outer_pts, &hole_pts, 60.0, 7.5).unwrap();
    // Check that mapped test points on outer rim land near R=60mm
    let (mx, my) = rect.source_to_disc_mm(outer_pts[0].0, outer_pts[0].1).unwrap();
    let mr = (mx * mx + my * my).sqrt();
    assert!((mr - 60.0).abs() < 0.5, "Expected ~60 mm, got {}", mr);
}

#[test]
fn test_coarse_band_radii_solver() {
    let true_in = 23.92f64;
    let true_out = 58.14f64;
    let radii: Vec<f64> = COARSE_BAND_EDGES
        .iter()
        .map(|&p| (true_in * true_in + p * (true_out * true_out - true_in * true_in)).sqrt())
        .collect();

    let base = DiscParameters::default_dvd();
    let edges: Vec<(usize, f64)> = radii.iter().enumerate().map(|(i, &rv)| (i, rv)).collect();
    let res = solve_radii_from_coarse_bands(&edges, &base).unwrap();
    assert!((res.inner_radius_mm - true_in).abs() < 1e-4);
    assert!((res.outer_radius_mm - true_out).abs() < 1e-4);
    assert!((res.updated_params.inner_radius_mm - true_in).abs() < 1e-4);
    assert!(res.rms_error_mm < 1e-5);
}

#[test]
fn test_cubic_pitch_and_radii_fitter_actually_updates_params() {
    // True calibrated disc parameters
    let mut true_params = DiscParameters::default_dvd();
    true_params.inner_radius_mm = 23.95;
    true_params.outer_radius_mm = 58.08;
    true_params.pitch_linear = -3.5e-5;
    true_params.pitch_quadratic = 5.0e-5;
    true_params.pitch_cubic = -3.0e-5;
    let true_geom = DiscGeometry::new(&true_params).unwrap();

    let observations: Vec<RadialProgressObservation> = (1..=12)
        .map(|i| {
            let p = (i as f64) / 13.0;
            let (r, _) = true_geom.at_progress(p);
            RadialProgressObservation {
                expected_progress: p,
                measured_radius_mm: r,
                weight: 1.0,
            }
        })
        .collect();

    // Start from uncalibrated nominal parameters
    let nominal = DiscParameters::default_dvd();
    let fit = fit_cubic_pitch_and_radii(&observations, &nominal, true).unwrap();

    assert!(
        (fit.updated_params.inner_radius_mm - true_params.inner_radius_mm).abs() < 0.01,
        "Expected R_in ~ {}, got {}",
        true_params.inner_radius_mm,
        fit.updated_params.inner_radius_mm
    );
    assert!(
        (fit.updated_params.outer_radius_mm - true_params.outer_radius_mm).abs() < 0.01,
        "Expected R_out ~ {}, got {}",
        true_params.outer_radius_mm,
        fit.updated_params.outer_radius_mm
    );
    assert!(fit.rms_error_mm < 0.005);
}

#[test]
fn test_calibration_session_persistence() {
    let dir = std::env::temp_dir().join(format!("dis_test_sess_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sess.json");
    let mut sess = CalibrationSession::default();
    sess.outer_points.push((100.0, 200.0));
    sess.notes = "Тестовая калибровка".into();
    sess.save(&path).unwrap();

    let loaded = CalibrationSession::load(&path).unwrap();
    assert_eq!(loaded.outer_points, vec![(100.0, 200.0)]);
    assert_eq!(loaded.notes, "Тестовая калибровка");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_boundary_curve_fitter_and_fine_cross_curve_fitter() {
    let gen_p = DiscParameters::default_dvd();
    let mut true_p = gen_p.clone();
    true_p.inner_radius_mm = 23.98;
    true_p.outer_radius_mm = 58.02;

    // 1. Boundary curve roundtrip across 2 opposite sinusoidal S-curves rotated by +0.35 rad
    // (points spaced ~0.31 mm so angular unwrapping respects Nyquist < PI rad/step on DVD spiral)
    let rot_true = 0.35;
    let curves_b =
        predict_calibration_curves(&gen_p, &true_p, CalibrationPattern::Boundary, rot_true);
    assert_eq!(curves_b.len(), 2);
    let segs_b: Vec<CurveTraceSegment> = curves_b
        .iter()
        .enumerate()
        .map(|(i, pts)| CurveTraceSegment {
            id: i,
            points_mm: pts.clone(),
        })
        .collect();
    let res_b = fit_boundary_curves(&segs_b, &gen_p, 0.02).unwrap();
    let expected_points: usize = segs_b.iter().map(|seg| seg.points_mm.len()).sum();
    assert_eq!(res_b.point_errors.len(), expected_points);
    for error in &res_b.point_errors {
        let segment = segs_b
            .iter()
            .find(|seg| seg.id == error.segment_id)
            .expect("point error must retain its source segment ID");
        assert!(
            segment.points_mm.contains(&(error.x_mm, error.y_mm)),
            "point error must retain exact source coordinates"
        );
    }
    let worst_point = res_b
        .point_errors
        .iter()
        .map(|point| point.error_mm)
        .fold(0.0_f64, f64::max);
    assert!((worst_point - res_b.max_error_mm).abs() < 1e-12);
    assert!(
        (res_b.updated_params.inner_radius_mm - true_p.inner_radius_mm).abs() < 0.01,
        "Boundary R_in got {} vs {}",
        res_b.updated_params.inner_radius_mm,
        true_p.inner_radius_mm
    );
    assert!(
        (res_b.updated_params.outer_radius_mm - true_p.outer_radius_mm).abs() < 0.01,
        "Boundary R_out got {} vs {}",
        res_b.updated_params.outer_radius_mm,
        true_p.outer_radius_mm
    );
    assert!(res_b.rms_error_mm < 0.02);

    // 2. Fine 4-arm cross curve roundtrip with cubic pitch deflection
    let mut fine_true = true_p.clone();
    fine_true.inner_radius_mm = 23.94;
    fine_true.outer_radius_mm = 58.07;
    fine_true.pitch_linear = 2.0e-4;
    let fine_rot = -0.42;
    let curves_f =
        predict_calibration_curves(&gen_p, &fine_true, CalibrationPattern::Fine, fine_rot);
    assert_eq!(curves_f.len(), 4);
    let arms_f: Vec<CurveTraceSegment> = curves_f
        .iter()
        .enumerate()
        .map(|(i, pts)| CurveTraceSegment {
            id: i,
            points_mm: pts.clone(),
        })
        .collect();
    let res_f = fit_fine_cross_curves(&arms_f, &gen_p, 0.15, true).unwrap();
    assert!(res_f.rms_error_mm < 0.02, "Fine RMS {}", res_f.rms_error_mm);
    assert_eq!(res_f.predicted_curves.len(), 4);
}

#[test]
fn test_photo_rectification_rgba_and_suggested_contours() {
    let (outer, hole) = suggest_photo_contours(400, 400, 6);
    assert_eq!(outer.len(), 6);
    assert_eq!(hole.len(), 6);

    let rect = rectify_disc_photo(&outer, &hole, 60.0, 7.5).unwrap();
    let img = vec![180u8; 400 * 400 * 4];
    let warped = rect.rectify_rgba(&img, 400, 400, 62.0, 128).unwrap();
    assert_eq!(warped.len(), 128 * 128 * 4);
    // Center disc pixel should have opaque alpha=255
    let mid_alpha = warped[(64 * 128 + 64) * 4 + 3];
    assert_eq!(mid_alpha, 255);
}

#[test]
fn test_fine_flexible_arbitrary_curve_fragments() {
    let gen_p = DiscParameters::default_dvd();
    let mut true_p = gen_p.clone();
    true_p.inner_radius_mm = 23.95;
    true_p.outer_radius_mm = 58.05;
    true_p.pitch_linear = 1.8e-4;

    let curves = predict_calibration_curves(&gen_p, &true_p, CalibrationPattern::Fine, 0.28);
    // Split and reorder into 6 partial non-standard curve segments (not ordered 0..3!).
    // Predicted curves are adaptively sampled, so fragments are cut by radius windows
    // (equivalent to the original uniform-index slices) and thinned for speed.
    let frag = |c: &[(f64, f64)], lo: f64, hi: f64| -> Vec<(f64, f64)> {
        c.iter()
            .copied()
            .filter(|&(x, y)| {
                let r = x.hypot(y);
                r >= lo && r <= hi
            })
            .step_by(4)
            .collect()
    };
    let partial_segs = vec![
        CurveTraceSegment { id: 10, points_mm: frag(&curves[2], 24.4, 27.2) },
        CurveTraceSegment { id: 11, points_mm: frag(&curves[2], 28.2, 31.5) },
        CurveTraceSegment { id: 22, points_mm: frag(&curves[0], 24.9, 30.6) },
        CurveTraceSegment { id: 35, points_mm: frag(&curves[3], 25.4, 30.1) },
        CurveTraceSegment { id: 44, points_mm: frag(&curves[1], 25.9, 32.0) },
        CurveTraceSegment { id: 50, points_mm: frag(&curves[0], 31.1, 34.8) },
    ];
    let res = fit_fine_cross_curves(&partial_segs, &gen_p, 0.25, true).unwrap();
    assert!(
        res.rms_error_mm < 0.03,
        "Flexible Fine fragments RMS too high: {}",
        res.rms_error_mm
    );
}

#[test]
fn test_cv_auto_calibration_synthetic_distorted_disc() {
    // 1. Synthesize a real calibration target on disc, embed with rotation + projective tilt + mild noise
    let gen_p = DiscParameters::default_dvd();
    let target_dim = 360usize;
    let boundary_src =
        render_calibration_preview(CalibrationPattern::Boundary, &gen_p, target_dim, false).unwrap();

    let cam_w = 480usize;
    let cam_h = 440usize;
    let mut cam_rgba = vec![0u8; cam_w * cam_h * 4];
    for y in 0..cam_h {
        for x in 0..cam_w {
            let p = (y * cam_w + x) * 4;
            cam_rgba[p] = 24;
            cam_rgba[p + 1] = 26;
            cam_rgba[p + 2] = 30;
            cam_rgba[p + 3] = 255;
        }
    }

    // Forward-inverse warp synthetic tilted camera photo of rotated disc (120mm outer, 7.5mm hole)
    let cx = 246.0f64;
    let cy = 224.0f64;
    let scale = 2.85f64; // px/mm
    let rot = 0.28f64;
    let (cr, sr) = (rot.cos(), rot.sin());
    for y in 0..cam_h {
        for x in 0..cam_w {
            let dx = (x as f64 - cx) / scale;
            let dy = (y as f64 - cy) / scale;
            // mild perspective inverse approx
            let w_tilt = 1.0 + 0.0012 * dx - 0.0008 * dy;
            let xd = dx * w_tilt;
            let yd = dy * w_tilt;
            let r_mm = (xd * xd + yd * yd).sqrt();
            if r_mm <= 60.0 && r_mm >= 7.5 {
                let rx = xd * cr - yd * sr;
                let ry = xd * sr + yd * cr;
                let sx = ((target_dim as f64 * 0.5) + rx * ((target_dim as f64 * 0.5) / 60.0))
                    .round() as isize;
                let sy = ((target_dim as f64 * 0.5) + ry * ((target_dim as f64 * 0.5) / 60.0))
                    .round() as isize;
                if sx >= 0 && sy >= 0 && (sx as usize) < target_dim && (sy as usize) < target_dim {
                    let sidx = (sy as usize * target_dim + sx as usize) * 4;
                    let didx = (y * cam_w + x) * 4;
                    // Realistic polycarbonate disc sheen: dark written track still visibly brighter than dark background
                    let noise = (((x * 17 + y * 31) % 13) as i16 - 6) * 2;
                    for c in 0..3 {
                        let base = 95 + (boundary_src[sidx + c] as i16) / 2;
                        let v = (base + noise).clamp(75, 240) as u8;
                        cam_rgba[didx + c] = v;
                    }
                } else {
                    let didx = (y * cam_w + x) * 4;
                    cam_rgba[didx] = 200;
                    cam_rgba[didx + 1] = 200;
                    cam_rgba[didx + 2] = 205;
                }
            }
        }
    }

    // 2. Run CV outer/hole contour detector
    let (outer_det, hole_det) =
        auto_detect_disc_contours(&cam_rgba, cam_w, cam_h, 60.0, 7.5).unwrap();
    assert_eq!(outer_det.len(), 8);
    assert_eq!(hole_det.len(), 6);

    let out_fit = fit_circle_pratt(&outer_det).unwrap();
    let hole_fit = fit_circle_pratt(&hole_det).unwrap();
    // Under projective tilt the apparent outer circle shifts from pinhole center (246, 224)
    // while the smaller hole stays near pinhole center — rectify_disc_photo restores true mm frame!
    assert!((hole_fit.cx - cx).abs() < 4.5, "hole cx={} vs {}", hole_fit.cx, cx);
    assert!((hole_fit.cy - cy).abs() < 4.5, "hole cy={} vs {}", hole_fit.cy, cy);
    assert!(out_fit.rms < 3.0, "outer circle RMS={}", out_fit.rms);
    assert!(
        (out_fit.r - 60.0 * scale).abs() < 12.0,
        "r={} vs {}",
        out_fit.r,
        60.0 * scale
    );

    // 3. Rectify & auto-trace Boundary S-curves -> fit radii
    let rect = rectify_disc_photo(&outer_det, &hole_det, 60.0, 7.5).unwrap();
    let rect_dim = 400usize;
    let rect_rgba = rect
        .rectify_rgba(&cam_rgba, cam_w, cam_h, 62.0, rect_dim)
        .unwrap();
    let traced =
        auto_trace_pattern_curves(&rect_rgba, rect_dim, 62.0, &gen_p, CalibrationPattern::Boundary)
            .unwrap();
    assert_eq!(traced.curve_segments.len(), 2);
    let fit = fit_boundary_curves(&traced.curve_segments, &gen_p, 0.02).unwrap();
    assert!(
        (fit.updated_params.inner_radius_mm - gen_p.inner_radius_mm).abs() < 0.8,
        "CV Boundary R_in={} vs {}",
        fit.updated_params.inner_radius_mm,
        gen_p.inner_radius_mm
    );

    // 4. Verify CV auto-trace also works cleanly on Coarse & Fine targets
    let coarse_src =
        render_calibration_preview(CalibrationPattern::Coarse, &gen_p, 400, false).unwrap();
    let coarse_trace =
        auto_trace_pattern_curves(&coarse_src, 400, 60.0, &gen_p, CalibrationPattern::Coarse)
            .unwrap();
    assert_eq!(coarse_trace.band_points_mm.len(), 6);

    let fine_src =
        render_calibration_preview(CalibrationPattern::Fine, &gen_p, 400, false).unwrap();
    let fine_trace =
        auto_trace_pattern_curves(&fine_src, 400, 60.0, &gen_p, CalibrationPattern::Fine).unwrap();
    assert_eq!(fine_trace.curve_segments.len(), 4);
    assert!(
        fine_trace.ring_radii_mm.len() >= 7,
        "Expected >= 7 Fine concentric rings detected, got {}",
        fine_trace.ring_radii_mm.len()
    );
    let fine_fit = disc_core::solver::fit_fine_curves_and_rings_with_prior(
        &fine_trace.curve_segments,
        &fine_trace.ring_radii_mm,
        &gen_p,
        None,
        0.35,
        true,
    )
    .unwrap();
    assert!(fine_fit.rms_error_mm < 0.25, "CV Fine RMS={}", fine_fit.rms_error_mm);

    // Inverted Fine target also traces & fits cleanly via pol_sign = -1.0
    let mut inv_p = gen_p.clone();
    inv_p.transform.invert_colors = true;
    let fine_inv_src =
        render_calibration_preview(CalibrationPattern::Fine, &inv_p, 400, false).unwrap();
    let fine_inv_trace =
        auto_trace_pattern_curves(&fine_inv_src, 400, 60.0, &inv_p, CalibrationPattern::Fine)
            .unwrap();
    assert_eq!(fine_inv_trace.curve_segments.len(), 4);
    assert!(fine_inv_trace.ring_radii_mm.len() >= 7);
}

#[test]
fn test_rotating_file_logger_writes_and_reads() {
    let dir = std::env::temp_dir().join(format!("dis_log_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let log_file = dir.join("test.log");
    let _ = disc_core::logging::init_logger("test-disc", Some(&log_file));
    disc_core::logging::log_info("solver", "hello calibration log");
    let lines = disc_core::logging::read_recent_logs(20);
    assert!(lines.iter().any(|l| l.contains("hello calibration log")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_coarse_boundary_fine_pipeline_with_prior() {
    use disc_core::solver::{fit_boundary_curves_with_prior, fit_fine_cross_curves_with_prior};
    use disc_core::DiscParameters;

    let gen_p = DiscParameters::default_dvd();
    let mut true_radii_p = gen_p.clone();
    true_radii_p.inner_radius_mm = 24.06;
    true_radii_p.outer_radius_mm = 57.95;

    // 1. Simulate Stage 1 Coarse prior near true_radii_p (noticeably shifted from gen_p)
    let mut prior_p = gen_p.clone();
    prior_p.inner_radius_mm = 24.04;
    prior_p.outer_radius_mm = 57.96;

    // 2. Synthesize Nyquist-dense Boundary S-curve points generated under `gen_p`, read on `true_radii_p`
    let rot_rad = 0.35_f64;
    let curves_b =
        predict_calibration_curves(&gen_p, &true_radii_p, CalibrationPattern::Boundary, rot_rad);
    let b_segs: Vec<CurveTraceSegment> = curves_b
        .iter()
        .enumerate()
        .map(|(i, pts)| CurveTraceSegment {
            id: i,
            points_mm: pts.clone(),
        })
        .collect();

    let b_fit = fit_boundary_curves_with_prior(&b_segs, &gen_p, Some(&prior_p), 0.02).unwrap();
    assert!(
        (b_fit.updated_params.inner_radius_mm - true_radii_p.inner_radius_mm).abs() < 0.02,
        "Boundary with prior failed to stay locked onto true_radii_p: got {} vs {}",
        b_fit.updated_params.inner_radius_mm,
        true_radii_p.inner_radius_mm
    );
    assert!(
        (b_fit.updated_params.outer_radius_mm - true_radii_p.outer_radius_mm).abs() < 0.02,
        "Boundary with prior R_out mismatch: got {} vs {}",
        b_fit.updated_params.outer_radius_mm,
        true_radii_p.outer_radius_mm
    );

    // 3. Synthesize Fine cross curve points with small pitch drift and refine with Boundary prior
    let mut fine_true_p = true_radii_p.clone();
    fine_true_p.pitch_linear = 1.6e-4;
    let curves_f =
        predict_calibration_curves(&gen_p, &fine_true_p, CalibrationPattern::Fine, rot_rad);
    let f_segs: Vec<CurveTraceSegment> = curves_f
        .iter()
        .enumerate()
        .map(|(i, pts)| CurveTraceSegment {
            id: i,
            points_mm: pts.clone(),
        })
        .collect();

    let f_fit = fit_fine_cross_curves_with_prior(
        &f_segs,
        &gen_p,
        Some(&b_fit.updated_params),
        0.25,
        true,
    )
    .unwrap();
    assert!(
        f_fit.rms_error_mm < 0.03,
        "Fine RMS with Boundary prior unexpectedly high: {}",
        f_fit.rms_error_mm
    );
    assert!(
        (f_fit.updated_params.inner_radius_mm - fine_true_p.inner_radius_mm).abs() < 0.04,
        "Fine R_in drifted: {} vs {}",
        f_fit.updated_params.inner_radius_mm,
        fine_true_p.inner_radius_mm
    );
}

#[test]
fn test_full_iso_calibration_roundtrip_coarse_anglesweep_boundary_fine() {
    use std::sync::atomic::AtomicBool;
    use disc_core::dvd::{generate_dvd_calibration_iso, render_dvd_iso_readback, GenerationOptions};
    use disc_core::solver::{
        fit_boundary_curves_with_prior, fit_fine_curves_and_rings_with_prior,
        read_coarse_angle_sweep,
    };
    use disc_core::DvdReadCompatibilityMode;

    let dir = std::env::temp_dir().join(format!("dis_e2e_calib_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cancel = AtomicBool::new(false);
    let opts = GenerationOptions {
        drop_page_cache: false,
        ..Default::default()
    };

    for cw in [true, false] {
        let mut gen_p = DiscParameters::default_dvd();
        gen_p.clockwise = cw;
        gen_p.dvd_read_compatibility = DvdReadCompatibilityMode::Off;
        gen_p.total_sectors = 16_384;
        gen_p.usable_sectors = 16_384;

        let mut true_p = gen_p.clone();
        true_p.inner_radius_mm = 23.84;
        true_p.outer_radius_mm = 58.16;

        // 1. Coarse ISO burned with nominal `gen_p` on physically shifted blank `true_p`
        let coarse_iso = dir.join(format!("coarse_{cw}.iso"));
        generate_dvd_calibration_iso(
            &coarse_iso,
            CalibrationPattern::Coarse,
            &gen_p,
            &opts,
            &cancel,
            |_| {},
        )
        .unwrap();

        let coarse_rb = render_dvd_iso_readback(&coarse_iso, Some(&true_p), 520, 64).unwrap();
        let traced_c = auto_trace_pattern_curves(
            &coarse_rb,
            520,
            60.0,
            &gen_p,
            CalibrationPattern::Coarse,
        )
        .unwrap();
        assert_eq!(traced_c.band_points_mm.len(), 6);
        let mut edge_radii: Vec<f64> = traced_c
            .band_points_mm
            .iter()
            .map(|(x, y)| x.hypot(*y))
            .collect();
        edge_radii.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let coarse_edges: Vec<(usize, f64)> =
            edge_radii.iter().enumerate().map(|(i, &rv)| (i, rv)).collect();
        let coarse_fit = solve_radii_from_coarse_bands(&coarse_edges, &gen_p).unwrap();
        assert!(
            (coarse_fit.inner_radius_mm - true_p.inner_radius_mm).abs() < 0.25,
            "Coarse cw={cw} R_in mismatch: got {} vs {}",
            coarse_fit.inner_radius_mm,
            true_p.inner_radius_mm
        );
        assert!(
            (coarse_fit.outer_radius_mm - true_p.outer_radius_mm).abs() < 0.25,
            "Coarse cw={cw} R_out mismatch: got {} vs {}",
            coarse_fit.outer_radius_mm,
            true_p.outer_radius_mm
        );

        // Verify AngleSweepReader on realistic full-capacity DVD target (`2_295_104` sectors)
        let mut sweep_params = DiscParameters::default_dvd();
        sweep_params.clockwise = cw;
        let sweep_preview =
            render_calibration_preview(CalibrationPattern::Coarse, &sweep_params, 1000, false)
                .unwrap();
        let nom_edges: Vec<f64> = COARSE_BAND_EDGES
            .iter()
            .map(|&q| {
                (sweep_params.inner_radius_mm.powi(2)
                    + q * (sweep_params.outer_radius_mm.powi(2)
                        - sweep_params.inner_radius_mm.powi(2)))
                .sqrt()
            })
            .collect();
        let sweep = read_coarse_angle_sweep(
            &sweep_preview,
            1000,
            60.0,
            &sweep_params,
            &nom_edges,
            None,
        )
        .unwrap();
        assert_eq!(sweep.station_count, 3);
        assert!(
            (sweep.inner_radius_mm - sweep_params.inner_radius_mm).abs() < 0.08,
            "AngleSweep cw={cw} R_in mismatch: got {} vs {}",
            sweep.inner_radius_mm,
            sweep_params.inner_radius_mm
        );
        assert!(
            (sweep.outer_radius_mm - sweep_params.outer_radius_mm).abs() < 0.08,
            "AngleSweep cw={cw} R_out mismatch: got {} vs {}",
            sweep.outer_radius_mm,
            sweep_params.outer_radius_mm
        );

        // 2. Apply Coarse (R_in, R_out) to `boundary_gen_p`, burn Boundary ISO, read back under `true_p`
        let mut boundary_gen_p = coarse_fit.updated_params.clone();
        // Nudge slightly so Boundary genuinely has phase deflection to solve inside ±0.05 mm
        boundary_gen_p.inner_radius_mm = true_p.inner_radius_mm + 0.015;
        boundary_gen_p.outer_radius_mm = true_p.outer_radius_mm - 0.015;

        let boundary_iso = dir.join(format!("boundary_{cw}.iso"));
        generate_dvd_calibration_iso(
            &boundary_iso,
            CalibrationPattern::Boundary,
            &boundary_gen_p,
            &opts,
            &cancel,
            |_| {},
        )
        .unwrap();
        let boundary_rb = render_dvd_iso_readback(&boundary_iso, Some(&true_p), 520, 64).unwrap();
        let traced_b = auto_trace_pattern_curves(
            &boundary_rb,
            520,
            60.0,
            &boundary_gen_p,
            CalibrationPattern::Boundary,
        )
        .unwrap();
        let b_fit = fit_boundary_curves_with_prior(
            &traced_b.curve_segments,
            &boundary_gen_p,
            Some(&boundary_gen_p),
            0.05,
        )
        .unwrap();
        assert!(
            (b_fit.updated_params.inner_radius_mm - true_p.inner_radius_mm).abs() < 0.04,
            "Boundary ISO cw={cw} R_in: got {} vs {}",
            b_fit.updated_params.inner_radius_mm,
            true_p.inner_radius_mm
        );
        assert!(
            (b_fit.updated_params.outer_radius_mm - true_p.outer_radius_mm).abs() < 0.04,
            "Boundary ISO cw={cw} R_out: got {} vs {}",
            b_fit.updated_params.outer_radius_mm,
            true_p.outer_radius_mm
        );

        // 3. Burn Fine ISO under Boundary-calibrated params, read back on variable-pitch disc
        // (16_384 sectors has 140x fewer turns than 4.7 GB DVD, so 0.015 produces ~1 mm visible bend)
        let mut true_fine_p = true_p.clone();
        true_fine_p.pitch_linear = 0.015;
        let fine_iso = dir.join(format!("fine_{cw}.iso"));
        generate_dvd_calibration_iso(
            &fine_iso,
            CalibrationPattern::Fine,
            &b_fit.updated_params,
            &opts,
            &cancel,
            |_| {},
        )
        .unwrap();
        let fine_rb = render_dvd_iso_readback(&fine_iso, Some(&true_fine_p), 520, 64).unwrap();
        let traced_f = auto_trace_pattern_curves(
            &fine_rb,
            520,
            60.0,
            &b_fit.updated_params,
            CalibrationPattern::Fine,
        )
        .unwrap();
        let f_fit = fit_fine_curves_and_rings_with_prior(
            &traced_f.curve_segments,
            &traced_f.ring_radii_mm,
            &b_fit.updated_params,
            Some(&b_fit.updated_params),
            0.10,
            true,
        )
        .unwrap();
        assert!(
            f_fit.rms_error_mm < 0.35,
            "Fine ISO cw={cw} RMS unexpectedly high: {}",
            f_fit.rms_error_mm
        );
        assert!(
            f_fit.updated_params.pitch_linear > 0.0,
            "Fine ISO cw={cw} failed to recover positive c1 sign: c1={}",
            f_fit.updated_params.pitch_linear
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_coarse_glare_sector_and_bluray_alignment_and_fine_cubic_guard() {
    use disc_core::patterns::coarse_band_progress_ranges;

    // 1. Coarse auto_trace picks non-zero clean sector when 0-deg sector is washed out by glare,
    // and reports normalized confidence > 0.5 (also works when inverted).
    let mut dvd = DiscParameters::default_dvd();
    for inverted in [false, true] {
        dvd.transform.invert_colors = inverted;
        let dim = 400usize;
        let mut rgba = render_calibration_preview(CalibrationPattern::Coarse, &dvd, dim, false).unwrap();
        let half = (dim as f64 - 1.0) * 0.5;
        // Overexpose/wash out [-25 deg .. +25 deg] around 0° with flat glare
        for y in 0..dim {
            for x in 0..dim {
                let xm = (x as f64) - half;
                let ym = (y as f64) - half;
                if xm > 0.0 && ym.atan2(xm).abs() < 25.0_f64.to_radians() {
                    let idx = (y * dim + x) * 4;
                    rgba[idx] = 240;
                    rgba[idx + 1] = 240;
                    rgba[idx + 2] = 240;
                }
            }
        }
        let traced = auto_trace_pattern_curves(&rgba, dim, 60.0, &dvd, CalibrationPattern::Coarse).unwrap();
        assert_eq!(traced.band_points_mm.len(), 6);
        assert!(traced.confidence > 0.5, "Expected confidence > 0.5, got {}", traced.confidence);
        let picked_ang = traced.band_points_mm[0].1.atan2(traced.band_points_mm[0].0).abs();
        assert!(picked_ang > 0.3, "Expected Coarse auto-trace to avoid glared 0-deg sector, got rad={picked_ang}");
    }

    // 2. BluRay Coarse band ranges align to cluster units of 32 sectors
    let bd = DiscParameters::default_bluray();
    let bd_ranges = coarse_band_progress_ranges(&bd);
    for (s, e) in bd_ranges {
        let s_sec = (s * (bd.total_sectors as f64)).round() as u64;
        let e_sec = (e * (bd.total_sectors as f64)).round() as u64;
        assert_eq!(s_sec % 32, 0);
        assert_eq!(e_sec % 32, 0);
    }

    // 3. Fine cubic fitter emits clear warning & stays at 2-DOF when < 12 radial levels are given
    let gen_p = DiscParameters::default_dvd();
    let sparse_arms = vec![CurveTraceSegment {
        id: 0,
        points_mm: (0..6).map(|i| (25.0 + (i as f64) * 5.0, 0.0)).collect(),
    }];
    let res = fit_fine_cross_curves(&sparse_arms, &gen_p, 0.15, true).unwrap();
    assert!(!res.warnings.is_empty(), "Expected warning when < 12 radial levels are provided with fit_cubic=true");
}

#[test]
fn test_fine_full_capacity_cubic_pitch_and_boundary_prior_preservation() {
    use disc_core::patterns::CalibrationSampler;
    use disc_core::solver::fit_fine_curves_and_rings_with_prior;

    // 1. Full 4.7 GB DVD (`2_295_104` sectors) where even tiny radius/pitch offsets wrap > 180 deg!
    let mut gen_p = DiscParameters::default_dvd();
    gen_p.inner_radius_mm = 24.0;
    gen_p.outer_radius_mm = 58.0;
    gen_p.total_sectors = 2_297_888;
    gen_p.usable_sectors = 2_297_888;

    let mut true_p = gen_p.clone();
    true_p.inner_radius_mm = 24.0012;
    true_p.outer_radius_mm = 57.9993;
    true_p.pitch_linear = 0.0002;
    true_p.pitch_quadratic = -0.00026;
    true_p.pitch_cubic = 0.00018;

    let curves = predict_calibration_curves(&gen_p, &true_p, CalibrationPattern::Fine, 0.47);
    // Use a single clearly visible arm (~60 points) just like CalibrationCubicPitchTests in original C#
    let single_arm = vec![CurveTraceSegment {
        id: 0,
        points_mm: curves[0].iter().step_by(6).copied().collect(),
    }];
    // Pass noisy/shifted CV ring radii alongside an accurate Boundary prior — Boundary prior must NOT be overwritten
    let noisy_rings = vec![25.1, 29.9, 33.1, 37.9, 41.2, 45.8];
    let res = fit_fine_curves_and_rings_with_prior(
        &single_arm,
        &noisy_rings,
        &gen_p,
        Some(&gen_p),
        0.05,
        true,
    )
    .unwrap();
    assert!(
        res.rms_error_mm < 0.02,
        "Full-capacity DVD Fine RMS unexpectedly high: {}",
        res.rms_error_mm
    );
    assert!(
        (res.updated_params.inner_radius_mm - true_p.inner_radius_mm).abs() < 0.02,
        "Full-capacity Fine R_in mismatch: {} vs {}",
        res.updated_params.inner_radius_mm,
        true_p.inner_radius_mm
    );
    assert!(
        (res.updated_params.outer_radius_mm - true_p.outer_radius_mm).abs() < 0.02,
        "Full-capacity Fine R_out mismatch: {} vs {}",
        res.updated_params.outer_radius_mm,
        true_p.outer_radius_mm
    );
    assert!(
        (res.updated_params.pitch_linear - true_p.pitch_linear).abs() < 2e-5,
        "Full-capacity Fine c1 mismatch: {} vs {}",
        res.updated_params.pitch_linear,
        true_p.pitch_linear
    );
    assert!(
        (res.updated_params.pitch_quadratic - true_p.pitch_quadratic).abs() < 3e-5,
        "Full-capacity Fine c2 mismatch: {} vs {}",
        res.updated_params.pitch_quadratic,
        true_p.pitch_quadratic
    );
    assert!(
        (res.updated_params.pitch_cubic - true_p.pitch_cubic).abs() < 3e-5,
        "Full-capacity Fine c3 mismatch: {} vs {}",
        res.updated_params.pitch_cubic,
        true_p.pitch_cubic
    );

    // 2. Verify sample_fine keeps exact 0/90/180/270 centerlines and wider inner stroke than outer
    let sampler = CalibrationSampler::new(CalibrationPattern::Fine, &gen_p).unwrap();
    assert!(sampler.sample_xy(0.0, 26.0));
    assert!(sampler.sample_xy(1.1, 26.0)); // wider near R_in stays dark
    assert!(!sampler.sample_xy(1.1, 56.0)); // narrower near R_out (0.85 mm half-width) is already light
    assert!(sampler.sample_xy(0.7, 56.0));
}

/// C#-parity winding convention pin: for EVERY family the writer must sample the pattern
/// at +theta_track in Y-down sample space (DVD reaches it via the extra `-y_mm` flip in
/// `generate_*`, CD/BD sample `*_to_xy` output directly). A mirrored family makes physical
/// Boundary/Fine calibration unsolvable while self-consistent synthetic tests stay green.
#[test]
fn test_writer_sample_space_winding_matches_csharp_for_all_families() {
    use disc_core::params::DVD_CHANNEL_BITS_PER_SECTOR;

    let normalize = |a: f64| a.sin().atan2(a.cos());

    // DVD: writer path is `dvd_channel_to_xy` followed by `y_mm = -y_raw` (dvd.rs).
    let dvd = DiscParameters::default_dvd();
    let geom = DiscGeometry::new(&dvd).unwrap();
    let total_ch = f64::from(dvd.total_sectors) * DVD_CHANNEL_BITS_PER_SECTOR as f64;
    for frac in [0.1, 0.5, 0.9] {
        let ch = (frac * total_ch) as u64;
        let (x, y_raw) = geom.dvd_channel_to_xy(ch, dvd.channel_bit_nm);
        let y = -y_raw;
        let arc_mm = (ch as f64) * dvd.channel_bit_nm * 1e-6;
        let (_, theta_track) = geom.at_arc_length(arc_mm);
        let err = normalize(y.atan2(x) - theta_track - geom.start_angle_rad);
        assert!(
            err.abs() < 1e-9,
            "DVD sample-space winding must be +theta (C# parity): frac={frac} err={err}"
        );
    }

    // CD: writer samples `cd_byte_to_xy` output directly (no y-flip), one byte -> one position.
    let cd = DiscParameters::default_cd();
    let geom = DiscGeometry::new(&cd).unwrap();
    let total_bytes = f64::from(cd.total_sectors) * disc_core::params::CD_SECTOR_BYTES as f64;
    for frac in [0.1, 0.5, 0.9] {
        let byte = (frac * total_bytes) as u64;
        let (x, y) = geom.cd_byte_to_xy(byte, cd.total_sectors);
        let (_, theta_track) = geom.at_progress(byte as f64 / total_bytes);
        let err = normalize(y.atan2(x) - theta_track - geom.start_angle_rad);
        assert!(
            err.abs() < 1e-9,
            "CD sample-space winding must be +theta (C# parity): frac={frac} err={err}"
        );
    }

    // Blu-ray: writer samples `bd_sector_to_xy` output directly (no y-flip).
    let bd = DiscParameters::default_bluray();
    let geom = DiscGeometry::new(&bd).unwrap();
    for frac in [0.1, 0.5, 0.9] {
        let sector_pos = frac * f64::from(bd.total_sectors);
        let (x, y) = geom.bd_sector_to_xy(sector_pos, bd.total_sectors);
        let (_, theta_track) = geom.at_progress(sector_pos / f64::from(bd.total_sectors));
        let err = normalize(y.atan2(x) - theta_track - geom.start_angle_rad);
        assert!(
            err.abs() < 1e-9,
            "BD sample-space winding must be +theta (C# parity): frac={frac} err={err}"
        );
    }
}

/// Solver phase convention pin against an INDEPENDENT physical photo model.
/// The synthetic observed points are built from the hard-coded C# formula
/// (`phase = +actual.AngleAtRadius - source.Angle + boundary profile`, arms at
/// -90deg/+90deg, Y-down) rather than through this crate's own sign helpers, so a
/// flipped family sign in `spiral_angle_sign`/`evaluate_curve_phase_at_radius`
/// fails here even though the self-consistent round-trips stay green.
#[test]
fn test_boundary_fit_recovers_radii_from_csharp_convention_photo_model() {
    use disc_core::patterns::boundary_phase_at_radius;
    use disc_core::solver::fit_boundary_curves_with_prior;

    let cases: Vec<DiscParameters> = vec![
        DiscParameters::default_dvd(),
        DiscParameters::default_cd(),
        DiscParameters::default_bluray(),
    ];
    for gen_p in cases {
        // Truth offsets stay inside the C#-default ±0.01 mm WavyBoundary search box.
        let mut true_p = gen_p.clone();
        true_p.inner_radius_mm = gen_p.inner_radius_mm + 0.006;
        true_p.outer_radius_mm = gen_p.outer_radius_mm - 0.0045;

        let gen_g = DiscGeometry::new(&gen_p).unwrap();
        let act_g = DiscGeometry::new(&true_p).unwrap();
        let rotation = 0.3_f64;
        let band = true_p.outer_radius_mm - true_p.inner_radius_mm;

        let mut segments = Vec::new();
        for (arm, arm_offset) in [(-std::f64::consts::FRAC_PI_2), (std::f64::consts::FRAC_PI_2)]
            .into_iter()
            .enumerate()
        {
            // Dense radial sampling: the actual-vs-generated phase drifts by several
            // rad/mm, and the fitter (like C#) rejects traces with near-half-turn gaps.
            let mut pts = Vec::with_capacity(160);
            for i in 0..160 {
                let r = true_p.inner_radius_mm + 0.5
                    + (band - 1.0) * (i as f64) / 159.0;
                let progress = act_g.progress_at_radius(r);
                let (src_r, src_ang) = gen_g.at_progress(progress);
                let actual_ang = act_g.angle_at_radius_ext(r).unwrap();
                // C# CalibrationCrossModel: unsigned phase plus the frozen source profile.
                let phase = (actual_ang - src_ang) + boundary_phase_at_radius(src_r, &gen_p);
                let theta_obs = arm_offset + rotation + phase;
                pts.push((r * theta_obs.cos(), r * theta_obs.sin()));
            }
            segments.push(CurveTraceSegment { id: arm, points_mm: pts });
        }

        let fit = fit_boundary_curves_with_prior(&segments, &gen_p, Some(&gen_p), 0.01)
            .unwrap_or_else(|e| panic!("{} boundary fit failed: {e}", gen_p.family.label()));
        assert!(
            fit.succeeded,
            "{} boundary fit must succeed on clean synthetic data: {:?}",
            gen_p.family.label(),
            fit.warnings
        );
        assert!(
            (fit.updated_params.inner_radius_mm - true_p.inner_radius_mm).abs() < 0.01,
            "{} R_in mismatch: {} vs {}",
            gen_p.family.label(),
            fit.updated_params.inner_radius_mm,
            true_p.inner_radius_mm
        );
        assert!(
            (fit.updated_params.outer_radius_mm - true_p.outer_radius_mm).abs() < 0.01,
            "{} R_out mismatch: {} vs {}",
            gen_p.family.label(),
            fit.updated_params.outer_radius_mm,
            true_p.outer_radius_mm
        );
        assert!(
            fit.rms_error_mm < 0.02,
            "{} RMS unexpectedly high: {}",
            gen_p.family.label(),
            fit.rms_error_mm
        );
    }
}

/// Adaptive prediction must stay smooth under the same strong shear that made the old
/// 360-point overlay visibly polygonal. This checks every emitted segment, not just totals.
#[test]
fn test_predicted_curves_adaptive_sampling_is_smooth_under_strong_shear() {
    use disc_core::solver::evaluate_curve_phase_at_radius;

    let gen_p = DiscParameters::default_dvd();
    let mut true_p = gen_p.clone();
    true_p.inner_radius_mm = 23.95;
    true_p.outer_radius_mm = 58.05;
    true_p.pitch_linear = 1.8e-4;
    let gen_g = DiscGeometry::new(&gen_p).unwrap();
    let act_g = DiscGeometry::new(&true_p).unwrap();

    for (pattern, arm_starts) in [
        (CalibrationPattern::Boundary, vec![-PI / 2.0, PI / 2.0]),
        (CalibrationPattern::Fine, vec![-PI / 2.0, 0.0, PI / 2.0, PI]),
    ] {
        let rotation = 0.28;
        let curves = predict_calibration_curves(&gen_p, &true_p, pattern, rotation);
        assert_eq!(curves.len(), arm_starts.len());
        for (curve, arm_start) in curves.iter().zip(arm_starts) {
            assert!(curve.len() > 360, "{pattern:?}: expected adaptive refinement");
            for pair in curve.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                let ra = a.0.hypot(a.1);
                let rb = b.0.hypot(b.1);
                assert!(rb > ra, "{pattern:?}: predicted radius must strictly increase");
                assert!(rb - ra <= 0.2 + 1e-9, "{pattern:?}: radial step {} mm", rb - ra);

                let theta = |r: f64| {
                    arm_start
                        + rotation
                        + evaluate_curve_phase_at_radius(&gen_g, &act_g, &gen_p, pattern, r)
                            .unwrap()
                };
                assert!(
                    (theta(rb) - theta(ra)).abs() <= PI / 36.0 + 1e-9,
                    "{pattern:?}: angular step exceeds 5 degrees"
                );

                let rm = (ra + rb) * 0.5;
                let th = theta(rm);
                let middle = (rm * th.cos(), rm * th.sin());
                let dx = b.0 - a.0;
                let dy = b.1 - a.1;
                let t = (((middle.0 - a.0) * dx + (middle.1 - a.1) * dy)
                    / (dx * dx + dy * dy).max(1e-30))
                    .clamp(0.0, 1.0);
                let chord_error = ((middle.0 - a.0 - t * dx).powi(2)
                    + (middle.1 - a.1 - t * dy).powi(2))
                .sqrt();
                assert!(
                    chord_error <= 0.01 + 1e-9,
                    "{pattern:?}: midpoint deviates {chord_error} mm from chord"
                );
            }
        }
    }
}
