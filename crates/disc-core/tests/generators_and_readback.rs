use std::sync::atomic::AtomicBool;
use disc_core::bluray::generate_bluray_iso;
use disc_core::cd::{
    generate_cd_audio_disc, generate_cd_calibration_disc, render_cd_track_readback,
};
use disc_core::dvd::{
    generate_dvd_calibration_iso, generate_dvd_image_iso, render_dvd_iso_readback,
    GenerationOptions,
};
use disc_core::params::{
    DiscParameters, DvdReadCompatibilityMode, BD_SECTORS_PER_CLUSTER, CD_SECTOR_BYTES,
    DVD_SECTOR_BYTES,
};
use disc_core::preview::{render_calibration_preview, render_design_preview, DesignViewMode};
use disc_core::{CalibrationPattern, DiscError};

#[test]
fn test_dvd_image_iso_generation_and_readback() {
    let dir = std::env::temp_dir().join(format!("dis_test_dvd_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let iso_path = dir.join("test_img.iso");

    // 128x128 checkerboard RGBA image
    let mut img = vec![255u8; 128 * 128 * 4];
    for y in 0..128 {
        for x in 0..128 {
            let dark = ((x / 16) + (y / 16)) % 2 == 0;
            let idx = (y * 128 + x) * 4;
            let v = if dark { 15u8 } else { 245u8 };
            img[idx] = v;
            img[idx + 1] = v;
            img[idx + 2] = v;
            img[idx + 3] = 255;
        }
    }

    let mut params = DiscParameters::default_dvd();
    params.dvd_read_compatibility = DvdReadCompatibilityMode::WriteSafeLight;

    let opts = GenerationOptions {
        max_sectors: Some(512),
        drop_page_cache: false,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let sidecar = generate_dvd_image_iso(
        &iso_path,
        Some(&img),
        128,
        128,
        &params,
        &opts,
        &cancel,
        |_| {},
    )
    .expect("DVD generation succeeded");

    assert_eq!(sidecar.fill_sectors, 512);
    assert!(sidecar.compatibility_changes > 0);
    assert_eq!(
        std::fs::metadata(&iso_path).unwrap().len(),
        512 * (DVD_SECTOR_BYTES as u64)
    );
    assert!(dir.join("test_img.iso.json").exists());

    // Readback simulation from generated ISO + sidecar
    let rb = render_dvd_iso_readback(&iso_path, None, 128, 32).expect("Readback succeeded");
    assert_eq!(rb.len(), 128 * 128 * 4);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_dvd_calibration_and_cancellation() {
    let dir = std::env::temp_dir().join(format!("dis_test_calib_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let iso_path = dir.join("calib_coarse.iso");

    let params = DiscParameters::default_dvd();
    let opts = GenerationOptions {
        max_sectors: Some(256),
        drop_page_cache: false,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let sc = generate_dvd_calibration_iso(
        &iso_path,
        CalibrationPattern::Coarse,
        &params,
        &opts,
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(sc.fill_sectors, 256);
    assert!(iso_path.exists());

    // Test immediate cancellation deletes incomplete output
    let cancel_path = dir.join("cancelled.iso");
    let cancel_now = AtomicBool::new(true);
    let res = generate_dvd_calibration_iso(
        &cancel_path,
        CalibrationPattern::Fine,
        &params,
        &opts,
        &cancel_now,
        |_| {},
    );
    assert!(matches!(res, Err(DiscError::Cancelled)));
    assert!(!cancel_path.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_cd_wav_cue_generation_and_deinterleaved_readback() {
    let dir = std::env::temp_dir().join(format!("dis_test_cd_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav_path = dir.join("cd_test.wav");
    let cue_path = dir.join("cd_test.cue");

    let mut params = DiscParameters::default_cd();
    params.usable_sectors = 600;
    params.tone.levels = 4;

    let img = vec![40u8; 64 * 64 * 4];
    let cancel = AtomicBool::new(false);
    generate_cd_audio_disc(
        &wav_path,
        Some(&cue_path),
        Some(&img),
        64,
        64,
        &params,
        true,
        &cancel,
        |_| {},
    )
    .expect("CD WAV generation succeeded");

    let expected_len = 44 + 600 * (CD_SECTOR_BYTES as u64);
    assert_eq!(std::fs::metadata(&wav_path).unwrap().len(), expected_len);
    let cue_txt = std::fs::read_to_string(&cue_path).unwrap();
    assert!(cue_txt.contains("FILE \"cd_test.wav\" WAVE"));
    assert!(cue_txt.contains("TRACK 01 AUDIO"));

    let rb = render_cd_track_readback(&wav_path, &params, 128, 32, true).unwrap();
    assert_eq!(rb.len(), 128 * 128 * 4);

    // Calibration CD
    let cal_wav = dir.join("cd_calib.wav");
    generate_cd_calibration_disc(
        &cal_wav,
        None,
        CalibrationPattern::Boundary,
        &params,
        false,
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(std::fs::metadata(&cal_wav).unwrap().len(), expected_len);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_bluray_generation_and_preview_modes() {
    let dir = std::env::temp_dir().join(format!("dis_test_bd_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bd_path = dir.join("bd_test.iso");

    let params = DiscParameters::default_bluray();
    let opts = GenerationOptions {
        max_sectors: Some(BD_SECTORS_PER_CLUSTER * 4),
        drop_page_cache: false,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    generate_bluray_iso(&bd_path, None, 0, 0, &params, &opts, &cancel, |_| {}).unwrap();
    assert_eq!(
        std::fs::metadata(&bd_path).unwrap().len(),
        u64::from(BD_SECTORS_PER_CLUSTER * 4) * (DVD_SECTOR_BYTES as u64)
    );

    // Previews
    let img = vec![120u8; 32 * 32 * 4];
    for mode in [DesignViewMode::Burn, DesignViewMode::Color, DesignViewMode::Overlay] {
        let p = render_design_preview(Some(&img), 32, 32, &params, 96, mode, true).unwrap();
        assert_eq!(p.len(), 96 * 96 * 4);
    }
    let cal = render_calibration_preview(CalibrationPattern::Fine, &params, 96, true).unwrap();
    assert_eq!(cal.len(), 96 * 96 * 4);

    let _ = std::fs::remove_dir_all(&dir);
}
