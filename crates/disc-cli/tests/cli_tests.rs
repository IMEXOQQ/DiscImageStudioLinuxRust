use std::process::Command;

#[test]
fn test_cli_presets_and_calibrate_and_dry_run_burn() {
    let bin = env!("CARGO_BIN_EXE_disc-studio");

    // 1. Presets list
    let out = Command::new(bin).args(["presets", "--family", "dvd"]).output().unwrap();
    assert!(out.status.success(), "presets failed: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("verbatim-dvd-plus-rw-94520-95043"));

    // 2. Calibrate coarse radii via CLI
    let cal = Command::new(bin)
        .args(["calibrate", "--coarse-radii", "25.95,32.40,37.77,44.70,50.41,56.91"])
        .output()
        .unwrap();
    assert!(cal.status.success(), "calibrate failed: {}", String::from_utf8_lossy(&cal.stderr));
    let cal_out = String::from_utf8_lossy(&cal.stdout);
    assert!(cal_out.contains("inner_radius_mm"));
    assert!(cal_out.contains("outer_radius_mm"));

    // 3. Generate calibration ISO (small 64 sectors) + Preview PNG + Dry-run burn
    let dir = std::env::temp_dir().join(format!("dis_cli_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let iso = dir.join("cli_calib.iso");
    let png = dir.join("cli_prev.png");

    let gen_out = Command::new(bin)
        .args([
            "generate",
            "--family", "dvd",
            "--calib", "coarse",
            "--sectors", "64",
            "-o", iso.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(gen_out.status.success(), "generate failed: {}", String::from_utf8_lossy(&gen_out.stderr));
    assert!(iso.exists());

    let prev_out = Command::new(bin)
        .args([
            "preview",
            "--readback", iso.to_str().unwrap(),
            "--dim", "128",
            "-o", png.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(prev_out.status.success(), "preview failed: {}", String::from_utf8_lossy(&prev_out.stderr));
    assert!(png.exists());

    let burn_out = Command::new(bin)
        .args([
            "burn",
            "--input", iso.to_str().unwrap(),
            "--speed", "2.4",
            "--fifo-mb", "64",
            "--dry-run",
            "--allow-overwrite",
        ])
        .output()
        .unwrap();
    assert!(burn_out.status.success(), "dry-run burn failed: {}", String::from_utf8_lossy(&burn_out.stderr));
    let burn_stdout = String::from_utf8_lossy(&burn_out.stdout);
    assert!(burn_stdout.contains("[DRY-RUN]"));
    assert!(burn_stdout.contains("-speed=2.4"));

    // Fractional speed < 1.0x (0.7x) and --exact-speed must be passed verbatim
    let burn_07 = Command::new(bin)
        .args([
            "burn",
            "--input", iso.to_str().unwrap(),
            "--speed", "0.7",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(burn_07.status.success());
    assert!(String::from_utf8_lossy(&burn_07.stdout).contains("-speed=0.7"));

    let burn_exact = Command::new(bin)
        .args([
            "burn",
            "--input", iso.to_str().unwrap(),
            "--speed", "2.4",
            "--exact-speed",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(burn_exact.status.success());
    assert!(String::from_utf8_lossy(&burn_exact.stdout).contains("-speed=2.4"));

    // Invalid speeds (<0.1, <=0, >100, NaN) must fail cleanly
    for bad_s in ["-2", "0", "0.01", "101", "NaN"] {
        let bad_burn = Command::new(bin)
            .args([
                "burn",
                "--input", iso.to_str().unwrap(),
                "--speed", bad_s,
                "--dry-run",
            ])
            .output()
            .unwrap();
        assert!(!bad_burn.status.success(), "CLI accepted bad speed {}", bad_s);
    }

    // Calibrate from saved Coarse session with (x_mm, y_mm) coordinates + --log-file
    let mut sess = disc_core::solver::CalibrationSession::default();
    sess.pattern = disc_core::CalibrationPattern::Coarse;
    sess.parameters = disc_core::DiscParameters::default_dvd();
    sess.band_edges = [25.95, 32.40, 37.77, 44.70, 50.41, 56.91]
        .iter()
        .enumerate()
        .map(|(i, &x)| disc_core::solver::BandEdgePoint { edge: i, x_mm: x, y_mm: 0.0 })
        .collect();
    let sess_path = dir.join("cli_session.json");
    let log_path = dir.join("cli.log");
    sess.save(&sess_path).unwrap();
    let sess_out = Command::new(bin)
        .args([
            "--log-file", log_path.to_str().unwrap(),
            "calibrate",
            "--session", sess_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        sess_out.status.success(),
        "calibrate --session failed: {}",
        String::from_utf8_lossy(&sess_out.stderr)
    );
    let sess_stdout = String::from_utf8_lossy(&sess_out.stdout);
    assert!(sess_stdout.contains("inner_radius_mm"));
    assert!(log_path.exists());

    // Speed-test CLI preflight must reject missing device cleanly without panicking
    let spd_err = Command::new(bin)
        .args([
            "speed-test",
            "--device",
            "/tmp/nonexistent_optical_sr99",
            "--mode",
            "read",
        ])
        .output()
        .unwrap();
    assert!(!spd_err.status.success());

    let _ = std::fs::remove_dir_all(&dir);
}
