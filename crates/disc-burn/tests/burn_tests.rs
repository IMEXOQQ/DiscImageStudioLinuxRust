use std::path::Path;
use disc_burn::{
    analyze_burn_speed_profile, benchmark_burn_backends, build_burn_command,
    burn_percent_from_telemetry_line, configure_isolated_process_group, describe_media_manufacturer,
    diagnose_burn_failure,
    find_mount_for_device, parse_burn_telemetry_line, parse_cdrskin_minfo_output,
    parse_dvd_mediainfo_output, run_physical_speed_probe, stop_drive_spindle,
    terminate_child_process_group, BurnExecutor, BurnOptions, BurnTool, PhysicalProbeMode,
    PhysicalSpeedProbeOptions, SpeedPolicy,
};
use disc_core::DiscFamily;

const REAL_DVD_PLUS_RW_MEDIAINFO: &str = r#"
INQUIRY:                [TSSTcorp][CDDVDW TS-L633C ][TF20]
GET [CURRENT] CONFIGURATION:
 Mounted Media:         1Ah, DVD+RW
 Media ID:              MKM/A02
 Current Write Speed:   4.0x1385=5540KB/s
 Write Speed #0:        4.0x1385=5540KB/s
 Write Speed #1:        3.0x1385=4155KB/s
GET [CURRENT] PERFORMANCE:
 Speed Descriptor#0:    00/2295103 R@8.0x1385=11080KB/s W@4.0x1385=5540KB/s
 Speed Descriptor#1:    00/2295103 R@8.0x1385=11080KB/s W@3.0x1385=4155KB/s
READ DISC INFORMATION:
 Disc status:           complete
 Number of Sessions:    1
 BG Format Status:      suspended
READ CAPACITY:          2295104*2048=4700372992
"#;

#[test]
fn test_parse_real_dvd_plus_rw_mediainfo() {
    let info = parse_dvd_mediainfo_output(REAL_DVD_PLUS_RW_MEDIAINFO).unwrap();
    assert!(info.present);
    assert_eq!(info.media_type, "DVD+RW");
    assert_eq!(info.media_id.as_deref(), Some("MKM/A02"));
    assert_eq!(
        info.manufacturer.as_deref(),
        Some("Mitsubishi Kagaku Media (Verbatim)")
    );
    assert!(info.is_rewritable);
    assert!(!info.is_blank);
    assert_eq!(info.disc_status, "complete");
    assert_eq!(info.supported_speeds, vec![3, 4]);
    assert_eq!(info.total_sectors, 2_295_104);
    assert_eq!(info.capacity_bytes, 4_700_372_992);
}

#[test]
fn test_build_command_fixes_exit_code_252_pitfalls() {
    let media = parse_dvd_mediainfo_output(REAL_DVD_PLUS_RW_MEDIAINFO).unwrap();
    let opts = BurnOptions {
        device: "/dev/sr0".into(),
        family: DiscFamily::Dvd,
        speed: Some(2), // 2x requested, but drive+media only supports [3, 4]x!
        tool: BurnTool::Auto,
        allow_rewritable_overwrite: true,
        force_dvd_compat: false,
        dry_run: false,
        ..Default::default()
    };

    let spec = build_burn_command(Path::new("/tmp/test.iso"), &opts, Some(&media));
    assert_eq!(spec.program, "growisofs");
    // Must include -use-the-force-luke=notray and -use-the-force-luke=tty to prevent 252
    assert!(spec.args.contains(&"-use-the-force-luke=notray".to_string()));
    assert!(spec.args.contains(&"-use-the-force-luke=tty".to_string()));
    // Must NOT pass -dvd-compat on DVD+RW unless explicitly forced
    assert!(!spec.args.contains(&"-dvd-compat".to_string()));
    // Must snap 2x to 3x (supported speed)!
    assert_eq!(spec.effective_speed, Some(3.0));
    assert!(spec.args.contains(&"-speed=3".to_string()));
}

#[test]
fn test_cdrskin_verbose_option_only_changes_cdrskin() {
    for tool in BurnTool::ALL {
        let spec = build_burn_command(
            Path::new("/tmp/test.iso"),
            &BurnOptions {
                tool,
                cdrskin_verbose: true,
                ..Default::default()
            },
            None,
        );
        if tool == BurnTool::Cdrskin {
            assert!(spec.args.contains(&"-v".to_string()));
        } else {
            assert!(!spec.args.contains(&"-v".to_string()));
        }
    }

    let spec = build_burn_command(
        Path::new("/tmp/test.iso"),
        &BurnOptions {
            tool: BurnTool::Cdrskin,
            ..Default::default()
        },
        None,
    );
    assert!(!spec.args.contains(&"-v".to_string()));
}

#[test]
fn test_cdrskin_progress_uses_written_bytes_not_buffer_percent() {
    let mut percent = 0;
    percent = burn_percent_from_telemetry_line(
        "Track 01: 25 of 100 MB written (fifo 100%) [buf 99%] 4.0x.",
        percent,
    );
    assert_eq!(percent, 25);
    percent = burn_percent_from_telemetry_line(
        "Track 01: 50 of 100 MB written (fifo 100%) [buf 100%] 4.0x.",
        percent,
    );
    assert_eq!(percent, 50);
    percent = burn_percent_from_telemetry_line(
        "Track 01: 10 of 100 MB written (fifo 100%) [buf 100%] 4.0x.",
        percent,
    );
    assert_eq!(percent, 50);
    percent = burn_percent_from_telemetry_line(
        "Track 01: 75 of 100 MB written (fifo 100%) [buf 100%] 4.0x.",
        percent,
    );
    assert_eq!(percent, 75);
    percent = burn_percent_from_telemetry_line(
        "Track 01: 100 of 100 MB written (fifo 100%) [buf 100%] 4.0x.",
        percent,
    );
    assert_eq!(percent, 99);
    assert_eq!(
        burn_percent_from_telemetry_line("4700372992/4700372992 (100.0%) @4.0x", percent),
        99
    );
}

#[test]
fn test_diagnose_code_252_actionable_russian() {
    let logs = vec![
        "Executing 'builtin_dd if=test.iso of=/dev/sr0 obs=32k seek=0'".to_string(),
        "FATAL: /dev/sr0 already carries isofs!".to_string(),
    ];
    let msg = diagnose_burn_failure("growisofs", Some(252), &logs, "/dev/sr0");
    assert!(msg.contains("252"));
    assert!(msg.contains("-use-the-force-luke=tty"));
    assert!(msg.contains("FATAL: /dev/sr0 already carries isofs!"));

    let bare_252 = diagnose_burn_failure("growisofs", Some(252), &[], "/dev/sr0");
    assert!(bare_252.contains("252"));
    assert!(bare_252.contains("RW"));

    let eio_logs = vec![
        "8126464/4700372992 ( 0.2%) @0.0x, remaining 327:11 RBU 100.0% UBU 100.0%".to_string(),
        ":-[ WRITE@LBA=1040h failed with SK=3h/WRITE ERROR]: Input/output error".to_string(),
        "/dev/sr0: stopping de-icing".to_string(),
    ];
    let msg5 = diagnose_burn_failure("growisofs", Some(5), &eio_logs, "/dev/sr0");
    assert!(msg5.contains("5"));
    assert!(msg5.contains("SK=3h"));
    assert!(msg5.contains("dvd+rw-format"));
}

#[test]
fn test_cdrskin_parser_and_mounts() {
    let minfo = "Mounted Media: CD-R\nDisc status: blank\nMedia ID: 97m34s23f\nBlocks total : 359849\nBlocks remaining : 359849\nWrite speed: 8x 16x";
    let parsed = parse_cdrskin_minfo_output(minfo);
    assert!(parsed.present);
    assert_eq!(parsed.media_type, "CD-R");
    assert!(parsed.is_blank);
    assert!(!parsed.is_rewritable);
    assert_eq!(parsed.total_sectors, 359_849);
    assert_eq!(parsed.free_sectors, 359_849);
    assert_eq!(parsed.capacity_bytes, 359_849 * 2352);
    assert_eq!(parsed.supported_speeds, vec![8, 16]);

    let mounts = "/dev/nvme0n1p2 / ext4 rw 0 0\n/dev/sr0 /run/media/imexo/DISC\\040IMAGE iso9660 ro 0 0\n";
    let found = find_mount_for_device(mounts, Path::new("/dev/sr0"));
    assert_eq!(found.as_deref(), Some("/run/media/imexo/DISC IMAGE"));
    assert_eq!(
        describe_media_manufacturer("MCC 03RG20").as_deref(),
        Some("Mitsubishi Chemical")
    );
}

#[test]
fn test_burn_executor_dry_run_and_preflight() {
    let tmp = std::env::temp_dir().join(format!("dis_burn_test_{}.iso", std::process::id()));
    std::fs::write(&tmp, &[0u8; 4096]).unwrap();

    let exec = BurnExecutor::new();
    let opts = BurnOptions {
        device: "/dev/sr0".into(),
        family: DiscFamily::Dvd,
        speed: None,
        tool: BurnTool::Growisofs,
        allow_rewritable_overwrite: true,
        force_dvd_compat: false,
        dry_run: true,
        ..Default::default()
    };
    let mut lines = Vec::new();
    exec.execute(&tmp, &opts, |p| lines.push(p.log_line.clone()))
        .unwrap();
    assert!(!lines.is_empty());

    let _ = std::fs::remove_file(&tmp);

    let err = exec.execute(Path::new("/tmp/missing_xyz_123.iso"), &opts, |_| {});
    assert!(err.is_err());
}

#[test]
fn test_speed_telemetry_throttling_diagnosis_and_policies() {
    let line = "  8126464/4700372992 ( 0.2%) @0.7x, remaining 288:42 RBU 100.0% UBU  33.4%";
    let sample = parse_burn_telemetry_line(line).unwrap();
    assert_eq!(sample.bytes_written, Some(8_126_464));
    assert_eq!(sample.speed_x, Some(0.7));
    assert_eq!(sample.rbu_pct, Some(100.0));
    assert_eq!(sample.ubu_pct, Some(33.4));

    let media = parse_dvd_mediainfo_output(REAL_DVD_PLUS_RW_MEDIAINFO).unwrap();
    let report = analyze_burn_speed_profile(
        Some(3.0),
        &[sample.clone(), sample.clone()],
        Some(&media),
        BurnTool::Growisofs,
    );
    assert!(report.throttled);
    assert!(report.diagnosis.contains("0.70x"));
    assert_eq!(report.recommended_tool, BurnTool::Cdrskin);

    let opt_spec = build_burn_command(
        Path::new("/tmp/test.iso"),
        &BurnOptions {
            speed_policy: SpeedPolicy::OptimalForArt,
            ..Default::default()
        },
        Some(&media),
    );
    assert_eq!(opt_spec.effective_speed, Some(4.0));
    assert!(opt_spec.args.contains(&"-speed=4".to_string()));

    let frac_spec = build_burn_command(
        Path::new("/tmp/test.iso"),
        &BurnOptions {
            speed_policy: SpeedPolicy::Custom(2.4),
            ..Default::default()
        },
        None,
    );
    assert!(frac_spec.args.contains(&"-speed=2.4".to_string()));

    let no_flag_spec = build_burn_command(
        Path::new("/tmp/test.iso"),
        &BurnOptions {
            speed_policy: SpeedPolicy::DriveNativeNoFlag,
            ..Default::default()
        },
        Some(&media),
    );
    assert!(!no_flag_spec.args.iter().any(|a| a.starts_with("-speed=")));

    let cdr_spec = build_burn_command(
        Path::new("/tmp/test.iso"),
        &BurnOptions {
            tool: BurnTool::Cdrskin,
            fifo_mb: 64,
            speed_policy: SpeedPolicy::Custom(3.0),
            ..Default::default()
        },
        Some(&media),
    );
    assert!(cdr_spec.args.contains(&"fs=64m".to_string()));

    let bench = benchmark_burn_backends(
        Path::new("/tmp/test.iso"),
        "/dev/sr0",
        DiscFamily::Dvd,
        Some(&media),
        3.0,
        true,
    );
    assert_eq!(bench.len(), 4);

    // Exact speed (including < 1.0x such as 0.7x) must NEVER be snapped to nearest media speed across all tools
    for (tool, flag) in [
        (BurnTool::Growisofs, "-speed=0.7"),
        (BurnTool::Cdrskin, "speed=0.7"),
        (BurnTool::Xorriso, "speed=0.7"),
    ] {
        let exact_spec = build_burn_command(
            Path::new("/tmp/test.iso"),
            &BurnOptions {
                tool,
                speed_policy: SpeedPolicy::Exact(0.7),
                ..Default::default()
            },
            Some(&media),
        );
        assert!(
            exact_spec.args.contains(&flag.to_string()),
            "Expected exact {} in args for {:?}: {:?}",
            flag,
            tool,
            exact_spec.args
        );
    }

    // benchmark_burn_backends for sub-1x target_speed must preserve Exact(0.7) without snapping to 3x/4x
    let bench_07 = benchmark_burn_backends(
        Path::new("/tmp/test.iso"),
        "/dev/sr0",
        DiscFamily::Dvd,
        Some(&media),
        0.7,
        true,
    );
    assert_eq!(bench_07[0].speed_policy, SpeedPolicy::Exact(0.7));
    assert!(bench_07[0].command_preview.contains("-speed=0.7"));

    // build_probe_command_spec SimulateDummy: growisofs gets -use-the-force-luke=dummy on DVD without blank=as_needed
    let mut dummy_opts = PhysicalSpeedProbeOptions {
        mode: PhysicalProbeMode::SimulateDummy,
        family: DiscFamily::Dvd,
        target_speed: 0.7,
        allow_rewritable_overwrite: true,
        ..Default::default()
    };
    let g_dummy = disc_burn::build_probe_command_spec(
        Path::new("/tmp/probe.iso"),
        &dummy_opts,
        Some(&media),
        BurnTool::Growisofs,
        SpeedPolicy::Exact(0.7),
        32,
    );
    assert!(g_dummy.args.contains(&"-use-the-force-luke=dummy".to_string()));
    assert!(!g_dummy.args.contains(&"-use-the-force-luke=tty".to_string()));
    dummy_opts.family = DiscFamily::Cd;
    let c_dummy = disc_burn::build_probe_command_spec(
        Path::new("/tmp/probe.iso"),
        &dummy_opts,
        None,
        BurnTool::Cdrskin,
        SpeedPolicy::Exact(0.7),
        64,
    );
    assert!(c_dummy.args.contains(&"-dummy".to_string()));
    assert!(!c_dummy.args.contains(&"blank=as_needed".to_string()));

    // Invalid & out-of-range speeds (<0.1, <=0, >100, NaN, Inf) must never emit -speed= and must fail BurnExecutor::execute
    let dummy_iso = std::env::temp_dir().join(format!("dis_bad_spd_{}.iso", std::process::id()));
    std::fs::write(&dummy_iso, &[0u8; 4096]).unwrap();
    let exec = BurnExecutor::new();
    for bad in [0.0, -2.0, 0.01, 0.05, 0.09, 101.0, f64::NAN, f64::INFINITY] {
        for pol in [SpeedPolicy::Custom(bad), SpeedPolicy::Exact(bad)] {
            let bad_spec = build_burn_command(
                Path::new("/tmp/test.iso"),
                &BurnOptions {
                    speed_policy: pol,
                    ..Default::default()
                },
                None,
            );
            assert!(
                !bad_spec.args.iter().any(|a| a.starts_with("-speed=")),
                "Unexpected speed flag for {:?}: {:?}",
                bad,
                bad_spec.args
            );
            let bad_run = exec.execute(
                &dummy_iso,
                &BurnOptions {
                    speed_policy: pol,
                    dry_run: true,
                    ..Default::default()
                },
                |_| {},
            );
            assert!(bad_run.is_err(), "Expected BurnExecutor to reject {:?}", bad);
        }
    }
    let _ = std::fs::remove_file(&dummy_iso);

    // Xorriso CD WAV audio must pass -audio flag
    let xorriso_cd = build_burn_command(
        Path::new("/tmp/cd_art.wav"),
        &BurnOptions {
            family: DiscFamily::Cd,
            tool: BurnTool::Xorriso,
            ..Default::default()
        },
        None,
    );
    assert!(xorriso_cd.args.contains(&"-audio".to_string()));

    // DVD speeds 5x/18x/20x/22x preserved in cdrskin minfo parser
    let minfo_ext = parse_cdrskin_minfo_output(
        "Mounted Media: DVD-R\nDisc status: blank\nWrite speed: 5x 18x 20x 22x",
    );
    assert_eq!(minfo_ext.supported_speeds, vec![5, 18, 20, 22]);
}

#[test]
fn test_cdrskin_and_xorriso_telemetry_parsing_and_safe_probe_guards() {
    // cdrskin live line (standard and xD/xC/no-buf variants)
    let cdr_line = "Track 01:    6 of   32 MB written (fifo 100%) [buf  99%]   3.1x.";
    let s1 = parse_burn_telemetry_line(cdr_line).unwrap();
    assert_eq!(s1.speed_x, Some(3.1));
    assert_eq!(s1.rbu_pct, Some(100.0));
    assert_eq!(s1.ubu_pct, Some(99.0));
    assert_eq!(s1.bytes_written, Some(6 * 1_048_576));

    let cdr_xd = parse_burn_telemetry_line("Track 01:  12 of   24 MB written (fifo 98%) 3.0xD");
    assert_eq!(cdr_xd.as_ref().and_then(|s| s.speed_x), Some(3.0));
    let cdr_xc = parse_burn_telemetry_line("Track 01:  4 of 24 MB written (fifo 95%) [buf 90%] 1.5xC");
    assert_eq!(cdr_xc.as_ref().and_then(|s| s.speed_x), Some(1.5));

    // xorriso live line
    let xor_line = "xorriso : UPDATE :  18.50% done, estimate finish Fri Nov 27, speed = 2.8x";
    let s2 = parse_burn_telemetry_line(xor_line).unwrap();
    assert_eq!(s2.percent, Some(18.5));
    assert_eq!(s2.speed_x, Some(2.8));

    // BD-R Sequential Recording must NEVER falsely match RE (rewritable)
    let bd_r_mediainfo = "\
Mounted Media:         41h, BD-R Sequential Recording\n\
Disc status:           blank\n\
Free Blocks:           12219392*2KB\n\
Write Speed #0:        4.0x4495=17982KB/s";
    let bdr = parse_dvd_mediainfo_output(bd_r_mediainfo).unwrap();
    assert!(!bdr.is_rewritable, "BD-R Sequential Recording must NOT be marked rewritable!");
    let bd_re_mediainfo = "Mounted Media: 43h, BD-RE\nDisc status: complete\nWrite Speed #0: 2.0x4495=8991KB/s";
    assert!(parse_dvd_mediainfo_output(bd_re_mediainfo).unwrap().is_rewritable);

    // ISO on CD must not add -audio/-swab; SimulateDummy non-blank RW must not add blank=as_needed
    let cd_iso_cmd = build_burn_command(
        Path::new("/tmp/probe.iso"),
        &BurnOptions {
            family: DiscFamily::Cd,
            tool: BurnTool::Cdrskin,
            allow_rewritable_overwrite: false,
            ..Default::default()
        },
        None,
    );
    assert!(!cd_iso_cmd.args.contains(&"-audio".to_string()));
    assert!(!cd_iso_cmd.args.contains(&"-swab".to_string()));
    assert!(!cd_iso_cmd.args.contains(&"blank=as_needed".to_string()));

    // stop_drive_spindle returns Err gracefully on missing path
    assert!(stop_drive_spindle(Path::new("/tmp/missing_sr_dev_999")).is_err());

    // run_physical_speed_probe rejects missing device cleanly
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let err = run_physical_speed_probe(
        &PhysicalSpeedProbeOptions {
            device: "/tmp/missing_sr_dev_999".into(),
            mode: PhysicalProbeMode::ReadRate,
            ..Default::default()
        },
        &cancel,
        |_| {},
    );
    assert!(err.is_err());
}

#[cfg(unix)]
#[test]
fn test_process_group_termination_cleans_subprocesses() {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    // Child traps SIGINT and spawns background sleep inheriting stdout pipe
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "trap '' INT; sleep 25 & wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_isolated_process_group(&mut cmd);

    let mut child = cmd.spawn().unwrap();
    let mut out = child.stdout.take().unwrap();
    std::thread::sleep(Duration::from_millis(80));
    let t0 = Instant::now();
    terminate_child_process_group(&mut child);
    assert!(
        t0.elapsed() < Duration::from_secs(4),
        "Process group cleanup took too long: {:?}",
        t0.elapsed()
    );
    assert!(child.try_wait().unwrap().is_some());
    // Inherited pipe must reach EOF immediately once entire group exits
    let mut buf = Vec::new();
    out.read_to_end(&mut buf).unwrap();
}

#[test]
fn test_should_fallback_full_format_detection() {
    use disc_burn::{
        ensure_rw_not_stuck_suspended, format_rw_disc, should_fallback_full_format,
    };
    use disc_core::DiscError;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    // -force=full finishing in <2s with no % progress triggers de-icing fallback
    assert!(should_fallback_full_format(true, Duration::from_millis(51), false));
    // Actual formatting reporting % progress or lasting >=2s must NOT re-trigger
    assert!(!should_fallback_full_format(true, Duration::from_millis(900), true));
    assert!(!should_fallback_full_format(true, Duration::from_secs(5), false));
    // Quick format (-force) already ran de-icing directly
    assert!(!should_fallback_full_format(false, Duration::from_millis(50), false));

    // Fast 0-exit with persistent "suspended" status MUST fail rather than showing green success
    assert!(ensure_rw_not_stuck_suspended(Duration::from_millis(50), false, Some("suspended")).is_err());
    assert!(ensure_rw_not_stuck_suspended(Duration::from_millis(50), false, Some("complete")).is_ok());
    assert!(ensure_rw_not_stuck_suspended(Duration::from_secs(10), true, Some("suspended")).is_ok());

    // Missing device returns DeviceNotFound before spawning anything
    let cancel = AtomicBool::new(false);
    let res = format_rw_disc("/tmp/nonexistent_disc_studio_sr99", true, &cancel, |_| {});
    assert!(matches!(res, Err(DiscError::DeviceNotFound(_))));
}
