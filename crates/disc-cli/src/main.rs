use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use clap::{Parser, Subcommand, ValueEnum};
use image::ImageBuffer;

use disc_burn::{
    probe_media_info, run_physical_speed_probe, scan_optical_drives, BurnExecutor, BurnOptions,
    BurnTool, PhysicalProbeMode, PhysicalSpeedProbeOptions, SpeedPolicy,
};
use disc_core::bluray::generate_bluray_iso;
use disc_core::cd::{
    generate_cd_audio_disc, generate_cd_calibration_disc, render_cd_track_readback,
};
use disc_core::dvd::{
    generate_dvd_calibration_iso, generate_dvd_image_iso, render_dvd_iso_readback,
    GenerationOptions,
};
use disc_core::preview::{render_calibration_preview, render_design_preview, DesignViewMode};
use disc_core::solver::{
    fit_circle_pratt, solve_radii_from_coarse_bands, CalibrationSession,
};
use disc_core::{
    CalibrationPattern, DiscFamily, DiscParameters, DitherAlgorithm, DvdReadCompatibilityMode,
    PresetStore,
};

#[derive(Parser)]
#[command(
    name = "disc-studio",
    version,
    about = "DiscImageStudio Rust — рисование на оптических дисках (LabelFlash / DiscT@2), калибровка и запись"
)]
struct Cli {
    /// Custom rotating log file path (respects RUST_LOG env)
    #[arg(long, global = true)]
    log_file: Option<PathBuf>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Copy, ValueEnum)]
enum FamilyArg {
    Cd,
    Dvd,
    Bd,
}

impl From<FamilyArg> for DiscFamily {
    fn from(v: FamilyArg) -> Self {
        match v {
            FamilyArg::Cd => DiscFamily::Cd,
            FamilyArg::Dvd => DiscFamily::Dvd,
            FamilyArg::Bd => DiscFamily::BluRay,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CalibArg {
    Coarse,
    Boundary,
    Fine,
}

impl From<CalibArg> for CalibrationPattern {
    fn from(v: CalibArg) -> Self {
        match v {
            CalibArg::Coarse => CalibrationPattern::Coarse,
            CalibArg::Boundary => CalibrationPattern::Boundary,
            CalibArg::Fine => CalibrationPattern::Fine,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ToolArg {
    Auto,
    Growisofs,
    Cdrskin,
    Xorriso,
}

#[derive(Clone, Copy, ValueEnum)]
enum ProbeModeArg {
    Dummy,
    Read,
    RwWrite,
}

impl From<ProbeModeArg> for PhysicalProbeMode {
    fn from(v: ProbeModeArg) -> Self {
        match v {
            ProbeModeArg::Dummy => PhysicalProbeMode::SimulateDummy,
            ProbeModeArg::Read => PhysicalProbeMode::ReadRate,
            ProbeModeArg::RwWrite => PhysicalProbeMode::RewritableWriteTest,
        }
    }
}

impl From<ToolArg> for BurnTool {
    fn from(v: ToolArg) -> Self {
        match v {
            ToolArg::Auto => BurnTool::Auto,
            ToolArg::Growisofs => BurnTool::Growisofs,
            ToolArg::Cdrskin => BurnTool::Cdrskin,
            ToolArg::Xorriso => BurnTool::Xorriso,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// Scan optical drives and inspect inserted disc media + suggested preset
    Info {
        #[arg(long)]
        device: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// List built-in and custom user disc presets
    Presets {
        #[arg(long, value_enum)]
        family: Option<FamilyArg>,
    },
    /// Generate disc image (.iso for DVD/BD or .wav+.cue for CD)
    Generate {
        #[arg(long, value_enum, default_value = "dvd")]
        family: FamilyArg,
        #[arg(long)]
        preset: Option<String>,
        #[arg(short, long)]
        input: Option<PathBuf>,
        #[arg(long, value_enum)]
        calib: Option<CalibArg>,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        cue: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long, default_value = "DISC_IMAGE")]
        volume_label: String,
        #[arg(long)]
        files_outer_ring: bool,
        #[arg(long)]
        sectors: Option<u32>,
        #[arg(long)]
        read_compat: Option<String>,
        #[arg(long, default_value_t = 0.45)]
        dither: f64,
        #[arg(long, default_value = "blue-noise")]
        dither_algo: String,
        #[arg(long, default_value_t = 0.0)]
        brightness: f64,
        #[arg(long, default_value_t = 1.0)]
        contrast: f64,
        #[arg(long)]
        srgb: bool,
        #[arg(long)]
        four_levels: bool,
        #[arg(long)]
        no_interleave: bool,
        #[arg(long)]
        invert: bool,
        #[arg(long, default_value_t = 1.0)]
        scale: f64,
        #[arg(long, default_value_t = 0.0)]
        rotation: f64,
    },
    /// Render design PNG preview, calibration target PNG, or readback simulation from an existing ISO/WAV
    Preview {
        #[arg(long, value_enum, default_value = "dvd")]
        family: FamilyArg,
        #[arg(long)]
        preset: Option<String>,
        #[arg(short, long)]
        input: Option<PathBuf>,
        #[arg(long, value_enum)]
        calib: Option<CalibArg>,
        #[arg(long)]
        readback: Option<PathBuf>,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value_t = 800)]
        dim: usize,
        #[arg(long)]
        no_guides: bool,
        #[arg(long)]
        no_deinterleave: bool,
    },
    /// Solve calibration radii/pitch from a CalibrationSession JSON or coarse band radii
    Calibrate {
        #[arg(long)]
        session: Option<PathBuf>,
        #[arg(long, value_delimiter = ',')]
        coarse_radii: Vec<f64>,
        #[arg(long, value_delimiter = ',')]
        circle_points: Vec<f64>,
    },
    /// Safely burn an ISO, WAV, or CUE file to an optical disc (handles RW overwrite cleanly)
    Burn {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(long, default_value = "/dev/sr0")]
        device: String,
        #[arg(long, value_enum, default_value = "dvd")]
        family: FamilyArg,
        #[arg(long)]
        speed: Option<f64>,
        /// Pass requested --speed directly without snapping to reported disc write speeds (e.g. 0.7x)
        #[arg(long)]
        exact_speed: bool,
        #[arg(long)]
        no_speed_flag: bool,
        #[arg(long, default_value_t = 32)]
        fifo_mb: u32,
        #[arg(long)]
        eject: bool,
        #[arg(long, value_enum, default_value = "auto")]
        tool: ToolArg,
        #[arg(long)]
        allow_overwrite: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Physically benchmark real drive/media speed (dummy laser simulation, read rate, or bounded RW probe)
    SpeedTest {
        #[arg(long, default_value = "/dev/sr0")]
        device: String,
        #[arg(long, value_enum, default_value = "dvd")]
        family: FamilyArg,
        #[arg(long, value_enum, default_value = "dummy")]
        mode: ProbeModeArg,
        #[arg(long, default_value_t = 3.0)]
        speed: f64,
        #[arg(long, default_value_t = 64)]
        fifo_mb: u32,
        #[arg(long, default_value_t = 24)]
        sample_mb: u32,
        #[arg(long, default_value_t = 16)]
        max_seconds: u64,
        #[arg(long)]
        allow_overwrite: bool,
    },
}

fn resolve_params(family: DiscFamily, preset_id: Option<&str>) -> DiscParameters {
    let store = PresetStore::load_default();
    let base = match family {
        DiscFamily::Cd => DiscParameters::default_cd(),
        DiscFamily::Dvd => DiscParameters::default_dvd(),
        DiscFamily::BluRay => DiscParameters::default_bluray(),
    };
    if let Some(pid) = preset_id {
        if let Some(p) = store.by_id(pid) {
            return p.apply_to(&base);
        }
        eprintln!("Предупреждение: пресет '{}' не найден, используются параметры по умолчанию.", pid);
    }
    base
}

fn load_rgba(path: &Path) -> Result<(Vec<u8>, usize, usize), Box<dyn std::error::Error>> {
    let img = image::open(path)?.to_rgba8();
    let (w, h) = img.dimensions();
    Ok((img.into_raw(), w as usize, h as usize))
}

fn save_rgba_png(path: &Path, rgba: &[u8], dim: usize) -> Result<(), Box<dyn std::error::Error>> {
    let buf: ImageBuffer<image::Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(dim as u32, dim as u32, rgba.to_vec())
            .ok_or("Invalid RGBA buffer length")?;
    buf.save(path)?;
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("Ошибка: {}", e);
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let _log_path = disc_core::logging::init_logger("disc-studio", cli.log_file.as_deref());
    match cli.command {
        Commands::Info { device, json } => {
            let drives = scan_optical_drives();
            let target_dev = device
                .or_else(|| drives.first().map(|d| d.device_path.clone()))
                .unwrap_or_else(|| PathBuf::from("/dev/sr0"));
            let media = probe_media_info(&target_dev);
            let store = PresetStore::load_default();
            let suggested = if media.present {
                store.suggest_for_media(&media.media_type, media.media_id.as_deref())
            } else {
                None
            };

            if json {
                let out = serde_json::json!({
                    "drives": drives,
                    "media": media,
                    "suggested_preset": suggested.map(|p| &p.id),
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("Приводы в системе ({}):", drives.len());
                for d in &drives {
                    println!(
                        "  • {} [fw: {}]{}",
                        d.name,
                        if d.firmware.is_empty() { "-" } else { &d.firmware },
                        d.mounted_at
                            .as_ref()
                            .map(|m| format!(" [СМОНТИРОВАН: {}]", m))
                            .unwrap_or_default()
                    );
                }
                println!("\nДиск в {}:", target_dev.display());
                if media.present {
                    println!("  Тип носителя:   {}", media.media_type);
                    println!(
                        "  Media ID:       {} ({})",
                        media.media_id.as_deref().unwrap_or("—"),
                        media.manufacturer.as_deref().unwrap_or("неизвестно")
                    );
                    println!(
                        "  Статус:         {} (пустой: {}, RW: {})",
                        media.disc_status, media.is_blank, media.is_rewritable
                    );
                    println!("  Скорости:       {:?}x", media.supported_speeds);
                    println!(
                        "  Ёмкость:        {:.2} ГБ ({} секторов)",
                        media.capacity_bytes as f64 / 1e9,
                        media.total_sectors
                    );
                    if let Some(p) = suggested {
                        println!("  Рекоменд. пресет: {} ({})", p.id, p.name);
                    }
                } else {
                    println!("  Диск не вставлен.");
                }
            }
        }

        Commands::Presets { family } => {
            let store = PresetStore::load_default();
            let list: Vec<_> = match family {
                Some(f) => store.by_family(f.into()),
                None => store.all().iter().collect(),
            };
            for p in list {
                println!(
                    "[{}] {:34} | R={:.3}..{:.3} мм | {} секторов | {}",
                    p.family.label(),
                    p.id,
                    p.inner_radius_mm,
                    p.outer_radius_mm,
                    p.total_sectors,
                    p.name
                );
            }
        }

        Commands::Generate {
            family,
            preset,
            input,
            calib,
            output,
            cue,
            data_dir,
            volume_label,
            files_outer_ring,
            sectors,
            read_compat,
            dither,
            dither_algo,
            brightness,
            contrast,
            srgb,
            four_levels,
            no_interleave,
            invert,
            scale,
            rotation,
        } => {
            let fam: DiscFamily = family.into();
            let mut params = resolve_params(fam, preset.as_deref());
            params.tone.dither_strength = dither.clamp(0.0, 1.0);
            params.tone.algorithm = match dither_algo.to_ascii_lowercase().as_str() {
                "bayer" | "bayer8" => DitherAlgorithm::Bayer8x8,
                "hash" => DitherAlgorithm::HashNoise,
                "threshold" | "none" => DitherAlgorithm::Threshold,
                _ => DitherAlgorithm::BlueNoiseIgn,
            };
            params.tone.brightness = brightness.clamp(-64.0, 64.0);
            params.tone.contrast = contrast.clamp(0.4, 2.5);
            params.tone.srgb_linearization = srgb;
            if fam == DiscFamily::Cd && four_levels {
                params.tone.levels = 4;
            }
            params.transform.invert_colors = invert;
            params.transform.scale = scale;
            params.transform.rotation_deg = rotation;
            if let Some(rc) = read_compat.as_deref().and_then(DvdReadCompatibilityMode::from_id) {
                params.dvd_read_compatibility = rc;
            } else if calib.is_some() {
                // C# parity: calibration targets default to Off — byte substitutions speckle
                // solid pattern features and destroy optical calibration contrast.
                params.dvd_read_compatibility = DvdReadCompatibilityMode::Off;
            }

            let loaded = if let Some(ref p) = input {
                Some(load_rgba(p)?)
            } else {
                None
            };
            let (img_slice, w, h) = match &loaded {
                Some((buf, w, h)) => (Some(buf.as_slice()), *w, *h),
                None => (None, 0, 0),
            };

            let cancel = AtomicBool::new(false);
            let opts = GenerationOptions {
                max_sectors: sectors,
                data_directory: data_dir,
                volume_label,
                files_at_outer_ring: files_outer_ring,
                ..Default::default()
            };

            let mut last_pct = -1i32;
            let mut progress_cb = |p: &disc_core::dvd::GenerationProgress| {
                let ip = p.percent as i32;
                if ip >= last_pct + 10 || ip == 100 {
                    last_pct = ip;
                    eprintln!(
                        "[{:3}%] {} ({}/{} секторов, {:.1} МБ/с)",
                        ip, p.stage, p.current_sectors, p.total_sectors, p.speed_mb_s
                    );
                }
            };

            match (fam, calib) {
                (DiscFamily::Dvd, Some(c)) => {
                    let sc = generate_dvd_calibration_iso(
                        &output,
                        c.into(),
                        &params,
                        &opts,
                        &cancel,
                        &mut progress_cb,
                    )?;
                    println!(
                        "Готово: {} ({} секторов, write-safe изменений: {})",
                        output.display(),
                        sc.fill_sectors,
                        sc.compatibility_changes
                    );
                }
                (DiscFamily::Dvd, None) => {
                    let sc = generate_dvd_image_iso(
                        &output,
                        img_slice,
                        w,
                        h,
                        &params,
                        &opts,
                        &cancel,
                        &mut progress_cb,
                    )?;
                    println!(
                        "Готово: {} (LBA {}..{}, write-safe изменений: {})",
                        output.display(),
                        sc.start_lba,
                        sc.start_lba + sc.fill_sectors,
                        sc.compatibility_changes
                    );
                }
                (DiscFamily::Cd, Some(c)) => {
                    if let Some(s) = sectors {
                        params.usable_sectors = s.min(params.total_sectors);
                    }
                    let cue_p = cue.unwrap_or_else(|| output.with_extension("cue"));
                    generate_cd_calibration_disc(
                        &output,
                        Some(&cue_p),
                        c.into(),
                        &params,
                        !no_interleave,
                        &cancel,
                        &mut progress_cb,
                    )?;
                    println!("Готово: {} + {}", output.display(), cue_p.display());
                }
                (DiscFamily::Cd, None) => {
                    if let Some(s) = sectors {
                        params.usable_sectors = s.min(params.total_sectors);
                    }
                    let cue_p = cue.unwrap_or_else(|| output.with_extension("cue"));
                    generate_cd_audio_disc(
                        &output,
                        Some(&cue_p),
                        img_slice,
                        w,
                        h,
                        &params,
                        !no_interleave,
                        &cancel,
                        &mut progress_cb,
                    )?;
                    println!("Готово: {} + {}", output.display(), cue_p.display());
                }
                (DiscFamily::BluRay, _) => {
                    generate_bluray_iso(
                        &output,
                        img_slice,
                        w,
                        h,
                        &params,
                        &opts,
                        &cancel,
                        &mut progress_cb,
                    )?;
                    println!("Готово: {}", output.display());
                }
            }
        }

        Commands::Preview {
            family,
            preset,
            input,
            calib,
            readback,
            output,
            dim,
            no_guides,
            no_deinterleave,
        } => {
            let fam: DiscFamily = family.into();
            let params = resolve_params(fam, preset.as_deref());
            let rgba = if let Some(rb) = readback {
                match fam {
                    DiscFamily::Cd => {
                        render_cd_track_readback(&rb, &params, dim, 64, !no_deinterleave)?
                    }
                    _ => render_dvd_iso_readback(&rb, None, dim, 16)?,
                }
            } else if let Some(c) = calib {
                render_calibration_preview(c.into(), &params, dim, !no_guides)?
            } else if let Some(inp) = input {
                let (buf, w, h) = load_rgba(&inp)?;
                render_design_preview(
                    Some(&buf),
                    w,
                    h,
                    &params,
                    dim,
                    DesignViewMode::Burn,
                    !no_guides,
                )?
            } else {
                render_design_preview(
                    None,
                    0,
                    0,
                    &params,
                    dim,
                    DesignViewMode::Burn,
                    !no_guides,
                )?
            };
            save_rgba_png(&output, &rgba, dim)?;
            println!("Превью сохранено: {}", output.display());
        }

        Commands::Calibrate {
            session,
            coarse_radii,
            circle_points,
        } => {
            if !circle_points.is_empty() {
                let pts: Vec<(f64, f64)> = circle_points
                    .chunks_exact(2)
                    .map(|c| (c[0], c[1]))
                    .collect();
                let fit = fit_circle_pratt(&pts)?;
                println!("{}", serde_json::to_string_pretty(&fit)?);
            } else if !coarse_radii.is_empty() {
                if coarse_radii.len() != 6 {
                    return Err("Передайте ровно 6 радиусов границ B1..B6 от центра к краю".into());
                }
                let base = DiscParameters::default_dvd();
                let edges: Vec<(usize, f64)> =
                    coarse_radii.iter().enumerate().map(|(i, &rv)| (i, rv)).collect();
                let fit = solve_radii_from_coarse_bands(&edges, &base)?;
                println!("{}", serde_json::to_string_pretty(&fit)?);
            } else if let Some(sess_path) = session {
                let sess = CalibrationSession::load(&sess_path)?;
                match sess.pattern {
                    disc_core::CalibrationPattern::Coarse => {
                        let edges: Vec<(usize, f64)> = sess
                            .band_edges
                            .iter()
                            .map(|b| (b.edge, b.radius_mm()))
                            .collect();
                        let fit = solve_radii_from_coarse_bands(&edges, &sess.parameters)?;
                        println!("{}", serde_json::to_string_pretty(&fit)?);
                    }
                    disc_core::CalibrationPattern::Boundary => {
                        let res = disc_core::solver::fit_boundary_curves(
                            &sess.curve_segments,
                            &sess.parameters,
                            0.02,
                        )?;
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    }
                    disc_core::CalibrationPattern::Fine => {
                        let res = disc_core::solver::fit_fine_cross_curves(
                            &sess.curve_segments,
                            &sess.parameters,
                            0.8,
                            true,
                        )?;
                        println!("{}", serde_json::to_string_pretty(&res)?);
                    }
                }
            } else {
                return Err("Укажите --coarse-radii, --circle-points или --session".into());
            }
        }

        Commands::Burn {
            input,
            device,
            family,
            speed,
            exact_speed,
            no_speed_flag,
            fifo_mb,
            eject,
            tool,
            allow_overwrite,
            dry_run,
        } => {
            if let Some(s) = speed {
                if !disc_burn::is_valid_speed(s) {
                    return Err(format!(
                        "Некорректная скорость --speed={}: ожидается конечное число в диапазоне 0.1..=100.0 (например 0.7, 2.4, 3, 4)",
                        s
                    )
                    .into());
                }
            }
            let exec = BurnExecutor::new();
            let policy = if no_speed_flag {
                SpeedPolicy::DriveNativeNoFlag
            } else if let Some(s) = speed {
                if exact_speed || s < 1.0 {
                    SpeedPolicy::Exact(s)
                } else {
                    SpeedPolicy::Custom(s)
                }
            } else {
                SpeedPolicy::OptimalForArt
            };
            let opts = BurnOptions {
                device,
                family: family.into(),
                speed: None,
                speed_policy: policy,
                fifo_mb,
                tool: tool.into(),
                allow_rewritable_overwrite: allow_overwrite,
                force_dvd_compat: false,
                cdrskin_verbose: false,
                eject_after: eject,
                dry_run,
            };
            disc_core::logging::log_info("cli", &format!("Start burn: {}", input.display()));
            exec.execute(&input, &opts, |p| {
                disc_core::logging::log_info("burn", &p.log_line);
                println!("[{:3}%] {}", p.percent, p.log_line);
            })?;
            println!("Запись завершена успешно.");
        }

        Commands::SpeedTest {
            device,
            family,
            mode,
            speed,
            fifo_mb,
            sample_mb,
            max_seconds,
            allow_overwrite,
        } => {
            let cancel = AtomicBool::new(false);
            let opts = PhysicalSpeedProbeOptions {
                device,
                family: family.into(),
                mode: mode.into(),
                target_speed: speed,
                fifo_mb,
                sample_mb,
                max_seconds_per_backend: max_seconds,
                allow_rewritable_overwrite: allow_overwrite,
            };
            let results = run_physical_speed_probe(&opts, &cancel, |p| {
                println!("[{:3}%] {}", p.percent, p.log_line);
            })?;
            println!("\nИтоги физического теста скорости:");
            for entry in results {
                let mark = if entry.recommended { " [РЕКОМЕНДУЕТСЯ]" } else { "" };
                let spd = entry
                    .measured_speed_x
                    .map(|x| format!("{:.2}x", x))
                    .unwrap_or_else(|| "—".into());
                println!("  • {} => {} | {}{}", entry.label, spd, entry.status, mark);
            }
        }
    }
    Ok(())
}
