pub mod drive;
pub mod executor;

pub use drive::{
    describe_media_manufacturer, eject_device, find_mount_for_device, parse_cdrskin_minfo_output,
    parse_dvd_mediainfo_output, probe_media_info, scan_optical_drives, stop_drive_spindle,
    unmount_device, MediaInfo, OpticalDrive,
};
pub use executor::{
    analyze_burn_speed_profile, base_1x_bytes_per_sec, benchmark_burn_backends, build_burn_command,
    build_probe_command_spec, burn_percent_from_telemetry_line, configure_isolated_process_group,
    diagnose_burn_failure,
    ensure_rw_not_stuck_suspended, format_rw_disc, is_valid_speed, parse_burn_telemetry_line,
    run_physical_speed_probe, should_fallback_full_format, terminate_child_process_group, BackendBenchmarkEntry,
    BurnCommandSpec, BurnExecutor,
    BurnOptions, BurnProgress, BurnTelemetrySample, BurnTool, PhysicalProbeMode,
    PhysicalSpeedProbeOptions, SpeedAnalysisReport, SpeedPolicy,
};
