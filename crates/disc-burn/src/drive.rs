use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpticalDrive {
    pub device_path: PathBuf,
    pub name: String,
    pub vendor: String,
    pub model: String,
    pub firmware: String,
    pub mounted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaInfo {
    pub present: bool,
    pub media_type: String,
    pub media_id: Option<String>,
    pub manufacturer: Option<String>,
    pub disc_status: String,
    pub is_blank: bool,
    pub is_rewritable: bool,
    pub bg_format_status: Option<String>,
    pub free_sectors: u64,
    pub total_sectors: u64,
    pub capacity_bytes: u64,
    pub supported_speeds: Vec<u32>,
    #[serde(default)]
    pub supported_speeds_f64: Vec<f64>,
    pub raw_summary: String,
}

impl Default for MediaInfo {
    fn default() -> Self {
        Self {
            present: false,
            media_type: "Не обнаружен".into(),
            media_id: None,
            manufacturer: None,
            disc_status: "unknown".into(),
            is_blank: false,
            is_rewritable: false,
            bg_format_status: None,
            free_sectors: 0,
            total_sectors: 0,
            capacity_bytes: 0,
            supported_speeds: Vec::new(),
            supported_speeds_f64: Vec::new(),
            raw_summary: String::new(),
        }
    }
}

pub fn scan_optical_drives() -> Vec<OpticalDrive> {
    let mut drives = Vec::new();
    let mounts = read_proc_mounts();

    if let Ok(entries) = fs::read_dir("/sys/class/block") {
        let mut sr_entries: Vec<_> = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("sr"))
            .collect();
        sr_entries.sort_by_key(|e| e.file_name());

        for entry in sr_entries {
            let name_str = entry.file_name().to_string_lossy().to_string();
            let dev_path = PathBuf::from("/dev").join(&name_str);
            let sys_dev = entry.path().join("device");

            let vendor = fs::read_to_string(sys_dev.join("vendor"))
                .unwrap_or_default()
                .trim()
                .to_string();
            let model = fs::read_to_string(sys_dev.join("model"))
                .unwrap_or_default()
                .trim()
                .to_string();
            let firmware = fs::read_to_string(sys_dev.join("rev"))
                .unwrap_or_default()
                .trim()
                .to_string();

            let display = if !vendor.is_empty() || !model.is_empty() {
                format!("{} {} ({})", vendor, model, dev_path.display())
                    .trim()
                    .to_string()
            } else {
                format!("Optical Drive ({})", dev_path.display())
            };

            let mounted_at = find_mount_for_device(&mounts, &dev_path);
            drives.push(OpticalDrive {
                device_path: dev_path,
                name: display,
                vendor,
                model,
                firmware,
                mounted_at,
            });
        }
    }

    if drives.is_empty() {
        if let Ok(out) = Command::new("cdrskin").arg("--devices").output() {
            let text = String::from_utf8_lossy(&out.stdout);
            let re = Regex::new(r"dev='([^']+)'\s+.*:\s+'([^']*)'\s+'([^']*)'").unwrap();
            for line in text.lines() {
                if let Some(cap) = re.captures(line) {
                    let dev_path = PathBuf::from(&cap[1]);
                    let vendor = cap[2].trim().to_string();
                    let model = cap[3].trim().to_string();
                    let mounted_at = find_mount_for_device(&mounts, &dev_path);
                    drives.push(OpticalDrive {
                        name: format!("{} {} ({})", vendor, model, dev_path.display()),
                        device_path: dev_path,
                        vendor,
                        model,
                        firmware: String::new(),
                        mounted_at,
                    });
                }
            }
        }
    }

    if drives.is_empty() && Path::new("/dev/sr0").exists() {
        let dev_path = PathBuf::from("/dev/sr0");
        let mounted_at = find_mount_for_device(&mounts, &dev_path);
        drives.push(OpticalDrive {
            name: "Optical Drive (/dev/sr0)".into(),
            device_path: dev_path,
            vendor: "Generic".into(),
            model: "CD/DVD/BD".into(),
            firmware: String::new(),
            mounted_at,
        });
    }

    drives
}

pub fn probe_media_info(device: &Path) -> MediaInfo {
    let dev_str = device.to_string_lossy();
    let mut info = MediaInfo::default();
    let mut raw_parts = Vec::new();

    // 1. Try dvd+rw-mediainfo first (most accurate for DVD-R/+R/-RW/+RW/BD)
    if let Ok(out) = Command::new("dvd+rw-mediainfo").arg(dev_str.as_ref()).output() {
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if !combined.trim().is_empty() {
            raw_parts.push(combined.clone());
            if let Some(parsed) = parse_dvd_mediainfo_output(&combined) {
                info = parsed;
            }
        }
    }

    // 2. Also query cdrskin --minfo (authoritative for CD-R / CD-RW and fallback for DVD)
    if !info.present || info.media_type.contains("CD") {
        if let Ok(out) = Command::new("cdrskin")
            .args(["--minfo", &format!("dev={}", dev_str)])
            .output()
        {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            if !combined.trim().is_empty() {
                raw_parts.push(combined.clone());
                let cdr = parse_cdrskin_minfo_output(&combined);
                if !info.present && cdr.present {
                    info = cdr;
                } else if cdr.present {
                    if info.supported_speeds.is_empty() {
                        info.supported_speeds = cdr.supported_speeds;
                    }
                    if info.supported_speeds_f64.is_empty() {
                        info.supported_speeds_f64 = cdr.supported_speeds_f64;
                    }
                    if info.media_id.is_none() {
                        info.media_id = cdr.media_id;
                        info.manufacturer = info
                            .media_id
                            .as_deref()
                            .and_then(describe_media_manufacturer);
                    }
                }
            }
        }
    }

    info.raw_summary = raw_parts.join("\n--- cdrskin ---\n");
    info
}

pub fn parse_dvd_mediainfo_output(output: &str) -> Option<MediaInfo> {
    let low = output.to_ascii_lowercase();
    if low.contains("no media mounted")
        || low.contains("medium not present")
        || low.contains("unable to open")
        || low.contains("non-dvd")
    {
        return None;
    }

    let re_mounted = Regex::new(r"(?i)Mounted Media:\s*[0-9A-Fa-f]+h,\s*([^\r\n]+)").ok()?;
    let media_type = re_mounted
        .captures(output)
        .map(|c| c[1].trim().to_string())?;

    let re_mid = Regex::new(r"(?i)Media ID:\s*([^\r\n]+)").ok()?;
    let media_id = re_mid.captures(output).map(|c| c[1].trim().to_string());
    let manufacturer = media_id.as_deref().and_then(describe_media_manufacturer);

    let re_status = Regex::new(r"(?i)Disc status:\s*([^\r\n]+)").ok()?;
    let disc_status = re_status
        .captures(output)
        .map(|c| c[1].trim().to_ascii_lowercase())
        .unwrap_or_else(|| "unknown".into());

    let re_bg = Regex::new(r"(?i)BG Format Status:\s*([^\r\n]+)").ok()?;
    let bg_format_status = re_bg.captures(output).map(|c| c[1].trim().to_string());

    let re_free = Regex::new(r"(?i)Free Blocks:\s*(\d+)\*2KB").ok()?;
    let free_sectors = re_free
        .captures(output)
        .and_then(|c| c[1].parse::<u64>().ok())
        .unwrap_or(0);

    let re_cap = Regex::new(r"(?i)READ CAPACITY:\s*(\d+)\*2048=(\d+)").ok()?;
    let (total_sectors, capacity_bytes) = re_cap
        .captures(output)
        .map(|c| {
            (
                c[1].parse::<u64>().unwrap_or(0),
                c[2].parse::<u64>().unwrap_or(0),
            )
        })
        .unwrap_or((0, 0));

    let re_track_sz = Regex::new(r"(?i)Track Size:\s*(\d+)\*2KB").ok()?;
    let track_sectors = re_track_sz
        .captures(output)
        .and_then(|c| c[1].parse::<u64>().ok())
        .unwrap_or(0);

    let final_total = if total_sectors > 0 {
        total_sectors
    } else if track_sectors > 0 {
        track_sectors
    } else {
        free_sectors
    };
    let final_bytes = if capacity_bytes > 0 {
        capacity_bytes
    } else {
        final_total * 2048
    };

    let mut speeds = BTreeSet::new();
    let mut speeds_x10 = BTreeSet::new();
    if let Ok(re_spd) = Regex::new(r"(?i)Write Speed #\d+:\s*(\d+(?:\.\d+)?)x") {
        for cap in re_spd.captures_iter(output) {
            if let Ok(v) = cap[1].parse::<f64>() {
                let r = v.round() as u32;
                if r > 0 {
                    speeds.insert(r);
                }
                let x10 = (v * 10.0).round() as u32;
                if x10 > 0 {
                    speeds_x10.insert(x10);
                }
            }
        }
    }
    if speeds.is_empty() {
        if let Ok(re_desc) = Regex::new(r"(?i)W@(\d+(?:\.\d+)?)x") {
            for cap in re_desc.captures_iter(output) {
                if let Ok(v) = cap[1].parse::<f64>() {
                    let r = v.round() as u32;
                    if r > 0 {
                        speeds.insert(r);
                    }
                    let x10 = (v * 10.0).round() as u32;
                    if x10 > 0 {
                        speeds_x10.insert(x10);
                    }
                }
            }
        }
    }

    let is_blank = disc_status == "blank";
    let is_rewritable = is_rewritable_media_type(&media_type);

    Some(MediaInfo {
        present: true,
        media_type,
        media_id,
        manufacturer,
        disc_status,
        is_blank,
        is_rewritable,
        bg_format_status,
        free_sectors,
        total_sectors: final_total,
        capacity_bytes: final_bytes,
        supported_speeds: speeds.into_iter().collect(),
        supported_speeds_f64: speeds_x10.into_iter().map(|x| (x as f64) / 10.0).collect(),
        raw_summary: String::new(),
    })
}

pub fn parse_cdrskin_minfo_output(output: &str) -> MediaInfo {
    let mut info = MediaInfo::default();
    let low = output.to_ascii_lowercase();
    if low.contains("there is no disc at all in the drive")
        || low.contains("burn_disc_empty")
        || low.contains("no medium")
    {
        return info;
    }

    info.present = true;
    info.media_type = if output.contains("DVD+RW") {
        "DVD+RW".into()
    } else if output.contains("DVD-RW") {
        "DVD-RW".into()
    } else if output.contains("DVD+R") {
        "DVD+R".into()
    } else if output.contains("DVD-R") {
        "DVD-R".into()
    } else if output.contains("CD-RW") {
        "CD-RW".into()
    } else if output.contains("CD-R") {
        "CD-R".into()
    } else if output.contains("BD-RE") {
        "BD-RE".into()
    } else if output.contains("BD-R") {
        "BD-R".into()
    } else {
        "Optical Disc".into()
    };

    info.is_rewritable = is_rewritable_media_type(&info.media_type);
    info.is_blank = low.contains("disc status: blank")
        || low.contains("is blank")
        || low.contains("burn_disc_blank");
    info.disc_status = if info.is_blank {
        "blank".into()
    } else if low.contains("appendable") {
        "appendable".into()
    } else if low.contains("complete") || low.contains("full") {
        "complete".into()
    } else {
        "present".into()
    };

    if let Ok(re_mid) = Regex::new(r"(?i)Media\s+ID\s*:\s*([^\r\n]+)") {
        if let Some(cap) = re_mid.captures(output) {
            let mid = cap[1].trim().to_string();
            info.manufacturer = describe_media_manufacturer(&mid);
            info.media_id = Some(mid);
        }
    }

    if let Ok(re_blocks) = Regex::new(r"(?i)Blocks\s+total\s*:\s*(\d+)") {
        if let Some(cap) = re_blocks.captures(output) {
            if let Ok(n) = cap[1].parse::<u64>() {
                info.total_sectors = n;
            }
        }
    }
    if let Ok(re_rem) = Regex::new(r"(?i)Blocks\s+remaining\s*:\s*(\d+)") {
        if let Some(cap) = re_rem.captures(output) {
            if let Ok(n) = cap[1].parse::<u64>() {
                info.free_sectors = n;
                if info.total_sectors == 0 {
                    info.total_sectors = n;
                }
            }
        }
    }
    if info.total_sectors > 0 && info.capacity_bytes == 0 {
        let sector_bytes = if info.media_type.contains("CD") { 2352 } else { 2048 };
        info.capacity_bytes = info.total_sectors * sector_bytes;
    }

    let mut speeds = BTreeSet::new();
    let mut speeds_x10 = BTreeSet::new();
    if let Ok(re_spd) = Regex::new(r"(?i)\b(\d+(?:\.\d+)?)x\b") {
        for cap in re_spd.captures_iter(output) {
            if let Ok(v) = cap[1].parse::<f64>() {
                let r = v.round() as u32;
                if [1, 2, 3, 4, 5, 6, 8, 10, 12, 16, 18, 20, 22, 24, 32, 40, 48, 52].contains(&r) {
                    speeds.insert(r);
                    speeds_x10.insert((v * 10.0).round() as u32);
                }
            }
        }
    }
    info.supported_speeds = speeds.into_iter().collect();
    info.supported_speeds_f64 = speeds_x10.into_iter().map(|x| (x as f64) / 10.0).collect();
    info
}

fn is_rewritable_media_type(media_type: &str) -> bool {
    let up = media_type.to_ascii_uppercase();
    up.contains("RW") || up.contains("BD-RE") || up.contains("DVD-RAM") || up.contains("RAM")
}

pub fn describe_media_manufacturer(media_id: &str) -> Option<String> {
    let norm = media_id.trim().to_ascii_uppercase();
    const PREFIXES: &[(&str, &str)] = &[
        ("RICOHJPN", "Ricoh"),
        ("VERBATIM", "Verbatim"),
        ("MAXELL", "Maxell"),
        ("INFODISC", "Infodisc"),
        ("PRODISC", "Prodisc"),
        ("OPTODISC", "Optodisc"),
        ("PHILIPS", "Philips"),
        ("MBIPG101", "Moser Baer India"),
        ("CMCMAG", "CMC Magnetics"),
        ("LEADDATA", "Lead Data"),
        ("MCC", "Mitsubishi Chemical"),
        ("MKM", "Mitsubishi Kagaku Media (Verbatim)"),
        ("TYG", "Taiyo Yuden"),
        ("YUDEN", "Taiyo Yuden"),
        ("RITEK", "Ritek"),
        ("RIDATA", "Ritek"),
        ("CMC", "CMC Magnetics"),
        ("SONY", "Sony"),
        ("TDK", "TDK"),
        ("JVC", "JVC"),
        ("FUJI", "Fujifilm"),
        ("PANASONIC", "Panasonic"),
        ("PIONEER", "Pioneer"),
    ];
    for &(prefix, name) in PREFIXES {
        if norm.starts_with(prefix) {
            return Some(name.to_string());
        }
    }
    None
}

fn read_proc_mounts() -> String {
    fs::read_to_string("/proc/mounts").unwrap_or_default()
}

pub fn find_mount_for_device(proc_mounts: &str, device: &Path) -> Option<String> {
    let dev_str = device.to_string_lossy();
    let canon = fs::canonicalize(device)
        .ok()
        .map(|p| p.to_string_lossy().to_string());

    for line in proc_mounts.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(src), Some(mnt)) = (parts.next(), parts.next()) {
            if src == dev_str.as_ref() || canon.as_deref() == Some(src) {
                return Some(mnt.replace("\\040", " "));
            }
        }
    }
    None
}

pub fn unmount_device(device: &Path) -> Result<(), String> {
    let dev_str = device.to_string_lossy();
    let out = Command::new("umount")
        .arg(dev_str.as_ref())
        .output()
        .map_err(|e| format!("Не удалось запустить umount: {}", e))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(format!("Ошибка отмонтирования {}: {}", dev_str, stderr))
}

pub fn eject_device(device: &Path) -> Result<(), String> {
    let dev_str = device.to_string_lossy();
    let out = Command::new("eject")
        .arg(dev_str.as_ref())
        .output()
        .map_err(|e| format!("Не удалось запустить eject: {}", e))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(format!("Ошибка извлечения лотка {}: {}", dev_str, stderr))
}

/// Immediately spins down / stops the optical drive spindle without ejecting the tray
/// using the Linux kernel `CDROMSTOP` ioctl (`0x5307`). Safe to call after aborting a burn.
pub fn stop_drive_spindle(device: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;

        const CDROMSTOP: libc::c_ulong = 0x5307;

        for attempt in 0..3 {
            let file = match fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(device)
            {
                Ok(f) => f,
                Err(e) => {
                    if attempt < 2 && matches!(e.raw_os_error(), Some(libc::EBUSY) | Some(libc::EAGAIN)) {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        continue;
                    }
                    return Err(format!(
                        "Не удалось открыть {} для остановки привода: {}",
                        device.display(),
                        e
                    ));
                }
            };
            let rc = unsafe { libc::ioctl(file.as_raw_fd(), CDROMSTOP as _) };
            if rc == 0 {
                return Ok(());
            }
            let err = std::io::Error::last_os_error();
            if attempt < 2 && matches!(err.raw_os_error(), Some(libc::EBUSY) | Some(libc::EAGAIN)) {
                std::thread::sleep(std::time::Duration::from_millis(250));
                continue;
            }
            return Err(format!("CDROMSTOP на {} завершился ошибкой: {}", device.display(), err));
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = device;
        Ok(())
    }
}
