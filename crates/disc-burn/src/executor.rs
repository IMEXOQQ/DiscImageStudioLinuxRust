use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use disc_core::{DiscError, DiscFamily, Result};
use regex::Regex;

use crate::drive::{find_mount_for_device, probe_media_info, stop_drive_spindle, MediaInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BurnTool {
    Auto,
    Growisofs,
    Cdrskin,
    Xorriso,
}

impl BurnTool {
    pub const ALL: [BurnTool; 4] = [
        BurnTool::Auto,
        BurnTool::Growisofs,
        BurnTool::Cdrskin,
        BurnTool::Xorriso,
    ];

    pub fn label_ru(self) -> &'static str {
        match self {
            BurnTool::Auto => "Авто (growisofs для DVD/BD, cdrskin для CD)",
            BurnTool::Growisofs => "growisofs (dvd+rw-tools)",
            BurnTool::Cdrskin => "cdrskin (libburn)",
            BurnTool::Xorriso => "xorriso (-as cdrecord)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SpeedPolicy {
    /// Balances contrast & speed: picks 4x..8x (or nearest >= 3x) instead of slowest 1x
    OptimalForArt,
    /// Maximum supported media speed
    Fastest,
    /// Minimum supported speed
    Minimum,
    /// Explicit speed (snaps to closest media speed if reported)
    Custom(f64),
    /// Exact manual speed passed verbatim without snapping to reported disc speeds (e.g. 0.7x)
    Exact(f64),
    /// Omit -speed=/speed= flag completely (avoids SET STREAMING 0.7x throttling on some drives)
    DriveNativeNoFlag,
}

impl Default for SpeedPolicy {
    fn default() -> Self {
        Self::OptimalForArt
    }
}

impl SpeedPolicy {
    pub fn label_ru(self) -> String {
        match self {
            SpeedPolicy::OptimalForArt => "Авто (оптим. ~4x-8x для рисунка)".into(),
            SpeedPolicy::Fastest => "Авто (максимальная)".into(),
            SpeedPolicy::Minimum => "Авто (минимальная)".into(),
            SpeedPolicy::Custom(v) => {
                if (v - v.round()).abs() > 0.05 {
                    format!("{:.1}x", v)
                } else {
                    format!("{:.0}x", v)
                }
            }
            SpeedPolicy::Exact(v) => format!("Точная {}x (без округления)", format_speed_value(v)),
            SpeedPolicy::DriveNativeNoFlag => "Без флага -speed= (нативная привода)".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BurnOptions {
    pub device: String,
    pub family: DiscFamily,
    /// Legacy optional integer speed; if Some and speed_policy is OptimalForArt, treated as Custom(n as f64)
    pub speed: Option<u32>,
    pub speed_policy: SpeedPolicy,
    pub tool: BurnTool,
    /// FIFO ring buffer size in MiB for cdrskin/xorriso (`fs=...m`, default 32)
    pub fifo_mb: u32,
    /// Required when overwriting non-blank DVD+RW / DVD-RW / BD-RE / CD-RW
    /// Prevents growisofs exit code 252 ("already carries isofs!") via -use-the-force-luke=tty
    pub allow_rewritable_overwrite: bool,
    /// Pass -dvd-compat only when appropriate (automatically skipped for DVD+RW unless forced)
    pub force_dvd_compat: bool,
    pub eject_after: bool,
    pub dry_run: bool,
}

impl Default for BurnOptions {
    fn default() -> Self {
        Self {
            device: "/dev/sr0".into(),
            family: DiscFamily::Dvd,
            speed: None,
            speed_policy: SpeedPolicy::OptimalForArt,
            tool: BurnTool::Auto,
            fifo_mb: 32,
            allow_rewritable_overwrite: false,
            force_dvd_compat: false,
            eject_after: false,
            dry_run: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BurnProgress {
    pub percent: u32,
    pub log_line: String,
}

#[derive(Debug, Clone)]
pub struct BurnCommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub effective_speed: Option<f64>,
    pub notes: Vec<String>,
}

pub fn is_valid_speed(v: f64) -> bool {
    v.is_finite() && (0.1..=100.0).contains(&v)
}

fn format_speed_value(v: f64) -> String {
    if v < 0.98 || (v - v.round()).abs() > 0.02 {
        if (v * 10.0 - (v * 10.0).round()).abs() > 0.02 {
            format!("{:.2}", v)
        } else {
            format!("{:.1}", v)
        }
    } else {
        format!("{:.0}", v.round())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BurnTelemetrySample {
    pub bytes_written: Option<u64>,
    pub percent: Option<f64>,
    pub speed_x: Option<f64>,
    pub rbu_pct: Option<f64>,
    pub ubu_pct: Option<f64>,
}

/// Parses live growisofs, cdrskin, and xorriso progress telemetry lines:
/// - growisofs: `8126464/4700372992 ( 0.2%) @0.7x, remaining 288:42 RBU 100.0% UBU 33.4%`
/// - cdrskin:   `Track 01:    6 of   32 MB written (fifo 100%) [buf  99%]   3.1x.`
/// - xorriso:   `xorriso : UPDATE :  18.50% done, estimate finish ..., speed = 3.0x`
pub fn parse_burn_telemetry_line(line: &str) -> Option<BurnTelemetrySample> {
    let re_bytes = Regex::new(r"(\d+)/(\d+)\s*\(\s*(\d+(?:\.\d+)?)%\)").ok()?;
    let re_cdr_mb = Regex::new(r"(\d+(?:\.\d+)?)\s+of\s+(\d+(?:\.\d+)?)\s+MB").ok()?;
    let re_done_pct = Regex::new(r"(\d+(?:\.\d+)?)\s*%\s+done").ok()?;
    let re_spd = Regex::new(r"(?i)(?:@\s*|speed\s*=\s*|\]\s+|%\)\s+)(\d+(?:\.\d+)?)\s*x(?:[a-z]*\b)").ok()?;
    let re_rbu = Regex::new(r"(?i)(?:RBU\s+|fifo\s+)(\d+(?:\.\d+)?)%").ok()?;
    let re_ubu = Regex::new(r"(?i)(?:UBU\s+|buf\s+)(\d+(?:\.\d+)?)%").ok()?;

    let (bytes_written, percent) = if let Some(c) = re_bytes.captures(line) {
        (c[1].parse::<u64>().ok(), c[3].parse::<f64>().ok())
    } else if let Some(c) = re_cdr_mb.captures(line) {
        let cur_mb = c[1].parse::<f64>().ok();
        let tot_mb = c[2].parse::<f64>().ok();
        let bytes = cur_mb.map(|m| (m * 1_048_576.0).round() as u64);
        let pct = match (cur_mb, tot_mb) {
            (Some(a), Some(b)) if b > 0.0 => Some((a / b * 100.0).clamp(0.0, 100.0)),
            _ => None,
        };
        (bytes, pct)
    } else if let Some(c) = re_done_pct.captures(line) {
        (None, c[1].parse::<f64>().ok())
    } else {
        (None, None)
    };
    let speed_x = re_spd.captures(line).and_then(|c| c[1].parse::<f64>().ok());
    let rbu_pct = re_rbu.captures(line).and_then(|c| c[1].parse::<f64>().ok());
    let ubu_pct = re_ubu.captures(line).and_then(|c| c[1].parse::<f64>().ok());

    if bytes_written.is_none() && speed_x.is_none() && rbu_pct.is_none() && ubu_pct.is_none() && percent.is_none() {
        return None;
    }
    Some(BurnTelemetrySample {
        bytes_written,
        percent,
        speed_x,
        rbu_pct,
        ubu_pct,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpeedAnalysisReport {
    pub median_speed_x: f64,
    pub max_speed_x: f64,
    pub mean_ubu_pct: Option<f64>,
    pub throttled: bool,
    pub diagnosis: String,
    pub recommended_tool: BurnTool,
    pub recommended_policy: SpeedPolicy,
}

pub fn analyze_burn_speed_profile(
    requested_speed: Option<f64>,
    samples: &[BurnTelemetrySample],
    media: Option<&MediaInfo>,
    tool_used: BurnTool,
) -> SpeedAnalysisReport {
    let mut speeds: Vec<f64> = samples
        .iter()
        .filter_map(|s| s.speed_x)
        .filter(|&v| v > 0.05)
        .collect();
    speeds.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median_speed_x = if speeds.is_empty() {
        0.0
    } else {
        speeds[speeds.len() / 2]
    };
    let max_speed_x = speeds.last().copied().unwrap_or(0.0);

    let ubus: Vec<f64> = samples.iter().filter_map(|s| s.ubu_pct).collect();
    let mean_ubu_pct = if ubus.is_empty() {
        None
    } else {
        Some(ubus.iter().sum::<f64>() / ubus.len() as f64)
    };

    let req = requested_speed.unwrap_or(3.0);
    let throttled = req >= 2.0 && !speeds.is_empty() && median_speed_x <= (req * 0.45).max(0.85);

    let bg_suspended = media
        .and_then(|m| m.bg_format_status.as_deref())
        .map(|s| s.eq_ignore_ascii_case("suspended"))
        .unwrap_or(false);

    let (diagnosis, recommended_tool, recommended_policy) = if throttled {
        if bg_suspended {
            (
                format!(
                    "Обнаружена просадка скорости: запрошено {:.1}x, фактически {:.2}x. Причина: BG Format: suspended (синхронный de-icing DVD+RW). Выполните «Быстрое форматирование RW» или переключитесь на cdrskin.",
                    req, median_speed_x
                ),
                BurnTool::Cdrskin,
                SpeedPolicy::Custom(req),
            )
        } else if matches!(tool_used, BurnTool::Auto | BurnTool::Growisofs) {
            (
                format!(
                    "Просадка скорости ({:.1}x -> {:.2}x) в growisofs. Частая причина на Linux — дескриптор SET STREAMING при -speed={:.1}. Рекомендуется cdrskin (fs=64m) или режим «Без флага -speed=».",
                    req, median_speed_x, req
                ),
                BurnTool::Cdrskin,
                SpeedPolicy::DriveNativeNoFlag,
            )
        } else {
            (
                format!(
                    "Заниженная фактическая скорость {:.2}x при запросе {:.1}x (проверьте USB-переходник, буфер UBU={:?} и опрос udisks2).",
                    median_speed_x, req, mean_ubu_pct
                ),
                BurnTool::Xorriso,
                SpeedPolicy::DriveNativeNoFlag,
            )
        }
    } else {
        (
            format!("Скорость стабильна: медиана {:.2}x (пик {:.2}x).", median_speed_x, max_speed_x),
            tool_used,
            requested_speed.map(SpeedPolicy::Custom).unwrap_or(SpeedPolicy::OptimalForArt),
        )
    };

    SpeedAnalysisReport {
        median_speed_x,
        max_speed_x,
        mean_ubu_pct,
        throttled,
        diagnosis,
        recommended_tool,
        recommended_policy,
    }
}

#[derive(Debug, Clone)]
pub struct BackendBenchmarkEntry {
    pub label: String,
    pub tool: BurnTool,
    pub speed_policy: SpeedPolicy,
    pub fifo_mb: u32,
    pub command_preview: String,
    pub status: String,
    pub measured_speed_x: Option<f64>,
    pub recommended: bool,
}

/// Runs a safe preflight & dry/command capability benchmark across Linux burning backends
/// (`growisofs -speed`, `growisofs` without `-speed=`, `cdrskin fs=64m`, `xorriso`),
/// flagging `de-icing` / drive-speed risks without risking media damage.
pub fn benchmark_burn_backends(
    image_path: &Path,
    device: &str,
    family: DiscFamily,
    media: Option<&MediaInfo>,
    target_speed: f64,
    allow_rw_overwrite: bool,
) -> Vec<BackendBenchmarkEntry> {
    let explicit_pol = if target_speed < 1.0 {
        SpeedPolicy::Exact(target_speed)
    } else {
        SpeedPolicy::Custom(target_speed)
    };
    let candidates = [
        ("growisofs (явная скорость)", BurnTool::Growisofs, explicit_pol, 32u32),
        ("growisofs (без -speed=, обход SET STREAMING 0.7x)", BurnTool::Growisofs, SpeedPolicy::DriveNativeNoFlag, 32u32),
        ("cdrskin (libburn, FIFO 64M)", BurnTool::Cdrskin, explicit_pol, 64u32),
        ("xorriso (-as cdrecord, FIFO 64M)", BurnTool::Xorriso, explicit_pol, 64u32),
    ];

    let bg_suspended = media
        .and_then(|m| m.bg_format_status.as_deref())
        .map(|s| s.eq_ignore_ascii_case("suspended"))
        .unwrap_or(false);

    let mut out = Vec::with_capacity(candidates.len());
    for (label, tool, policy, fifo_mb) in candidates {
        let opts = BurnOptions {
            device: device.to_string(),
            family,
            speed: None,
            speed_policy: policy,
            tool,
            fifo_mb,
            allow_rewritable_overwrite: allow_rw_overwrite,
            force_dvd_compat: false,
            eject_after: false,
            dry_run: true,
        };
        let spec = build_burn_command(image_path, &opts, media);
        let available = which_exists(&spec.program);
        let (status, recommended) = if !available {
            (format!("Утилита {} не найдена в PATH", spec.program), false)
        } else if bg_suspended && tool == BurnTool::Growisofs {
            ("BG Format: suspended — возможна просадка до 0.7x (нужен de-icing)".into(), false)
        } else if tool == BurnTool::Cdrskin {
            ("Готов (обходит SET STREAMING баг growisofs, FIFO 64M)".into(), true)
        } else if policy == SpeedPolicy::DriveNativeNoFlag {
            ("Готов (привод сам выбирает нативную скорость без SET STREAMING)".into(), bg_suspended)
        } else {
            ("Готов".into(), !bg_suspended && tool == BurnTool::Growisofs)
        };
        out.push(BackendBenchmarkEntry {
            label: label.to_string(),
            tool,
            speed_policy: policy,
            fifo_mb,
            command_preview: format!("{} {}", spec.program, spec.args.join(" ")),
            status,
            measured_speed_x: spec.effective_speed,
            recommended,
        });
    }
    out
}

fn which_exists(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

pub fn base_1x_bytes_per_sec(family: DiscFamily) -> f64 {
    match family {
        DiscFamily::Cd => 153_600.0,
        DiscFamily::Dvd => 1_385_000.0,
        DiscFamily::BluRay => 4_495_500.0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhysicalProbeMode {
    /// Safely measures sequential physical read throughput from non-blank media without writing.
    ReadRate,
    /// Laser-off simulation (`-dummy`) in cdrskin / xorriso without altering media.
    SimulateDummy,
    /// Short real write probe (~16-24 MiB) strictly on rewritable media (RW/RE) with explicit overwrite permission.
    RewritableWriteTest,
}

impl PhysicalProbeMode {
    pub const ALL: [PhysicalProbeMode; 3] = [
        PhysicalProbeMode::SimulateDummy,
        PhysicalProbeMode::ReadRate,
        PhysicalProbeMode::RewritableWriteTest,
    ];

    pub fn label_ru(self) -> &'static str {
        match self {
            PhysicalProbeMode::SimulateDummy => "Симуляция лазера (-dummy, без записи)",
            PhysicalProbeMode::ReadRate => "Тест чтения с привода (безопасно)",
            PhysicalProbeMode::RewritableWriteTest => "Живой тест записи на RW (~20 МБ)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PhysicalSpeedProbeOptions {
    pub device: String,
    pub family: DiscFamily,
    pub mode: PhysicalProbeMode,
    pub target_speed: f64,
    pub fifo_mb: u32,
    pub sample_mb: u32,
    pub max_seconds_per_backend: u64,
    pub allow_rewritable_overwrite: bool,
}

impl Default for PhysicalSpeedProbeOptions {
    fn default() -> Self {
        Self {
            device: "/dev/sr0".into(),
            family: DiscFamily::Dvd,
            mode: PhysicalProbeMode::SimulateDummy,
            target_speed: 3.0,
            fifo_mb: 64,
            sample_mb: 24,
            max_seconds_per_backend: 16,
            allow_rewritable_overwrite: false,
        }
    }
}

struct TempProbeFileGuard(PathBuf);
impl Drop for TempProbeFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn create_probe_iso_file(path: &Path, size_mb: u32) -> Result<()> {
    let total_bytes = (size_mb.clamp(4, 128) as usize) * 1024 * 1024;
    let mut f = File::create(path)?;
    let mut header = vec![0u8; 64 * 1024];
    // Minimal Primary Volume Descriptor signature at sector 16 (offset 32768) so growisofs/xorriso accepts it cleanly
    header[32768] = 1;
    header[32769..32774].copy_from_slice(b"CD001");
    header[32775] = 1;
    f.write_all(&header)?;
    let zero_chunk = vec![0u8; 64 * 1024];
    let mut written = header.len();
    while written < total_bytes {
        let chunk = (total_bytes - written).min(zero_chunk.len());
        f.write_all(&zero_chunk[..chunk])?;
        written += chunk;
    }
    f.flush()?;
    Ok(())
}

/// Configures `cmd` into its own Unix process group so cancellation can cleanly terminate
/// the burner tool and all child pipelines (`mkisofs`/`genisoimage`/`builtin_dd`).
pub fn configure_isolated_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
    }
}

/// Gracefully interrupts and stops an entire child process group (`SIGINT` -> `SIGTERM` -> `SIGKILL`),
/// then waits for exit so `/dev/sr*` handles are released before stopping the spindle.
pub fn terminate_child_process_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as libc::pid_t;
        if pid > 0 {
            let pgid = -pid;
            let group_alive = |child: &mut Child| -> bool {
                let _ = child.try_wait();
                unsafe { libc::kill(pgid, 0) == 0 }
            };

            unsafe {
                libc::kill(pgid, libc::SIGINT);
            }
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(1200) {
                if !group_alive(child) {
                    let _ = child.wait();
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            unsafe {
                libc::kill(pgid, libc::SIGTERM);
            }
            let start_term = Instant::now();
            while start_term.elapsed() < Duration::from_millis(1200) {
                if !group_alive(child) {
                    let _ = child.wait();
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            unsafe {
                libc::kill(pgid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn terminate_and_stop_drive(
    child: &mut Child,
    device: &Path,
    reason_log: &str,
    on_log: &mut dyn FnMut(String),
) {
    on_log(reason_log.to_string());
    terminate_child_process_group(child);
    if device.exists() {
        match stop_drive_spindle(device) {
            Ok(()) => on_log(format!(
                "Шпиндель привода {} остановлен (CDROMSTOP).",
                device.display()
            )),
            Err(e) => on_log(format!("[WARN] Не удалось явно остановить мотор: {}", e)),
        }
    }
}

pub fn build_probe_command_spec(
    probe_path: &Path,
    opts: &PhysicalSpeedProbeOptions,
    media: Option<&MediaInfo>,
    tool: BurnTool,
    policy: SpeedPolicy,
    fifo_mb: u32,
) -> BurnCommandSpec {
    // CRITICAL: SimulateDummy MUST NEVER request blank=as_needed overwrite!
    let is_non_blank = media.map(|m| !m.is_blank).unwrap_or(false);
    let allow_rw = match opts.mode {
        PhysicalProbeMode::SimulateDummy | PhysicalProbeMode::ReadRate => false,
        PhysicalProbeMode::RewritableWriteTest => opts.allow_rewritable_overwrite || is_non_blank,
    };
    let burn_opts = BurnOptions {
        device: opts.device.clone(),
        family: opts.family,
        speed: None,
        speed_policy: policy,
        tool,
        fifo_mb,
        allow_rewritable_overwrite: allow_rw,
        force_dvd_compat: false,
        eject_after: false,
        dry_run: false,
    };
    let mut spec = build_burn_command(probe_path, &burn_opts, media);
    if opts.mode == PhysicalProbeMode::SimulateDummy {
        if spec.program == "cdrskin" {
            spec.args.insert(0, "-dummy".into());
        } else if spec.program == "xorriso" {
            spec.args.insert(2, "-dummy".into());
        } else if spec.program == "growisofs" {
            spec.args.insert(0, "-use-the-force-luke=dummy".into());
        }
    }
    spec
}

/// Physically probes actual drive throughput on hardware (`ReadRate`, `-dummy` laser simulation,
/// or short bounded live test on RW media), returning measured `Nx` speeds per backend.
pub fn run_physical_speed_probe<F>(
    opts: &PhysicalSpeedProbeOptions,
    cancel_flag: &AtomicBool,
    mut on_progress: F,
) -> Result<Vec<BackendBenchmarkEntry>>
where
    F: FnMut(&BurnProgress),
{
    let target_speed = if is_valid_speed(opts.target_speed) {
        opts.target_speed
    } else {
        return Err(DiscError::InvalidParameters(format!(
            "Некорректная целевая скорость теста: {} (ожидается 0.1..100x)",
            opts.target_speed
        )));
    };

    let dev_path = Path::new(&opts.device);
    if !dev_path.exists() {
        return Err(DiscError::DeviceNotFound(format!(
            "Устройство '{}' не найдено. Подключите привод для физического теста.",
            opts.device
        )));
    }
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    if let Some(mnt) = find_mount_for_device(&mounts, dev_path) {
        return Err(DiscError::BurnFailed(format!(
            "Привод {} смонтирован в '{}'. Нажмите «Отмонтировать» перед физическим тестом.",
            opts.device, mnt
        )));
    }

    let media = probe_media_info(dev_path);
    if !media.present {
        return Err(DiscError::BurnFailed(format!(
            "В приводе {} не обнаружен диск. Вставьте диск для теста скорости.",
            opts.device
        )));
    }

    let base_1x = base_1x_bytes_per_sec(opts.family);

    // 1. Non-destructive sequential read speed test
    if opts.mode == PhysicalProbeMode::ReadRate {
        if media.is_blank {
            return Err(DiscError::BurnFailed(
                "На чистом диске нет записанных данных для теста чтения. Выберите режим «Симуляция (-dummy)» или «Живой тест на RW».".into(),
            ));
        }
        on_progress(&BurnProgress {
            percent: 5,
            log_line: format!(
                "Физический тест чтения {} (до {} МиБ / {} сек)...",
                opts.device, opts.sample_mb, opts.max_seconds_per_backend
            ),
        });
        let mut f = File::open(dev_path).map_err(|e| {
            DiscError::BurnFailed(format!("Не удалось открыть {} для чтения: {}", opts.device, e))
        })?;
        let mut buf = vec![0u8; 1024 * 1024];
        let max_bytes = (opts.sample_mb.clamp(8, 128) as u64) * 1024 * 1024;
        let max_dur = Duration::from_secs(opts.max_seconds_per_backend.clamp(3, 30));
        let start = Instant::now();
        let mut warmup_mark: Option<(Instant, u64)> = None;
        let mut total_read = 0u64;

        while total_read < max_bytes && start.elapsed() < max_dur {
            if cancel_flag.load(Ordering::SeqCst) {
                let _ = stop_drive_spindle(dev_path);
                return Err(DiscError::Cancelled);
            }
            match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    total_read += n as u64;
                    if warmup_mark.is_none() && start.elapsed() >= Duration::from_millis(500) {
                        warmup_mark = Some((Instant::now(), total_read));
                    }
                    let pct = ((total_read as f64 / max_bytes as f64) * 90.0).clamp(5.0, 95.0) as u32;
                    on_progress(&BurnProgress {
                        percent: pct,
                        log_line: format!("Прочитано {:.1} МиБ...", total_read as f64 / 1_048_576.0),
                    });
                }
                Err(e) => {
                    let _ = stop_drive_spindle(dev_path);
                    return Err(DiscError::BurnFailed(format!("Ошибка чтения привода: {}", e)));
                }
            }
        }
        drop(f);
        let _ = stop_drive_spindle(dev_path);

        let (dt, bytes_eval) = if let Some((t0, b0)) = warmup_mark {
            let elapsed = t0.elapsed().as_secs_f64();
            if elapsed > 0.3 && total_read > b0 {
                (elapsed, (total_read - b0) as f64)
            } else {
                (start.elapsed().as_secs_f64().max(0.1), total_read as f64)
            }
        } else {
            (start.elapsed().as_secs_f64().max(0.1), total_read as f64)
        };
        let mb_s = bytes_eval / dt / 1_000_000.0;
        let nx = (bytes_eval / dt) / base_1x;
        let msg = format!(
            "Физическое чтение ({:.1} МиБ за {:.1}с): {:.2}x ({:.2} MB/s)",
            total_read as f64 / 1_048_576.0,
            dt,
            nx,
            mb_s
        );
        on_progress(&BurnProgress {
            percent: 100,
            log_line: msg.clone(),
        });
        return Ok(vec![BackendBenchmarkEntry {
            label: "Физическое чтение с диска".into(),
            tool: BurnTool::Auto,
            speed_policy: SpeedPolicy::Custom(target_speed),
            fifo_mb: opts.fifo_mb,
            command_preview: format!("read {}", opts.device),
            status: msg,
            measured_speed_x: Some(nx),
            recommended: nx >= target_speed * 0.8,
        }]);
    }

    // 2. Write / Dummy-burn probe safety checks
    if opts.mode == PhysicalProbeMode::RewritableWriteTest {
        if !media.is_rewritable {
            return Err(DiscError::BurnFailed(format!(
                "Носитель {} однократный — живой тест записи заблокирован для защиты болванки. Используйте «Симуляция (-dummy)» или «Тест чтения».",
                media.media_type
            )));
        }
        if !opts.allow_rewritable_overwrite {
            return Err(DiscError::BurnFailed(
                "Включите «Перезапись RW (-tty)» в чеклисте/настройках для подтверждения живого теста на RW.".into(),
            ));
        }
    }

    let sample_mb = opts.sample_mb.clamp(8, 64);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_iso = std::env::temp_dir().join(format!(
        "dis_speed_probe_{}_{}_{}.iso",
        std::process::id(),
        nanos,
        opts.family.label()
    ));
    let _guard = TempProbeFileGuard(tmp_iso.clone());
    on_progress(&BurnProgress {
        percent: 2,
        log_line: format!("Подготовка временного буфера ({} МиБ)...", sample_mb),
    });
    create_probe_iso_file(&tmp_iso, sample_mb)?;

    let fifo = opts.fifo_mb.clamp(16, 256);
    let candidates: Vec<(&str, BurnTool, SpeedPolicy, u32)> = match opts.mode {
        PhysicalProbeMode::SimulateDummy => {
            if opts.family == DiscFamily::Cd {
                vec![
                    ("cdrskin -dummy (FIFO)", BurnTool::Cdrskin, SpeedPolicy::Exact(target_speed), fifo),
                    ("cdrskin -dummy (нативная без speed=)", BurnTool::Cdrskin, SpeedPolicy::DriveNativeNoFlag, fifo),
                    ("xorriso -dummy (FIFO)", BurnTool::Xorriso, SpeedPolicy::Exact(target_speed), fifo),
                ]
            } else {
                vec![
                    ("growisofs -dummy (точная скорость)", BurnTool::Growisofs, SpeedPolicy::Exact(target_speed), fifo),
                    ("cdrskin -dummy (FIFO)", BurnTool::Cdrskin, SpeedPolicy::Exact(target_speed), fifo),
                    ("cdrskin -dummy (нативная без speed=)", BurnTool::Cdrskin, SpeedPolicy::DriveNativeNoFlag, fifo),
                    ("xorriso -dummy (FIFO)", BurnTool::Xorriso, SpeedPolicy::Exact(target_speed), fifo),
                ]
            }
        }
        PhysicalProbeMode::RewritableWriteTest => {
            if opts.family == DiscFamily::Cd {
                vec![
                    ("cdrskin (libburn, FIFO)", BurnTool::Cdrskin, SpeedPolicy::Exact(target_speed), fifo),
                    ("cdrskin (нативная без speed=)", BurnTool::Cdrskin, SpeedPolicy::DriveNativeNoFlag, fifo),
                    ("xorriso (-as cdrecord, FIFO)", BurnTool::Xorriso, SpeedPolicy::Exact(target_speed), fifo),
                ]
            } else {
                vec![
                    ("growisofs (явная -speed=)", BurnTool::Growisofs, SpeedPolicy::Exact(target_speed), fifo),
                    ("growisofs (без -speed=)", BurnTool::Growisofs, SpeedPolicy::DriveNativeNoFlag, fifo),
                    ("cdrskin (libburn, FIFO)", BurnTool::Cdrskin, SpeedPolicy::Exact(target_speed), fifo),
                    ("xorriso (-as cdrecord, FIFO)", BurnTool::Xorriso, SpeedPolicy::Exact(target_speed), fifo),
                ]
            }
        }
        PhysicalProbeMode::ReadRate => unreachable!(),
    };

    let total_cands = candidates.len();
    let max_dur = Duration::from_secs(opts.max_seconds_per_backend.clamp(6, 45));
    let mut results = Vec::with_capacity(total_cands);

    for (idx, (label, tool, policy, cand_fifo)) in candidates.into_iter().enumerate() {
        if cancel_flag.load(Ordering::SeqCst) {
            let _ = stop_drive_spindle(dev_path);
            return Err(DiscError::Cancelled);
        }

        let live_media = probe_media_info(dev_path);
        let spec = build_probe_command_spec(
            &tmp_iso,
            opts,
            Some(&live_media),
            tool,
            policy,
            cand_fifo,
        );
        let cmd_preview = format!("{} {}", spec.program, spec.args.join(" "));
        let base_pct = ((idx as f64 / total_cands as f64) * 100.0) as u32;

        if !which_exists(&spec.program) {
            results.push(BackendBenchmarkEntry {
                label: label.into(),
                tool,
                speed_policy: policy,
                fifo_mb: cand_fifo,
                command_preview: cmd_preview,
                status: format!("Утилита {} не установлена", spec.program),
                measured_speed_x: None,
                recommended: false,
            });
            continue;
        }

        on_progress(&BurnProgress {
            percent: base_pct,
            log_line: format!("[{}/{}] Тест {}: {}", idx + 1, total_cands, label, cmd_preview),
        });

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_isolated_process_group(&mut cmd);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                results.push(BackendBenchmarkEntry {
                    label: label.into(),
                    tool,
                    speed_policy: policy,
                    fifo_mb: cand_fifo,
                    command_preview: cmd_preview,
                    status: format!("Ошибка запуска: {}", e),
                    measured_speed_x: None,
                    recommended: false,
                });
                continue;
            }
        };

        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let mut t_out = Some(spawn_line_reader(stdout, tx.clone()));
        let mut t_err = Some(spawn_line_reader(stderr, tx));

        let probe_start = Instant::now();
        let mut telemetry_speeds = Vec::new();
        let mut bytes_samples: Vec<(Instant, u64)> = Vec::new();
        let mut logs = Vec::new();
        let mut timed_out_bounded = false;
        let mut already_stopped_spindle = false;

        loop {
            if cancel_flag.load(Ordering::SeqCst) {
                terminate_and_stop_drive(
                    &mut child,
                    dev_path,
                    "Физический тест скорости прерван пользователем — остановка привода...",
                    &mut |msg| {
                        on_progress(&BurnProgress {
                            percent: base_pct,
                            log_line: msg,
                        });
                    },
                );
                if let Some(h) = t_out.take() {
                    let _ = h.join();
                }
                if let Some(h) = t_err.take() {
                    let _ = h.join();
                }
                return Err(DiscError::Cancelled);
            }

            let elapsed = probe_start.elapsed();
            if (elapsed >= max_dur && telemetry_speeds.len() >= 2)
                || elapsed >= max_dur + Duration::from_secs(6)
            {
                timed_out_bounded = true;
                let msg = if telemetry_speeds.len() >= 2 {
                    format!(
                        "Ограничение окна замера ({}с): остановка теста и фиксация скорости...",
                        max_dur.as_secs()
                    )
                } else {
                    "Таймаут ответа привода в тесте скорости — остановка...".into()
                };
                terminate_and_stop_drive(&mut child, dev_path, &msg, &mut |m| {
                    on_progress(&BurnProgress {
                        percent: base_pct + 10,
                        log_line: m,
                    });
                });
                already_stopped_spindle = true;
                break;
            }

            match rx.recv_timeout(Duration::from_millis(120)) {
                Ok(line) => {
                    if let Some(smp) = parse_burn_telemetry_line(&line) {
                        if let Some(sx) = smp.speed_x {
                            if sx > 0.05 {
                                telemetry_speeds.push(sx);
                            }
                        }
                        if let Some(bw) = smp.bytes_written {
                            bytes_samples.push((Instant::now(), bw));
                        }
                    }
                    logs.push(line.clone());
                    on_progress(&BurnProgress {
                        percent: (base_pct + 12).min(98),
                        log_line: format!("[{}] {}", spec.program, line),
                    });
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Ok(Some(_)) = child.try_wait() {
                        if let Some(h) = t_out.take() {
                            let _ = h.join();
                        }
                        if let Some(h) = t_err.take() {
                            let _ = h.join();
                        }
                        while let Ok(rem) = rx.try_recv() {
                            if let Some(smp) = parse_burn_telemetry_line(&rem) {
                                if let Some(sx) = smp.speed_x {
                                    if sx > 0.05 {
                                        telemetry_speeds.push(sx);
                                    }
                                }
                                if let Some(bw) = smp.bytes_written {
                                    bytes_samples.push((Instant::now(), bw));
                                }
                            }
                            logs.push(rem);
                        }
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        let status_exit = child.wait();
        if let Some(h) = t_out.take() {
            let _ = h.join();
        }
        if let Some(h) = t_err.take() {
            let _ = h.join();
        }
        if !already_stopped_spindle {
            let _ = stop_drive_spindle(dev_path);
        }

        let combined_low = logs.join("\n").to_ascii_lowercase();
        let dummy_unsupported = opts.mode == PhysicalProbeMode::SimulateDummy
            && (combined_low.contains("cannot do dummy")
                || combined_low.contains("dummy write")
                || combined_low.contains("not supported")
                || combined_low.contains("failure: simulation"));

        // Prefer drive-reported @Nx median (skipping initial ramp-up sample if >2); fallback to wall-clock bytes delta
        let measured_x = if telemetry_speeds.len() >= 3 {
            let mut tail = telemetry_speeds[1..].to_vec();
            tail.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            Some(tail[tail.len() / 2])
        } else if !telemetry_speeds.is_empty() {
            telemetry_speeds.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            Some(telemetry_speeds[telemetry_speeds.len() / 2])
        } else if bytes_samples.len() >= 2 {
            let (t0, b0) = bytes_samples[0];
            let (t1, b1) = bytes_samples[bytes_samples.len() - 1];
            let dt = t1.duration_since(t0).as_secs_f64();
            if dt > 0.5 && b1 > b0 {
                Some(((b1 - b0) as f64 / dt) / base_1x)
            } else {
                None
            }
        } else {
            None
        };

        let status_str = if dummy_unsupported {
            "Прошивка привода не поддерживает -dummy для этого диска — используйте RW-тест или Чтение".into()
        } else if let Some(mx) = measured_x {
            let throttled = target_speed >= 2.0 && mx <= (target_speed * 0.50).max(0.85);
            if throttled {
                format!(
                    "Факт: {:.2}x (просадка при запросе {:.1}x!{})",
                    mx,
                    target_speed,
                    if timed_out_bounded { ", срез по таймеру" } else { "" }
                )
            } else {
                format!(
                    "Факт: {:.2}x (цель {:.1}x — стабильно{})",
                    mx,
                    target_speed,
                    if timed_out_bounded { ", срез по таймеру" } else { "" }
                )
            }
        } else {
            let code_ok = status_exit.as_ref().map(|s| s.success()).unwrap_or(false);
            if code_ok {
                "Завершено, но утилита не вывела @Nx телеметрию (слишком малый объём)".into()
            } else {
                let tail = logs.last().cloned().unwrap_or_else(|| "нет вывода".into());
                format!("Ошибка пробы: {}", tail)
            }
        };

        results.push(BackendBenchmarkEntry {
            label: label.into(),
            tool,
            speed_policy: policy,
            fifo_mb: cand_fifo,
            command_preview: cmd_preview,
            status: status_str,
            measured_speed_x: measured_x,
            recommended: false,
        });
    }

    // Recommend closest to requested speed when explicitly testing sub-1.5x; otherwise fastest non-throttled backend
    let best_idx_opt = if target_speed < 1.5 {
        results
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.measured_speed_x.map(|sx| (i, (sx - target_speed).abs())))
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
    } else {
        results
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.measured_speed_x.map(|sx| (i, sx)))
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
    };
    if let Some(best_idx) = best_idx_opt {
        results[best_idx].recommended = true;
    }

    on_progress(&BurnProgress {
        percent: 100,
        log_line: "Физический тест скорости завершён, шпиндель привода остановлен.".into(),
    });
    Ok(results)
}

/// Builds the exact command line for the target disc, media state, and burner tool.
/// Specifically prevents growisofs exit code 252 pitfalls:
/// - Adds `-use-the-force-luke=notray` (avoids tray reload errors)
/// - Adds `-use-the-force-luke=tty` when `allow_rewritable_overwrite` is true (prevents non-TTY FATAL on DVD+RW with existing isofs!)
/// - Avoids `-dvd-compat` on DVD+RW unless forced
/// - Snaps requested speed to media's reported `supported_speeds` instead of forcing unsupported e.g. `-speed=2`
pub fn build_burn_command(
    image_path: &Path,
    options: &BurnOptions,
    media: Option<&MediaInfo>,
) -> BurnCommandSpec {
    let mut notes = Vec::new();
    let img_str = image_path.to_string_lossy().to_string();
    let is_cue = image_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("cue"))
        .unwrap_or(false);
    let is_wav = image_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(false);
    let is_iso = image_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("iso"))
        .unwrap_or(false);

    let effective_tool = match options.tool {
        BurnTool::Auto => {
            if options.family == DiscFamily::Cd || is_cue || is_wav {
                BurnTool::Cdrskin
            } else {
                BurnTool::Growisofs
            }
        }
        other => other,
    };

    // Determine optimal/supported speed
    let supported_f64: Vec<f64> = media
        .map(|m| {
            if !m.supported_speeds_f64.is_empty() {
                m.supported_speeds_f64.clone()
            } else {
                m.supported_speeds.iter().map(|&s| s as f64).collect()
            }
        })
        .unwrap_or_default();

    let effective_policy = match (options.speed, options.speed_policy) {
        (Some(s), SpeedPolicy::OptimalForArt) => SpeedPolicy::Custom(s as f64),
        (_, p) => p,
    };

    let effective_speed = match effective_policy {
        SpeedPolicy::DriveNativeNoFlag => {
            notes.push("Скорость не форсируется (-speed= отключён): привод работает в нативном режиме".into());
            None
        }
        SpeedPolicy::Minimum => {
            if let Some(&min_spd) = supported_f64.first() {
                notes.push(format!("Выбрана минимальная скорость: {}x", format_speed_value(min_spd)));
                Some(min_spd)
            } else {
                None
            }
        }
        SpeedPolicy::Fastest => {
            if let Some(&max_spd) = supported_f64.last() {
                notes.push(format!("Выбрана максимальная скорость: {}x", format_speed_value(max_spd)));
                Some(max_spd)
            } else {
                None
            }
        }
        SpeedPolicy::OptimalForArt => {
            if !supported_f64.is_empty() {
                // Pick nearest speed to 4.0..6.0x (avoiding 1x crawl unless media max is < 2x)
                let target = if options.family == DiscFamily::Cd { 8.0 } else { 4.0 };
                let best = *supported_f64
                    .iter()
                    .min_by(|a, b| {
                        (*a - target)
                            .abs()
                            .partial_cmp(&(*b - target).abs())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap();
                notes.push(format!(
                    "Выбрана оптимальная скорость для рисунка: {}x",
                    format_speed_value(best)
                ));
                Some(best)
            } else {
                None
            }
        }
        SpeedPolicy::Exact(req) => {
            if !is_valid_speed(req) {
                notes.push(format!(
                    "Игнорирована некорректная точная скорость ({:?}, ожидается 0.1..100x); флаг скорости пропущен",
                    req
                ));
                None
            } else {
                notes.push(format!(
                    "Передана точная ручная скорость {}x (без подгонки к списку диска)",
                    format_speed_value(req)
                ));
                Some(req)
            }
        }
        SpeedPolicy::Custom(req) => {
            if !is_valid_speed(req) {
                notes.push(format!(
                    "Игнорирована некорректная скорость ({:?}, ожидается 0.1..100x); флаг скорости пропущен",
                    req
                ));
                None
            } else if supported_f64.is_empty() || supported_f64.iter().any(|&s| (s - req).abs() < 0.08) {
                Some(req)
            } else {
                let nearest = *supported_f64
                    .iter()
                    .min_by(|a, b| {
                        (*a - req)
                            .abs()
                            .partial_cmp(&(*b - req).abs())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap();
                notes.push(format!(
                    "Запрошенная скорость {}x не поддерживается носителем ({:?}); скорректировано до {}x",
                    format_speed_value(req),
                    supported_f64,
                    format_speed_value(nearest)
                ));
                Some(nearest)
            }
        }
    };

    let fifo_mb = if options.fifo_mb == 0 { 32 } else { options.fifo_mb.clamp(8, 256) };

    let is_plus_rw = media
        .map(|m| m.media_type.to_ascii_uppercase().contains("DVD+RW"))
        .unwrap_or(false);
    let is_rewritable = media.map(|m| m.is_rewritable).unwrap_or(false);
    let has_existing = media.map(|m| m.present && !m.is_blank).unwrap_or(false);

    match effective_tool {
        BurnTool::Growisofs | BurnTool::Auto => {
            let mut args = vec!["-use-the-force-luke=notray".to_string()];
            if options.allow_rewritable_overwrite || (is_rewritable && has_existing) {
                if options.allow_rewritable_overwrite {
                    args.push("-use-the-force-luke=tty".to_string());
                    notes.push("Включён флаг -use-the-force-luke=tty для перезаписи RW без ошибки 252".into());
                }
            }
            if options.force_dvd_compat || (!is_plus_rw && options.family == DiscFamily::Dvd) {
                args.push("-dvd-compat".to_string());
            }
            if let Some(spd) = effective_speed {
                args.push(format!("-speed={}", format_speed_value(spd)));
            }
            args.push("-Z".to_string());
            args.push(format!("{}={}", options.device, img_str));
            BurnCommandSpec {
                program: "growisofs".into(),
                args,
                effective_speed,
                notes,
            }
        }
        BurnTool::Cdrskin => {
            let mut args = vec![format!("dev={}", options.device)];
            if let Some(spd) = effective_speed {
                args.push(format!("speed={}", format_speed_value(spd)));
            }
            args.push(format!("fs={}m", fifo_mb));
            if options.allow_rewritable_overwrite && is_rewritable && has_existing {
                args.push("blank=as_needed".into());
            }
            args.push("-dao".into());
            if is_cue {
                args.push(format!("cuefile={}", img_str));
            } else if is_wav || (options.family == DiscFamily::Cd && !is_iso) {
                args.push("-audio".into());
                if !is_wav {
                    args.push("-swab".into());
                }
                args.push(img_str);
            } else {
                args.push(img_str);
            }
            BurnCommandSpec {
                program: "cdrskin".into(),
                args,
                effective_speed,
                notes,
            }
        }
        BurnTool::Xorriso => {
            let mut args = vec![
                "-as".into(),
                "cdrecord".into(),
                format!("dev={}", options.device),
            ];
            if let Some(spd) = effective_speed {
                args.push(format!("speed={}", format_speed_value(spd)));
            }
            args.push(format!("fs={}m", fifo_mb));
            if options.allow_rewritable_overwrite && is_rewritable && has_existing {
                args.push("blank=as_needed".into());
            }
            args.push("-dao".into());
            if is_cue {
                args.push(format!("cuefile={}", img_str));
            } else if is_wav || (options.family == DiscFamily::Cd && !is_iso) {
                args.push("-audio".into());
                if !is_wav {
                    args.push("-swab".into());
                }
                args.push(img_str);
            } else {
                args.push(img_str);
            }
            BurnCommandSpec {
                program: "xorriso".into(),
                args,
                effective_speed,
                notes,
            }
        }
    }
}

/// Translates exit status (including code 252 / -4) and burner stderr/stdout lines into actionable diagnostics.
pub fn diagnose_burn_failure(
    program: &str,
    exit_code: Option<i32>,
    log_lines: &[String],
    device: &str,
) -> String {
    let joined = log_lines.join("\n");
    let low = joined.to_ascii_lowercase();
    let code_str = exit_code
        .map(|c| c.to_string())
        .unwrap_or_else(|| "signal".into());

    let mut hints = Vec::new();
    if low.contains("already carries isofs") || low.contains("need to blank") {
        hints.push(
            "Диск уже содержит файловую систему или предыдущую запись. Для DVD+RW / DVD-RW включите «Разрешить перезапись RW-диска» (флаг -use-the-force-luke=tty) или предварительно очистите диск."
                .to_string(),
        );
    }
    if low.contains("mounted") || low.contains("busy") {
        hints.push(format!(
            "Устройство {} смонтировано или занято другим процессом. Нажмите «Отмонтировать» перед записью.",
            device
        ));
    }
    if low.contains("permission denied") || low.contains("eacces") {
        hints.push(format!(
            "Нет прав доступа к {}. Проверьте членство в группе `cdrom`/`optical` или права на устройство.",
            device
        ));
    }
    if low.contains("not formatted") {
        hints.push("DVD+RW не отформатирован — выполните быстрое форматирование (dvd+rw-format).".into());
    }
    if low.contains("failed to change write speed") || low.contains("insane speed") {
        hints.push("Привод отклонил выбранную скорость записи — выберите «Авто» или поддерживаемую скорость (например 3x/4x).".into());
    }
    if low.contains("power calibration") || low.contains("opc") {
        hints.push("Ошибка калибровки мощности лазера (OPC) — диск может быть загрязнён или несовместим с приводом.".into());
    }
    if low.contains("no media") || low.contains("medium not present") {
        hints.push("В приводе отсутствует диск или лоток открыт.".into());
    }
    if low.contains("sk=3h") || low.contains("write error") || low.contains("input/output error") || exit_code == Some(5) {
        hints.push(
            "Код 5 (SK=3h / WRITE ERROR / EIO) — аппаратная ошибка записи привода на физический сектор носителя."
                .to_string(),
        );
        if low.contains("de-icing") {
            hints.push(
                "Обнаружена незавершённая фоновая разметка DVD+RW (de-icing / BG Format: suspended). Перед повторной записью нажмите «Форматировать RW (dvd+rw-format)», чтобы полностью завершить форматирование диска."
                    .to_string(),
            );
        } else {
            hints.push(
                "Возможные причины: повреждённый/изношенный сектор RW-диска, загрязнение линзы привода, либо конфликт скорости/утилиты. Попробуйте: 1) выполнить «Форматировать RW», 2) переключить утилиту на `cdrskin` или другую скорость (например 4x вместо 3x), 3) проверить другой диск."
                    .to_string(),
            );
        }
    }
    if exit_code == Some(252) && hints.is_empty() {
        hints.push(
            "Код 252 (-4 в growisofs/cdrskin) обычно означает отказ привода/носителя при проверке медиа, уже записанный не-RW диск или попытку записи без подтверждения перезаписи RW."
                .to_string(),
        );
    }

    let tail_start = log_lines.len().saturating_sub(10);
    let tail = log_lines[tail_start..].join("\n");
    if hints.is_empty() {
        format!(
            "Процесс {} завершился с кодом {}.\n\nПоследние строки лога:\n{}",
            program, code_str, tail
        )
    } else {
        format!(
            "Процесс {} завершился с кодом {}.\n\nПричина и решение:\n• {}\n\nПоследние строки лога:\n{}",
            program,
            code_str,
            hints.join("\n• "),
            tail
        )
    }
}

/// Returns true when `dvd+rw-format -force=full` exited in under 2 seconds without printing
/// any progress percentage — a known `dvd+rw-tools` quirk on already-formatted DVD+RW where
/// `-force=full` exits 0 as a no-op and leaves `BG Format Status: suspended` instead of de-icing.
pub fn should_fallback_full_format(full: bool, elapsed: Duration, saw_progress_pct: bool) -> bool {
    full && elapsed < Duration::from_secs(2) && !saw_progress_pct
}

/// Checks whether a fast (`< 2s`, no `%`) zero-exit from `dvd+rw-format` left the disc stuck in
/// `BG Format Status: suspended`, returning an actionable error instead of a false success.
pub fn ensure_rw_not_stuck_suspended(
    elapsed: Duration,
    saw_progress_pct: bool,
    bg_format_status: Option<&str>,
) -> Result<()> {
    if elapsed < Duration::from_secs(2)
        && !saw_progress_pct
        && bg_format_status
            .map(|s| s.eq_ignore_ascii_case("suspended"))
            .unwrap_or(false)
    {
        return Err(DiscError::BurnFailed(
            "dvd+rw-format завершился мгновенно без разметки, но привод всё ещё сообщает BG Format Status: suspended. Извлеките и заново вставьте диск, затем повторите быстрое форматирование (de-icing) или попробуйте запись через cdrskin."
                .into(),
        ));
    }
    Ok(())
}

fn run_dvd_rw_format_once(
    device: &str,
    dev_path: &Path,
    flag: &str,
    initial_pct: u32,
    cancel_flag: &AtomicBool,
    on_progress: &mut dyn FnMut(&BurnProgress),
) -> Result<(std::process::ExitStatus, Vec<String>, Duration, bool)> {
    if cancel_flag.load(Ordering::SeqCst) {
        return Err(DiscError::Cancelled);
    }

    on_progress(&BurnProgress {
        percent: initial_pct,
        log_line: format!("Запуск: dvd+rw-format {} {}", flag, device),
    });

    let started = Instant::now();
    let mut cmd = Command::new("dvd+rw-format");
    cmd.args([flag, device])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_isolated_process_group(&mut cmd);

    let mut child = cmd.spawn().map_err(|e| {
        DiscError::BurnFailed(format!(
            "Не удалось запустить dvd+rw-format: {}. Установлен ли пакет dvd+rw-tools?",
            e
        ))
    })?;

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    let mut t_out = Some(spawn_line_reader(stdout, tx.clone()));
    let mut t_err = Some(spawn_line_reader(stderr, tx));

    let re_pct = Regex::new(r"(\d+(?:\.\d+)?)\s*%").unwrap();
    let mut last_pct = initial_pct;
    let mut saw_pct = false;
    let mut logs = Vec::new();
    let mut record_line = |line: String| {
        if let Some(caps) = re_pct.captures(&line) {
            if let Ok(v) = caps[1].parse::<f64>() {
                last_pct = (v.clamp(0.0, 100.0) as u32).max(initial_pct);
                saw_pct = true;
            }
        }
        logs.push(line.clone());
        on_progress(&BurnProgress {
            percent: last_pct,
            log_line: line,
        });
    };

    loop {
        if cancel_flag.load(Ordering::SeqCst) {
            terminate_and_stop_drive(
                &mut child,
                dev_path,
                "Прерывание форматирования RW — остановка процесса и шпинделя...",
                &mut |msg| {
                    on_progress(&BurnProgress {
                        percent: last_pct,
                        log_line: msg,
                    });
                },
            );
            if let Some(h) = t_out.take() {
                let _ = h.join();
            }
            if let Some(h) = t_err.take() {
                let _ = h.join();
            }
            return Err(DiscError::Cancelled);
        }
        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(line) => record_line(line),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(_)) = child.try_wait() {
                    if let Some(h) = t_out.take() {
                        let _ = h.join();
                    }
                    if let Some(h) = t_err.take() {
                        let _ = h.join();
                    }
                    while let Ok(rem) = rx.try_recv() {
                        record_line(rem);
                    }
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    if let Some(h) = t_out.take() {
        let _ = h.join();
    }
    if let Some(h) = t_err.take() {
        let _ = h.join();
    }
    let status = child.wait()?;
    Ok((status, logs, started.elapsed(), saw_pct))
}

pub fn format_rw_disc<F>(
    device: &str,
    full: bool,
    cancel_flag: &AtomicBool,
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(&BurnProgress),
{
    let dev_path = Path::new(device);
    if !dev_path.exists() {
        return Err(DiscError::DeviceNotFound(format!(
            "Устройство '{}' не найдено.",
            device
        )));
    }

    let flag = if full { "-force=full" } else { "-force" };
    let (status, logs, elapsed, saw_pct) =
        run_dvd_rw_format_once(device, dev_path, flag, 0, cancel_flag, &mut on_progress)?;

    if !status.success() {
        return Err(DiscError::BurnFailed(diagnose_burn_failure(
            "dvd+rw-format",
            status.code(),
            &logs,
            device,
        )));
    }

    if should_fallback_full_format(full, elapsed, saw_pct) {
        on_progress(&BurnProgress {
            percent: 5,
            log_line: format!(
                "dvd+rw-format -force=full завершился за {} мс без разметки — запуск de-icing (-force)...",
                elapsed.as_millis()
            ),
        });
        let (fb_status, fb_logs, fb_elapsed, fb_saw_pct) =
            run_dvd_rw_format_once(device, dev_path, "-force", 5, cancel_flag, &mut on_progress)?;
        if !fb_status.success() {
            return Err(DiscError::BurnFailed(diagnose_burn_failure(
                "dvd+rw-format",
                fb_status.code(),
                &fb_logs,
                device,
            )));
        }
        if fb_elapsed < Duration::from_secs(2) && !fb_saw_pct {
            let media_after = probe_media_info(dev_path);
            ensure_rw_not_stuck_suspended(
                fb_elapsed,
                fb_saw_pct,
                media_after.bg_format_status.as_deref(),
            )?;
        }
        let msg = if fb_elapsed < Duration::from_secs(2) && !fb_saw_pct {
            "Форматирование RW-диска завершено (диск уже полностью размечен)."
        } else {
            "Форматирование RW-диска (de-icing) завершено успешно!"
        };
        on_progress(&BurnProgress {
            percent: 100,
            log_line: msg.into(),
        });
        return Ok(());
    }

    if elapsed < Duration::from_secs(2) && !saw_pct {
        let media_after = probe_media_info(dev_path);
        ensure_rw_not_stuck_suspended(elapsed, saw_pct, media_after.bg_format_status.as_deref())?;
    }

    let msg = if elapsed < Duration::from_secs(2) && !saw_pct {
        "dvd+rw-format завершился мгновенно (диск уже размечен, дополнительное форматирование не требовалось)."
    } else {
        "Форматирование RW-диска завершено успешно!"
    };
    on_progress(&BurnProgress {
        percent: 100,
        log_line: msg.into(),
    });
    Ok(())
}

pub struct BurnExecutor {
    cancel_flag: Arc<AtomicBool>,
}

impl BurnExecutor {
    pub fn new() -> Self {
        Self {
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.cancel_flag.clone()
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn execute<F>(
        &self,
        image_path: &Path,
        options: &BurnOptions,
        mut on_progress: F,
    ) -> Result<()>
    where
        F: FnMut(&BurnProgress),
    {
        if let SpeedPolicy::Custom(req) | SpeedPolicy::Exact(req) = options.speed_policy {
            if !is_valid_speed(req) {
                return Err(DiscError::InvalidParameters(format!(
                    "Некорректная скорость записи: {} (ожидается 0.1..100x)",
                    req
                )));
            }
        }

        // 1. File pre-flight checks
        if !image_path.exists() {
            return Err(DiscError::BurnFailed(format!(
                "Файл образа не найден: {}",
                image_path.display()
            )));
        }
        let meta = image_path.metadata()?;
        if meta.len() == 0 {
            return Err(DiscError::BurnFailed(format!(
                "Файл образа пустой (0 байт): {}",
                image_path.display()
            )));
        }

        // 2. Dry-run simulation
        if options.dry_run {
            let spec = build_burn_command(image_path, options, None);
            on_progress(&BurnProgress {
                percent: 0,
                log_line: format!(
                    "[DRY-RUN] Симуляция: {} {}",
                    spec.program,
                    spec.args.join(" ")
                ),
            });
            for p in (0..=100).step_by(10) {
                if self.cancel_flag.load(Ordering::SeqCst) {
                    return Err(DiscError::Cancelled);
                }
                thread::sleep(Duration::from_millis(45));
                on_progress(&BurnProgress {
                    percent: p,
                    log_line: format!("[DRY-RUN] Записано {}%, буфер привода: 99%", p),
                });
            }
            return Ok(());
        }

        // 3. Device & mount & media pre-flight checks
        let dev_path = Path::new(&options.device);
        if !dev_path.exists() {
            return Err(DiscError::DeviceNotFound(format!(
                "Устройство '{}' не найдено. Подключите привод или включите Dry-Run.",
                options.device
            )));
        }

        let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
        if let Some(mnt) = find_mount_for_device(&mounts, dev_path) {
            return Err(DiscError::BurnFailed(format!(
                "Привод {} сейчас смонтирован в '{}'. Отмонтируйте диск перед записью.",
                options.device, mnt
            )));
        }

        let media = probe_media_info(dev_path);
        if !media.present {
            return Err(DiscError::BurnFailed(format!(
                "В приводе {} не обнаружен диск. Вставьте носитель и обновите статус.",
                options.device
            )));
        }
        if !media.is_blank {
            if media.is_rewritable && !options.allow_rewritable_overwrite {
                return Err(DiscError::BurnFailed(format!(
                    "Диск {} ({}) уже содержит данные (статус: {}). Включите разрешение перезаписи RW-диска перед стартом (это предотвращает ошибку 252).",
                    media.media_type,
                    media.media_id.as_deref().unwrap_or("—"),
                    media.disc_status
                )));
            } else if !media.is_rewritable {
                return Err(DiscError::BurnFailed(format!(
                    "Однократный диск {} уже записан (статус: {}). Запись поверх невозможна.",
                    media.media_type, media.disc_status
                )));
            }
        }
        if media.capacity_bytes > 0 && meta.len() > media.capacity_bytes {
            return Err(DiscError::BurnFailed(format!(
                "Размер образа ({:.2} ГБ) превышает ёмкость диска ({:.2} ГБ).",
                meta.len() as f64 / 1e9,
                media.capacity_bytes as f64 / 1e9
            )));
        }

        let spec = build_burn_command(image_path, options, Some(&media));
        for note in &spec.notes {
            on_progress(&BurnProgress {
                percent: 0,
                log_line: format!("[INFO] {}", note),
            });
        }
        on_progress(&BurnProgress {
            percent: 0,
            log_line: format!("Запуск: {} {}", spec.program, spec.args.join(" ")),
        });

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_isolated_process_group(&mut cmd);

        let mut child = cmd
            .spawn()
            .map_err(|e| {
                DiscError::BurnFailed(format!(
                    "Не удалось запустить '{}': {}. Установлен ли пакет?",
                    spec.program, e
                ))
            })?;

        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();

        let (tx, rx) = mpsc::channel::<String>();
        let mut t_out = Some(spawn_line_reader(stdout, tx.clone()));
        let mut t_err = Some(spawn_line_reader(stderr, tx));

        let re_pct = Regex::new(r"(\d+(?:\.\d+)?)\s*%").unwrap();
        let re_cdr = Regex::new(r"(\d+)\s+of\s+(\d+)\s+MB").unwrap();

        let mut last_pct = 0u32;
        let mut saw_closing = false;
        let mut logs = Vec::new();

        loop {
            if self.cancel_flag.load(Ordering::SeqCst) {
                terminate_and_stop_drive(
                    &mut child,
                    dev_path,
                    "Прерывание записи: отправка SIGINT/SIGTERM и остановка привода...",
                    &mut |msg| {
                        on_progress(&BurnProgress {
                            percent: last_pct,
                            log_line: msg,
                        });
                    },
                );
                if let Some(h) = t_out.take() {
                    let _ = h.join();
                }
                if let Some(h) = t_err.take() {
                    let _ = h.join();
                }
                return Err(DiscError::Cancelled);
            }

            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    if let Some(caps) = re_pct.captures(&line) {
                        if let Ok(v) = caps[1].parse::<f64>() {
                            last_pct = v.clamp(0.0, 100.0) as u32;
                        }
                    } else if let Some(caps) = re_cdr.captures(&line) {
                        if let (Ok(c), Ok(t)) = (caps[1].parse::<f64>(), caps[2].parse::<f64>()) {
                            if t > 0.0 {
                                last_pct = ((c / t) * 100.0).clamp(0.0, 99.0) as u32;
                            }
                        }
                    }
                    let low = line.to_ascii_lowercase();
                    if low.contains("flushing cache")
                        || low.contains("closing track")
                        || low.contains("closing session")
                        || low.contains("synchronizing cache")
                    {
                        saw_closing = true;
                        last_pct = last_pct.max(99);
                    }
                    logs.push(line.clone());
                    on_progress(&BurnProgress {
                        percent: last_pct,
                        log_line: line,
                    });
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Ok(Some(_)) = child.try_wait() {
                        if let Some(h) = t_out.take() {
                            let _ = h.join();
                        }
                        if let Some(h) = t_err.take() {
                            let _ = h.join();
                        }
                        while let Ok(rem) = rx.try_recv() {
                            logs.push(rem.clone());
                            on_progress(&BurnProgress {
                                percent: last_pct,
                                log_line: rem,
                            });
                        }
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        if let Some(h) = t_out.take() {
            let _ = h.join();
        }
        if let Some(h) = t_err.take() {
            let _ = h.join();
        }

        let status = child.wait()?;
        if status.success() || (saw_closing && status.code() == Some(0)) {
            if options.eject_after {
                if let Err(e) = crate::drive::eject_device(Path::new(&options.device)) {
                    on_progress(&BurnProgress {
                        percent: 100,
                        log_line: format!("[WARN] {}", e),
                    });
                } else {
                    on_progress(&BurnProgress {
                        percent: 100,
                        log_line: "Лоток привода извлечён (eject)".into(),
                    });
                }
            }
            on_progress(&BurnProgress {
                percent: 100,
                log_line: "Запись на диск успешно завершена!".into(),
            });
            Ok(())
        } else {
            let msg = diagnose_burn_failure(&spec.program, status.code(), &logs, &options.device);
            Err(DiscError::BurnFailed(msg))
        }
    }
}

impl Default for BurnExecutor {
    fn default() -> Self {
        Self::new()
    }
}

fn spawn_line_reader<R: Read + Send + 'static>(
    mut reader: R,
    tx: mpsc::Sender<String>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut line_bytes = Vec::with_capacity(256);
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    for &b in &buf[..n] {
                        if b == b'\n' || b == b'\r' {
                            if !line_bytes.is_empty() {
                                let s = String::from_utf8_lossy(&line_bytes).trim().to_string();
                                line_bytes.clear();
                                if !s.is_empty() && tx.send(s).is_err() {
                                    return;
                                }
                            }
                        } else {
                            line_bytes.push(b);
                        }
                    }
                }
                Err(_) => break,
            }
        }
        if !line_bytes.is_empty() {
            let s = String::from_utf8_lossy(&line_bytes).trim().to_string();
            if !s.is_empty() {
                let _ = tx.send(s);
            }
        }
    })
}
