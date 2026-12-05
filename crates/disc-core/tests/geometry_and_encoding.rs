use disc_core::cd::{
    build_cd_delay_table, map_cd_tone, CddaInterleaver, CD_FOUR_LEVEL_PALETTE,
    CD_TWO_LEVEL_PALETTE,
};
use disc_core::geometry::{validate_pitch_coefficients, DiscGeometry, ExactSpiralGeometry};
use disc_core::params::{
    CdByteOrder, DiscParameters, DvdReadCompatibilityMode, ToneProfile, CD_SECTOR_BYTES,
    DVD_SECTOR_BYTES,
};
use disc_core::scrambler::{
    apply_read_compatibility_sector, classify_q_byte, EcmaScrambler, DVD_BLACK_BYTE,
    DVD_BRIDGE_BYTE, DVD_WHITE_BYTE,
};
use disc_core::{builtin_presets, CalibrationPattern};

#[test]
fn test_exact_spiral_geometry_constant_and_cubic() {
    let std_dvd = DiscParameters::default_dvd();
    let geom = DiscGeometry::new(&std_dvd).expect("valid default DVD");
    let (r0, _) = geom.at_progress(0.0);
    let (r1, _) = geom.at_progress(1.0);
    assert!((r0 - 24.0).abs() < 1e-9);
    assert!((r1 - 58.0).abs() < 1e-9);
    assert!((geom.track_pitch_um() - 0.74).abs() < 0.02);

    // Real calibrated Verbatim DVD+RW MKM A02 with cubic pitch
    let p_mkm = builtin_presets()
        .into_iter()
        .find(|p| p.id == "verbatim-dvd-plus-rw-94520-95043")
        .unwrap()
        .apply_to(&std_dvd);
    let g_mkm = DiscGeometry::new(&p_mkm).expect("valid cubic MKM A02 geometry");
    let (r_start, a_start) = g_mkm.at_progress(0.0);
    let (r_mid, _) = g_mkm.at_progress(0.5);
    let (r_end, a_end) = g_mkm.at_progress(1.0);
    assert!((r_start - p_mkm.inner_radius_mm).abs() < 1e-6);
    assert!((r_end - p_mkm.outer_radius_mm).abs() < 1e-6);
    assert!(r_mid > r_start && r_mid < r_end);
    assert!(a_end > a_start);

    // Exact arc-length roundtrip via ExactSpiralGeometry
    let exact = ExactSpiralGeometry::new(
        p_mkm.inner_radius_mm,
        p_mkm.outer_radius_mm,
        p_mkm.track_length_mm(),
        p_mkm.pitch_linear,
        p_mkm.pitch_quadratic,
        p_mkm.pitch_cubic,
    )
    .unwrap();
    let mid_arc = exact.arc_length_at_radius(r_mid);
    let (r_rt, _) = exact.at_arc_length(mid_arc);
    assert!((r_rt - r_mid).abs() < 1e-5);
}

#[test]
fn test_pitch_validation_rejects_zero_crossings() {
    assert!(validate_pitch_coefficients(0.0, 0.0, 0.0).is_ok());
    // Becomes <= 0 at x = 1
    assert!(validate_pitch_coefficients(-1.2, 0.0, 0.0).is_err());
    // Positive at endpoints (1 at x=0, 1 at x=1), dips below 0 at x=0.5: 1 - 6x + 6x^2 = -0.5 at x=0.5
    assert!(validate_pitch_coefficients(-6.0, 6.0, 0.0).is_err());
}

#[test]
fn test_cd_and_bluray_geometries() {
    let cd = DiscParameters::default_cd();
    let g_cd = DiscGeometry::new(&cd).unwrap();
    assert!((g_cd.at_progress(0.0).0 - cd.inner_radius_mm).abs() < 1e-9);
    assert!((g_cd.at_progress(1.0).0 - cd.outer_radius_mm).abs() < 1e-9);

    let bd = DiscParameters::default_bluray();
    let g_bd = DiscGeometry::new(&bd).unwrap();
    let (r0, _) = g_bd.at_progress(0.0);
    let (r1, _) = g_bd.at_progress(1.0);
    assert!((r0 - 24.0).abs() < 1e-6);
    assert!((r1 - 58.0).abs() < 1e-6);
}

#[test]
fn test_scrambler_and_read_compatibility_ownership() {
    let scrambler = EcmaScrambler::new();
    let psn = 0x30010u32;
    let mask = scrambler.mask_for_psn(psn);

    // Fill sector with white bytes, half owned, half unowned
    let mut payload = [0u8; DVD_SECTOR_BYTES];
    let mut ownership = [0u8; DVD_SECTOR_BYTES];
    for i in 0..DVD_SECTOR_BYTES {
        payload[i] = scrambler.encode_byte(psn, i, i % 3 == 0);
        if i >= 1024 {
            ownership[i] = 1;
        }
    }
    let unowned_before = payload[..1024].to_vec();

    let changes = apply_read_compatibility_sector(
        &mut payload,
        mask,
        &ownership,
        16,
        DvdReadCompatibilityMode::WriteSafeLight,
    );
    assert!(changes > 0);
    // Unowned bytes must be untouched!
    assert_eq!(&payload[..1024], unowned_before.as_slice());

    // Owned bytes must still classify back to black (0) or white (255)
    for i in 1024..DVD_SECTOR_BYTES {
        let q = scrambler.decode_q_byte(psn, i, payload[i]);
        let lum = classify_q_byte(q, i, 16, DvdReadCompatibilityMode::WriteSafeLight);
        assert!(lum.is_some(), "Owned write-safe byte {} failed to classify: 0x{:02X}", i, q);
    }

    // Legacy periodic 9B mode
    let mut payload_p = [DVD_WHITE_BYTE ^ mask[0]; DVD_SECTOR_BYTES];
    for i in 0..DVD_SECTOR_BYTES {
        payload_p[i] = DVD_WHITE_BYTE ^ mask[i];
    }
    let own_all = [1u8; DVD_SECTOR_BYTES];
    let ch_p = apply_read_compatibility_sector(
        &mut payload_p,
        mask,
        &own_all,
        0,
        DvdReadCompatibilityMode::Periodic9B16,
    );
    assert_eq!(ch_p, DVD_SECTOR_BYTES / 16);
    assert_eq!(payload_p[0] ^ mask[0], DVD_BRIDGE_BYTE);
    assert_eq!(payload_p[1] ^ mask[1], DVD_WHITE_BYTE);
    assert_ne!(DVD_BLACK_BYTE, DVD_WHITE_BYTE);
}

#[test]
fn test_cd_interleaver_and_tone_mapping() {
    let table = build_cd_delay_table();
    assert!(table[0] < 0);

    let tone2 = ToneProfile::legacy_binary();
    assert_eq!(map_cd_tone(10, &tone2, 0), CD_TWO_LEVEL_PALETTE[0]);
    assert_eq!(map_cd_tone(240, &tone2, 0), CD_TWO_LEVEL_PALETTE[1]);

    let tone4 = ToneProfile {
        dither_strength: 0.0,
        levels: 4,
        brightness: 0.0,
        contrast: 1.0,
        srgb_linearization: false,
        algorithm: disc_core::DitherAlgorithm::Threshold,
    };
    assert_eq!(map_cd_tone(0, &tone4, 0), CD_FOUR_LEVEL_PALETTE[0]);
    assert_eq!(map_cd_tone(90, &tone4, 0), CD_FOUR_LEVEL_PALETTE[1]);
    assert_eq!(map_cd_tone(175, &tone4, 0), CD_FOUR_LEVEL_PALETTE[2]);
    assert_eq!(map_cd_tone(255, &tone4, 0), CD_FOUR_LEVEL_PALETTE[3]);

    // Little endian vs Big endian byte-order test on 1 sector
    let mut out_le = Vec::new();
    let mut out_be = Vec::new();
    let mut ilv_le = CddaInterleaver::new(CdByteOrder::LittleEndian);
    let mut ilv_be = CddaInterleaver::new(CdByteOrder::BigEndian);
    for i in 0..CD_SECTOR_BYTES {
        let b = if i % 2 == 0 { 0x0D } else { 0xAA };
        ilv_le.push_byte(b, &mut out_le).unwrap();
        ilv_be.push_byte(b, &mut out_be).unwrap();
    }
    assert_eq!(out_le.len(), CD_SECTOR_BYTES);
    assert_eq!(out_be.len(), CD_SECTOR_BYTES);
    for (c_le, c_be) in out_le.chunks_exact(2).zip(out_be.chunks_exact(2)) {
        assert_eq!(c_le[0], c_be[1]);
        assert_eq!(c_le[1], c_be[0]);
    }
}

#[test]
fn test_calibration_patterns_with_disc_geometry() {
    let p = DiscParameters::default_dvd();
    let g = DiscGeometry::new(&p).unwrap();
    let mid_r = 0.5 * (p.inner_radius_mm + p.outer_radius_mm);
    // Boundary symmetry across X axis
    let left = CalibrationPattern::Boundary.sample_with_geom(-mid_r, 0.0, &p, &g);
    let right = CalibrationPattern::Boundary.sample_with_geom(mid_r, 0.0, &p, &g);
    assert_ne!(left, right);

    // Fine pattern hits 0/90/180/270 deg crosshair axes (tapered ~1.7..2.7 mm wide) AND concentric rings every 4 mm
    assert!(p.clockwise, "DVD default must use clockwise: true matching original");
    assert!(CalibrationPattern::Fine.sample_with_geom(35.0, 0.0, &p, &g));
    assert!(CalibrationPattern::Fine.sample_with_geom(35.0, 0.55, &p, &g));
    assert!(!CalibrationPattern::Fine.sample_with_geom(35.0, 1.50, &p, &g));
    assert!(CalibrationPattern::Fine.sample_with_geom(0.0, -35.0, &p, &g));
    let a = 22.5f64.to_radians();
    // r=35.0 is between rings (33.5 and 37.5), so diagonal misses
    assert!(!CalibrationPattern::Fine.sample_with_geom(35.0 * a.cos(), 35.0 * a.sin(), &p, &g));
    // r=29.5 is on a concentric ring, so diagonal hits
    assert!(CalibrationPattern::Fine.sample_with_geom(29.5 * a.cos(), 29.5 * a.sin(), &p, &g));
    // Coarse pattern has solid 14% guard edges on both borders of every band (360-deg dark)
    // and gap zones outside bands stay light.
    let (r_guard_in, _) = g.at_progress(0.038);
    assert!(CalibrationPattern::Coarse.sample_with_geom(r_guard_in * a.cos(), r_guard_in * a.sin(), &p, &g));
    let a_gap = 11.25f64.to_radians();
    assert!(CalibrationPattern::Coarse.sample_with_geom(r_guard_in * a_gap.cos(), r_guard_in * a_gap.sin(), &p, &g));
    let (r_light_gap, _) = g.at_progress(0.24);
    assert!(!CalibrationPattern::Coarse.sample_with_geom(r_light_gap * a.cos(), r_light_gap * a.sin(), &p, &g));
}

#[test]
fn test_dvd_clockwise_and_y_orientation_non_symmetric_readback() {
    use std::sync::atomic::AtomicBool;
    use disc_core::dvd::{generate_dvd_image_iso, render_dvd_iso_readback, GenerationOptions};

    let dir = std::env::temp_dir().join(format!("dis_test_orient_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let iso_path = dir.join("orient.iso");

    // 64x64 RGBA where ONLY top-right quadrant (x >= 32, y < 32) is dark, rest is white
    let mut img = vec![255u8; 64 * 64 * 4];
    for y in 0..32 {
        for x in 32..64 {
            let idx = (y * 64 + x) * 4;
            img[idx] = 10;
            img[idx + 1] = 10;
            img[idx + 2] = 10;
        }
    }

    let mut params = DiscParameters::default_dvd();
    assert!(params.clockwise);
    params.dvd_read_compatibility = DvdReadCompatibilityMode::Off;
    params.tone.dither_strength = 0.0;
    // Generate enough sectors to cover the full disc area with usable_sectors == total_sectors?
    // Even with max_sectors covering inner band (e.g. 60_000 sectors ~ r=24..24.8mm) we can test inner quadrant,
    // or use smaller total_sectors so full disc fits in 4_096 sectors!
    params.total_sectors = 4_096;
    params.usable_sectors = 4_096;

    let opts = GenerationOptions {
        max_sectors: None,
        drop_page_cache: false,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let sidecar = generate_dvd_image_iso(
        &iso_path,
        Some(&img),
        64,
        64,
        &params,
        &opts,
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(sidecar.clockwise);

    let dim = 128usize;
    let rb = render_dvd_iso_readback(&iso_path, None, dim, 128).unwrap();
    let sample_quad = |x_range: std::ops::Range<usize>, y_range: std::ops::Range<usize>| -> f64 {
        let mut sum = 0u64;
        let mut cnt = 0u64;
        for py in y_range {
            for px in x_range.clone() {
                let idx = (py * dim + px) * 4;
                // Only count pixels inside active ring (~24..58mm)
                let xf = (px as f64 - 63.5) / 63.5 * 60.0;
                let yf = (py as f64 - 63.5) / 63.5 * 60.0;
                let r = xf.hypot(yf);
                if (26.0..=55.0).contains(&r) {
                    sum += u64::from(rb[idx]);
                    cnt += 1;
                }
            }
        }
        (sum as f64) / (cnt.max(1) as f64)
    };
    let top_right = sample_quad(68..120, 8..60);
    let top_left = sample_quad(8..60, 8..60);
    let bottom_right = sample_quad(68..120, 68..120);
    assert!(
        top_right < 40.0 && top_left > 215.0 && bottom_right > 215.0,
        "Orientation mismatch! top_right={top_right:.1}, top_left={top_left:.1}, bottom_right={bottom_right:.1}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_calibration_readback_stats_modes() {
    use disc_core::compute_calibration_readback_stats;

    let mut p = DiscParameters::default_dvd();
    p.dvd_read_compatibility = DvdReadCompatibilityMode::Off;
    let st_off = compute_calibration_readback_stats(CalibrationPattern::Boundary, &p);
    assert!((st_off.readback_contrast_pct - 100.0).abs() < 1e-6);
    assert!((st_off.dark_fraction - 0.5).abs() < 0.05);
    assert!(!st_off.rw_safe);

    p.dvd_read_compatibility = DvdReadCompatibilityMode::WriteSafeStrong;
    let st_strong = compute_calibration_readback_stats(CalibrationPattern::Coarse, &p);
    assert!(st_strong.rw_safe);
    assert!(st_strong.readback_contrast_pct > 50.0 && st_strong.readback_contrast_pct < 90.0);
    // Coarse with 14% solid guard edges + 50% AngleSweep chirp covers ~0.59*(0.28 + 0.72*0.5) ≈ 38%
    assert!(st_strong.dark_fraction > 0.30 && st_strong.dark_fraction < 0.45);

    let st_fine = compute_calibration_readback_stats(CalibrationPattern::Fine, &p);
    assert!(st_fine.dark_fraction > 0.10 && st_fine.dark_fraction < 0.35);
}

#[test]
fn test_multilayer_alpha_transparency_and_per_layer_tone() {
    use disc_core::preview::{render_design_layers_preview, DesignViewMode};
    use disc_core::{composite_layers_at, DitherAlgorithm, ImageLayer, LoadedLayer};

    // Base opaque mid-grey image (10x10)
    let base_rgba = [120u8, 120, 120, 255].repeat(100);
    // Overlay PNG with central dark opaque square and transparent (alpha=0) border!
    let mut top_rgba = vec![0u8; 10 * 10 * 4];
    for y in 0..10 {
        for x in 0..10 {
            let idx = (y * 10 + x) * 4;
            if (3..7).contains(&x) && (3..7).contains(&y) {
                top_rgba[idx..idx + 4].copy_from_slice(&[20, 20, 20, 255]);
            } else {
                top_rgba[idx..idx + 4].copy_from_slice(&[255, 0, 0, 0]); // alpha = 0!
            }
        }
    }

    let mut l1 = ImageLayer::default();
    l1.id = "base".into();
    l1.brightness = 20.0;
    let mut l2 = ImageLayer::default();
    l2.id = "overlay".into();
    l2.dither_strength_override = Some(0.10);
    l2.dither_algorithm_override = Some(DitherAlgorithm::Bayer8x8);

    let loaded = [
        LoadedLayer {
            spec: &l1,
            rgba: &base_rgba,
            width: 10,
            height: 10,
        },
        LoadedLayer {
            spec: &l2,
            rgba: &top_rgba,
            width: 10,
            height: 10,
        },
    ];

    let master = ToneProfile::default();
    // At center (0, 0), top dark opaque square wins with its Bayer8x8 override
    let c_center = composite_layers_at(&loaded, 0.0, 0.0, 58.0, &master);
    assert!(c_center.lum < 40);
    assert_eq!(c_center.tone.algorithm, DitherAlgorithm::Bayer8x8);
    assert!((c_center.tone.dither_strength - 0.10).abs() < 1e-9);

    // Near outer transparent ring (45, 0), top PNG has alpha=0 so base grey + brightness shines through!
    let c_edge = composite_layers_at(&loaded, 45.0, 0.0, 58.0, &master);
    assert!(c_edge.lum > 125 && c_edge.lum < 160);
    assert_eq!(c_edge.tone.algorithm, master.algorithm);

    let p = DiscParameters::default_dvd();
    let preview =
        render_design_layers_preview(&loaded, &p, 96, DesignViewMode::Burn, true).unwrap();
    assert_eq!(preview.len(), 96 * 96 * 4);
}

#[test]
fn test_image_transform_flip_axes() {
    use disc_core::params::sample_image_rgba_color_transformed;
    use disc_core::ImageTransform;

    let rgba = [255u8, 0, 0, 255, 0, 255, 0, 255];
    let mut transform = ImageTransform {
        keep_aspect: false,
        ..Default::default()
    };
    let left = sample_image_rgba_color_transformed(&rgba, 2, 1, -58.0, 0.0, 58.0, &transform);
    assert_eq!(left, [255, 0, 0, 255]);
    let right = sample_image_rgba_color_transformed(&rgba, 2, 1, 58.0, 0.0, 58.0, &transform);
    assert_eq!(right, [0, 255, 0, 255]);

    transform.flip_x = true;
    let flipped = sample_image_rgba_color_transformed(&rgba, 2, 1, -58.0, 0.0, 58.0, &transform);
    assert_eq!(flipped, right);

    transform.flip_y = true;
    let flipped_both = sample_image_rgba_color_transformed(&rgba, 2, 1, 58.0, 0.0, 58.0, &transform);
    assert_eq!(flipped_both, left);
}

#[test]
fn test_dither_algorithms_brightness_contrast_and_preview() {
    use disc_core::preview::{render_design_preview, DesignViewMode};
    use disc_core::DitherAlgorithm;

    let tone_ign = ToneProfile {
        dither_strength: 0.45,
        levels: 2,
        brightness: 0.0,
        contrast: 1.0,
        srgb_linearization: false,
        algorithm: DitherAlgorithm::BlueNoiseIgn,
    };
    let tone_bayer = ToneProfile {
        algorithm: DitherAlgorithm::Bayer8x8,
        ..tone_ign
    };
    let tone_bright = ToneProfile {
        brightness: 48.0,
        contrast: 1.4,
        ..tone_ign
    };

    // Pure black and pure white remain stable even with dithering enabled
    for i in 0..64 {
        let x = (i % 8) as f64 * 0.12 + 25.0;
        let y = (i / 8) as f64 * 0.12 + 2.0;
        assert!(!tone_ign.use_white_at(0, x, y, i as u64, 128.0));
        assert!(tone_ign.use_white_at(255, x, y, i as u64, 128.0));
        assert!(!tone_bayer.use_white_at(0, x, y, i as u64, 128.0));
        assert!(tone_bayer.use_white_at(255, x, y, i as u64, 128.0));
    }

    // Increased brightness + contrast raises average white ratio for midtone grey
    let mut base_whites = 0usize;
    let mut bright_whites = 0usize;
    for y_idx in 0..16 {
        for x_idx in 0..16 {
            let x = 25.0 + (x_idx as f64) * 0.12;
            let y = 5.0 + (y_idx as f64) * 0.12;
            let s_idx = (y_idx * 16 + x_idx) as u64;
            if tone_ign.use_white_at(110, x, y, s_idx, 128.0) {
                base_whites += 1;
            }
            if tone_bright.use_white_at(110, x, y, s_idx, 128.0) {
                bright_whites += 1;
            }
        }
    }
    assert!(bright_whites > base_whites);

    // Supersampled Burn preview renders expected buffer length
    let mut p = DiscParameters::default_dvd();
    p.tone = tone_ign;
    let rgba = render_design_preview(None, 0, 0, &p, 96, DesignViewMode::Burn, true).unwrap();
    assert_eq!(rgba.len(), 96 * 96 * 4);
}
