use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{DiscError, Result};
use crate::geometry::DiscGeometry;
use crate::iso9660::IsoLayoutPlan;
use crate::params::{
    composite_layers_at, DiscParameters, DvdReadCompatibilityMode, ImageLayer, LoadedLayer,
    DVD_BLOCK_BYTES, DVD_CHANNEL_BITS_PER_SECTOR, DVD_DEFAULT_PSN_OFFSET, DVD_SECTORS_PER_BLOCK,
    DVD_SECTOR_BYTES,
};
use crate::patterns::{coarse_sector_is_dark, CalibrationPattern, CalibrationSampler};
use crate::presets::atomic_write_json;
use crate::scrambler::{
    apply_read_compatibility_sector, classify_q_byte, EcmaScrambler, DVD_BLACK_BYTE,
    DVD_BRIDGE_BYTE, DVD_WHITE_BYTE,
};

#[derive(Debug, Clone)]
pub struct GenerationOptions {
    pub max_sectors: Option<u32>,
    pub batch_blocks: usize,
    pub drop_page_cache: bool,
    pub zero_initial_payload: bool,
    pub data_directory: Option<std::path::PathBuf>,
    pub volume_label: String,
    pub files_at_outer_ring: bool,
}

impl Default for GenerationOptions {
    fn default() -> Self {
        Self {
            max_sectors: None,
            batch_blocks: 32, // 32 * 32 KB = 1 MB batch in parallel
            drop_page_cache: true,
            zero_initial_payload: false,
            data_directory: None,
            volume_label: "DISC_IMAGE".to_string(),
            files_at_outer_ring: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GenerationProgress {
    pub current_sectors: u32,
    pub total_sectors: u32,
    pub mb_written: f64,
    pub speed_mb_s: f64,
    pub percent: f64,
    pub stage: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DvdIsoSidecar {
    pub format: String,
    pub total_sectors: u32,
    pub usable_sectors: u32,
    pub start_lba: u32,
    pub fill_sectors: u32,
    pub read_compatibility: DvdReadCompatibilityMode,
    pub compatibility_changes: u64,
    pub inner_radius_mm: f64,
    pub outer_radius_mm: f64,
    pub channel_bit_nm: f64,
    pub pitch_linear: f64,
    pub pitch_quadratic: f64,
    pub pitch_cubic: f64,
    pub start_angle_deg: f64,
    pub clockwise: bool,
}

fn fill_random_deterministic(buf: &mut [u8], seed: u64) {
    let mut x = seed ^ 0x9E37_79B9_7F4A_7C15;
    for chunk in buf.chunks_mut(8) {
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        let val = x.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes();
        let n = chunk.len();
        chunk.copy_from_slice(&val[..n]);
    }
}

pub fn generate_dvd_image_iso<F>(
    output_path: &Path,
    image_rgba: Option<&[u8]>,
    img_w: usize,
    img_h: usize,
    params: &DiscParameters,
    options: &GenerationOptions,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<DvdIsoSidecar>
where
    F: FnMut(&GenerationProgress),
{
    let single_spec = ImageLayer {
        transform: params.transform,
        ..Default::default()
    };
    let single = image_rgba.map(|buf| LoadedLayer {
        spec: &single_spec,
        rgba: buf,
        width: img_w,
        height: img_h,
    });
    let slice: &[LoadedLayer<'_>] = match &single {
        Some(l) => std::slice::from_ref(l),
        None => &[],
    };
    generate_dvd_layers_iso(output_path, slice, params, options, cancel, on_progress)
}

pub fn generate_dvd_layers_iso<F>(
    output_path: &Path,
    layers: &[LoadedLayer<'_>],
    params: &DiscParameters,
    options: &GenerationOptions,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<DvdIsoSidecar>
where
    F: FnMut(&GenerationProgress),
{
    params.validate()?;
    let geom = DiscGeometry::new(params)?;
    let scrambler = EcmaScrambler::new();
    let tone = params.tone.normalized();
    let alpha_threshold = params.transform.alpha_threshold;

    let effective_sectors = match options.max_sectors {
        Some(limit) if limit > 0 && limit < params.usable_sectors => limit,
        _ => params.usable_sectors,
    };

    let hybrid_plan = if let Some(ref data_dir) = options.data_directory {
        if !data_dir.as_os_str().is_empty() {
            Some(IsoLayoutPlan::plan(
                data_dir,
                effective_sectors,
                &options.volume_label,
                options.files_at_outer_ring,
                DVD_SECTORS_PER_BLOCK as u32,
            )?)
        } else {
            None
        }
    } else {
        None
    };

    let (start_lba, end_lba_excl) = if let Some(ref plan) = hybrid_plan {
        (plan.drawing_start_lba, plan.drawing_end_lba_exclusive)
    } else {
        let aligned = (effective_sectors / DVD_SECTORS_PER_BLOCK as u32) * DVD_SECTORS_PER_BLOCK as u32;
        (0, aligned.max(DVD_SECTORS_PER_BLOCK as u32))
    };

    let fill_sectors = end_lba_excl - start_lba;
    let total_blocks = fill_sectors / (DVD_SECTORS_PER_BLOCK as u32);
    let batch_blocks = options.batch_blocks.max(1);

    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(output_path)?;
    let raw_fd = file.as_raw_fd();
    let mut writer = BufWriter::with_capacity(batch_blocks * DVD_BLOCK_BYTES, file);

    if let Some(ref plan) = hybrid_plan {
        on_progress(&GenerationProgress {
            current_sectors: 0,
            total_sectors: fill_sectors,
            mb_written: 0.0,
            speed_mb_s: 0.0,
            percent: 0.0,
            stage: format!(
                "Запись ISO9660/Joliet ({} файлов)...",
                plan.file_count
            ),
        });
        plan.write_metadata_prefix(&mut writer, start_lba)?;
    }

    let sampling_r_o = geom.usable_outer_radius_mm(params);
    let r_i = params.inner_radius_mm;
    let r_o = params.outer_radius_mm;

    let start_time = Instant::now();
    let mut total_bytes_written = u64::from(start_lba) * DVD_SECTOR_BYTES as u64;
    let mut last_fadvise_offset = total_bytes_written as i64;
    let mut compatibility_changes = 0u64;
    let mut block_idx = 0u32;

    while block_idx < total_blocks {
        if cancel.load(Ordering::Relaxed) {
            drop(writer);
            let _ = std::fs::remove_file(output_path);
            return Err(DiscError::Cancelled);
        }

        let count = (batch_blocks as u32).min(total_blocks - block_idx);

        // Parallel block encoding with rayon
        let encoded: Vec<(Vec<u8>, u64)> = (0..count)
            .into_par_iter()
            .map(|offset| {
                let b_num = block_idx + offset;
                let block_lba = start_lba + b_num * (DVD_SECTORS_PER_BLOCK as u32);
                let block_first_ch = u64::from(block_lba) * DVD_CHANNEL_BITS_PER_SECTOR;
                let mut payload = vec![0u8; DVD_BLOCK_BYTES];
                if !options.zero_initial_payload {
                    fill_random_deterministic(&mut payload, u64::from(block_lba) + 1);
                }
                let mut changes = 0u64;

                for sec in 0..DVD_SECTORS_PER_BLOCK {
                    let cur_lba = block_lba + sec as u32;
                    let psn = DVD_DEFAULT_PSN_OFFSET + cur_lba;
                    let sec_offset = sec * DVD_SECTOR_BYTES;
                    let mut ownership = [0u8; DVD_SECTOR_BYTES];

                    for byte_i in 0..DVD_SECTOR_BYTES {
                        let payload_idx = sec * DVD_SECTOR_BYTES + byte_i;
                        let ch_off = scrambler.payload_channel_offset(payload_idx);
                        let global_ch = block_first_ch + ch_off;

                        let (x_mm, y_raw) = geom.dvd_channel_to_xy(global_ch, params.channel_bit_nm);
                        let y_mm = -y_raw;
                        let r = (x_mm * x_mm + y_mm * y_mm).sqrt();
                        if r < r_i || r > r_o {
                            continue;
                        }

                        let comp = composite_layers_at(layers, x_mm, y_mm, sampling_r_o, &tone);
                        if comp.alpha < alpha_threshold {
                            continue;
                        }

                        let sample_id =
                            u64::from(cur_lba) * (DVD_SECTOR_BYTES as u64) + (byte_i as u64);
                        let is_dark =
                            !comp.tone.use_white_at(comp.lum, x_mm, y_mm, sample_id, 128.0);

                        payload[sec_offset + byte_i] = scrambler.encode_byte(psn, byte_i, is_dark);
                        ownership[byte_i] = 1;
                    }

                    if params.dvd_read_compatibility.is_enabled() {
                        changes += apply_read_compatibility_sector(
                            &mut payload[sec_offset..sec_offset + DVD_SECTOR_BYTES],
                            scrambler.mask_for_psn(psn),
                            &ownership,
                            cur_lba,
                            params.dvd_read_compatibility,
                        ) as u64;
                    }
                }

                (payload, changes)
            })
            .collect();

        for (buf, ch) in encoded {
            writer.write_all(&buf)?;
            total_bytes_written += buf.len() as u64;
            compatibility_changes += ch;
        }

        if options.drop_page_cache
            && total_bytes_written >= (last_fadvise_offset as u64) + 8 * 1024 * 1024
        {
            writer.flush()?;
            let len = (total_bytes_written as i64) - last_fadvise_offset;
            unsafe {
                libc::posix_fadvise(
                    raw_fd,
                    last_fadvise_offset,
                    len,
                    libc::POSIX_FADV_DONTNEED,
                );
            }
            last_fadvise_offset = total_bytes_written as i64;
        }

        block_idx += count;
        let done_sectors = block_idx * (DVD_SECTORS_PER_BLOCK as u32);
        let elapsed = start_time.elapsed().as_secs_f64();
        let mb_written = (total_bytes_written as f64) / (1024.0 * 1024.0);
        let speed_mb_s = if elapsed > 0.05 { mb_written / elapsed } else { 0.0 };
        let percent = ((done_sectors as f64) / (fill_sectors as f64) * 100.0).min(100.0);

        on_progress(&GenerationProgress {
            current_sectors: done_sectors,
            total_sectors: fill_sectors,
            mb_written,
            speed_mb_s,
            percent,
            stage: "Генерация секторов DVD...".into(),
        });
    }

    if let Some(ref plan) = hybrid_plan {
        if plan.files_at_outer_ring {
            on_progress(&GenerationProgress {
                current_sectors: fill_sectors,
                total_sectors: fill_sectors,
                mb_written: (total_bytes_written as f64) / (1024.0 * 1024.0),
                speed_mb_s: 0.0,
                percent: 99.0,
                stage: "Запись файлов на внешнее кольцо...".into(),
            });
            plan.write_outer_files_suffix(&mut writer)?;
        }
    }

    writer.flush()?;
    if options.drop_page_cache {
        unsafe {
            libc::posix_fadvise(raw_fd, 0, total_bytes_written as i64, libc::POSIX_FADV_DONTNEED);
        }
    }

    let sidecar = DvdIsoSidecar {
        format: "dvd-image-studio-rs-v1".into(),
        total_sectors: params.total_sectors,
        usable_sectors: effective_sectors,
        start_lba,
        fill_sectors,
        read_compatibility: params.dvd_read_compatibility,
        compatibility_changes,
        inner_radius_mm: params.inner_radius_mm,
        outer_radius_mm: params.outer_radius_mm,
        channel_bit_nm: params.channel_bit_nm,
        pitch_linear: params.pitch_linear,
        pitch_quadratic: params.pitch_quadratic,
        pitch_cubic: params.pitch_cubic,
        start_angle_deg: params.start_angle_deg,
        clockwise: params.clockwise,
    };
    let sidecar_path = PathBuf::from(format!("{}.json", output_path.display()));
    let _ = atomic_write_json(&sidecar_path, &sidecar);

    Ok(sidecar)
}

use std::path::PathBuf;

pub fn generate_dvd_calibration_iso<F>(
    output_path: &Path,
    pattern: CalibrationPattern,
    params: &DiscParameters,
    options: &GenerationOptions,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<DvdIsoSidecar>
where
    F: FnMut(&GenerationProgress),
{
    params.validate()?;
    let geom = DiscGeometry::new(params)?;
    let sampler = CalibrationSampler::new(pattern, params)?;
    let coarse_stations = sampler.coarse_stations().copied();
    let scrambler = EcmaScrambler::new();

    let effective_sectors = match options.max_sectors {
        Some(limit) if limit > 0 && limit < params.usable_sectors => limit,
        _ => params.usable_sectors,
    };
    let aligned_sectors =
        ((effective_sectors / DVD_SECTORS_PER_BLOCK as u32) * DVD_SECTORS_PER_BLOCK as u32)
            .max(DVD_SECTORS_PER_BLOCK as u32);
    let total_blocks = aligned_sectors / (DVD_SECTORS_PER_BLOCK as u32);
    let batch_blocks = options.batch_blocks.max(1);

    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(output_path)?;
    let raw_fd = file.as_raw_fd();
    let mut writer = BufWriter::with_capacity(batch_blocks * DVD_BLOCK_BYTES, file);

    let start_time = Instant::now();
    let mut total_bytes_written = 0u64;
    let mut last_fadvise_offset = 0i64;
    let mut compatibility_changes = 0u64;
    let mut block_idx = 0u32;

    while block_idx < total_blocks {
        if cancel.load(Ordering::Relaxed) {
            drop(writer);
            let _ = std::fs::remove_file(output_path);
            return Err(DiscError::Cancelled);
        }
        let count = (batch_blocks as u32).min(total_blocks - block_idx);

        let encoded: Vec<(Vec<u8>, u64)> = (0..count)
            .into_par_iter()
            .map(|offset| {
                let b_num = block_idx + offset;
                let block_lba = b_num * (DVD_SECTORS_PER_BLOCK as u32);
                let block_first_ch = u64::from(block_lba) * DVD_CHANNEL_BITS_PER_SECTOR;
                let mut payload = vec![0u8; DVD_BLOCK_BYTES];
                let mut changes = 0u64;

                for sec in 0..DVD_SECTORS_PER_BLOCK {
                    let cur_lba = block_lba + sec as u32;
                    let psn = DVD_DEFAULT_PSN_OFFSET + cur_lba;
                    let sec_offset = sec * DVD_SECTOR_BYTES;
                    let ownership = [1u8; DVD_SECTOR_BYTES];

                    if let (CalibrationPattern::Coarse, Some(ref stations)) = (pattern, coarse_stations) {
                        // Original C# WriteSectorPatternStream parity: sector-uniform Coarse guard strips + AngleSweep clock
                        let is_dark = coarse_sector_is_dark(
                            cur_lba,
                            params.total_sectors,
                            stations,
                            params.transform.invert_colors,
                        );
                        for byte_i in 0..DVD_SECTOR_BYTES {
                            payload[sec_offset + byte_i] = scrambler.encode_byte(psn, byte_i, is_dark);
                        }
                    } else {
                        for byte_i in 0..DVD_SECTOR_BYTES {
                            let payload_idx = sec * DVD_SECTOR_BYTES + byte_i;
                            let ch_off = scrambler.payload_channel_offset(payload_idx);
                            let global_ch = block_first_ch + ch_off;

                            let (x_mm, y_raw) = geom.dvd_channel_to_xy(global_ch, params.channel_bit_nm);
                            let y_mm = -y_raw;
                            let is_dark = sampler.sample_xy(x_mm, y_mm);
                            payload[sec_offset + byte_i] = scrambler.encode_byte(psn, byte_i, is_dark);
                        }
                    }

                    if params.dvd_read_compatibility.is_enabled() {
                        changes += apply_read_compatibility_sector(
                            &mut payload[sec_offset..sec_offset + DVD_SECTOR_BYTES],
                            scrambler.mask_for_psn(psn),
                            &ownership,
                            cur_lba,
                            params.dvd_read_compatibility,
                        ) as u64;
                    }
                }
                (payload, changes)
            })
            .collect();

        for (buf, ch) in encoded {
            writer.write_all(&buf)?;
            total_bytes_written += buf.len() as u64;
            compatibility_changes += ch;
        }

        if options.drop_page_cache
            && total_bytes_written >= (last_fadvise_offset as u64) + 8 * 1024 * 1024
        {
            writer.flush()?;
            let len = (total_bytes_written as i64) - last_fadvise_offset;
            unsafe {
                libc::posix_fadvise(
                    raw_fd,
                    last_fadvise_offset,
                    len,
                    libc::POSIX_FADV_DONTNEED,
                );
            }
            last_fadvise_offset = total_bytes_written as i64;
        }

        block_idx += count;
        let done_sectors = block_idx * (DVD_SECTORS_PER_BLOCK as u32);
        let elapsed = start_time.elapsed().as_secs_f64();
        let mb_written = (total_bytes_written as f64) / (1024.0 * 1024.0);
        let speed_mb_s = if elapsed > 0.05 { mb_written / elapsed } else { 0.0 };
        let percent = ((done_sectors as f64) / (aligned_sectors as f64) * 100.0).min(100.0);

        on_progress(&GenerationProgress {
            current_sectors: done_sectors,
            total_sectors: aligned_sectors,
            mb_written,
            speed_mb_s,
            percent,
            stage: format!("Калибровка ({})...", pattern.id()),
        });
    }

    writer.flush()?;
    if options.drop_page_cache {
        unsafe {
            libc::posix_fadvise(raw_fd, 0, total_bytes_written as i64, libc::POSIX_FADV_DONTNEED);
        }
    }

    let sidecar = DvdIsoSidecar {
        format: "dvd-calibration-rs-v1".into(),
        total_sectors: params.total_sectors,
        usable_sectors: effective_sectors,
        start_lba: 0,
        fill_sectors: aligned_sectors,
        read_compatibility: params.dvd_read_compatibility,
        compatibility_changes,
        inner_radius_mm: params.inner_radius_mm,
        outer_radius_mm: params.outer_radius_mm,
        channel_bit_nm: params.channel_bit_nm,
        pitch_linear: params.pitch_linear,
        pitch_quadratic: params.pitch_quadratic,
        pitch_cubic: params.pitch_cubic,
        start_angle_deg: params.start_angle_deg,
        clockwise: params.clockwise,
    };
    let sidecar_path = PathBuf::from(format!("{}.json", output_path.display()));
    let _ = atomic_write_json(&sidecar_path, &sidecar);

    Ok(sidecar)
}

/// Reads back an existing generated DVD `.iso` (automatically consulting `.iso.json` sidecar if present)
/// and renders an RGBA square preview showing how the physical disc surface looks!
pub fn render_dvd_iso_readback(
    iso_path: &Path,
    params_override: Option<&DiscParameters>,
    dim: usize,
    samples_per_sector: usize,
) -> Result<Vec<u8>> {
    if dim < 64 {
        return Err(DiscError::InvalidParameters("preview dim must be >= 64".into()));
    }
    let sidecar_path = PathBuf::from(format!("{}.json", iso_path.display()));
    let sidecar: Option<DvdIsoSidecar> = std::fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());

    let mut params = params_override.cloned().unwrap_or_default();
    let mut start_lba = 0u32;
    let mut mode = params.dvd_read_compatibility;
    if let Some(ref sc) = sidecar {
        if params_override.is_none() {
            params.inner_radius_mm = sc.inner_radius_mm;
            params.outer_radius_mm = sc.outer_radius_mm;
            params.total_sectors = sc.total_sectors;
            params.usable_sectors = sc.usable_sectors;
            params.channel_bit_nm = sc.channel_bit_nm;
            params.pitch_linear = sc.pitch_linear;
            params.pitch_quadratic = sc.pitch_quadratic;
            params.pitch_cubic = sc.pitch_cubic;
            params.start_angle_deg = sc.start_angle_deg;
            params.clockwise = sc.clockwise;
        }
        start_lba = sc.start_lba;
        mode = sc.read_compatibility;
    }

    let mut f = File::open(iso_path)?;
    let file_len = f.metadata()?.len();
    let file_sectors = (file_len / DVD_SECTOR_BYTES as u64) as u32;
    let end_lba = if let Some(ref sc) = sidecar {
        (sc.start_lba + sc.fill_sectors).min(file_sectors)
    } else {
        file_sectors
    };
    if end_lba <= start_lba {
        return Err(DiscError::InvalidParameters(
            "ISO file contains no readable sectors".into(),
        ));
    }

    let geom = DiscGeometry::new(&params)?;
    let scrambler = EcmaScrambler::new();

    let mut sums = vec![0u64; dim * dim];
    let mut counts = vec![0u32; dim * dim];

    let outer_r = params.outer_radius_mm.max(60.0);
    let half = (dim as f64 - 1.0) * 0.5;
    let step = (DVD_SECTOR_BYTES / samples_per_sector.clamp(1, DVD_SECTOR_BYTES)).max(1);

    f.seek(SeekFrom::Start(u64::from(start_lba) * DVD_SECTOR_BYTES as u64))?;
    let mut block_buf = vec![0u8; DVD_BLOCK_BYTES];
    let mut cur_lba = start_lba;

    while cur_lba + (DVD_SECTORS_PER_BLOCK as u32) <= end_lba {
        if f.read_exact(&mut block_buf).is_err() {
            break;
        }
        let block_first_ch = u64::from(cur_lba) * DVD_CHANNEL_BITS_PER_SECTOR;

        for sec in 0..DVD_SECTORS_PER_BLOCK {
            let lba = cur_lba + sec as u32;
            let psn = DVD_DEFAULT_PSN_OFFSET + lba;
            let sec_off = sec * DVD_SECTOR_BYTES;
            let mut byte_i = 0usize;
            while byte_i < DVD_SECTOR_BYTES {
                let q = scrambler.decode_q_byte(psn, byte_i, block_buf[sec_off + byte_i]);
                if let Some(gray) = classify_q_byte(q, byte_i, lba, mode) {
                    let ch_off = scrambler.payload_channel_offset(sec * DVD_SECTOR_BYTES + byte_i);
                    let (x_mm, y_raw) =
                        geom.dvd_channel_to_xy(block_first_ch + ch_off, params.channel_bit_nm);
                    let y_mm = -y_raw;
                    let px = ((x_mm / outer_r) * half + half).round() as isize;
                    let py = ((y_mm / outer_r) * half + half).round() as isize;
                    if px >= 0 && py >= 0 && (px as usize) < dim && (py as usize) < dim {
                        let idx = (py as usize) * dim + (px as usize);
                        sums[idx] += u64::from(gray);
                        counts[idx] += 1;
                    }
                }
                byte_i += step;
            }
        }
        cur_lba += DVD_SECTORS_PER_BLOCK as u32;
    }

    let mut out = vec![255u8; dim * dim * 4];
    for i in 0..(dim * dim) {
        let idx4 = i * 4;
        if counts[i] > 0 {
            let v = (sums[i] / u64::from(counts[i])).min(255) as u8;
            out[idx4] = v;
            out[idx4 + 1] = v;
            out[idx4 + 2] = v;
            out[idx4 + 3] = 255;
        } else {
            let x = (i % dim) as f64;
            let y = (i / dim) as f64;
            let x_mm = (x - half) / half * outer_r;
            let y_mm = (y - half) / half * outer_r;
            let r = (x_mm * x_mm + y_mm * y_mm).sqrt();
            if r < 7.5 || r > 60.0 {
                out[idx4] = 20;
                out[idx4 + 1] = 22;
                out[idx4 + 2] = 28;
                out[idx4 + 3] = 255;
            } else if r < params.inner_radius_mm || r > params.outer_radius_mm {
                out[idx4] = 52;
                out[idx4 + 1] = 56;
                out[idx4 + 2] = 68;
                out[idx4 + 3] = 255;
            } else {
                out[idx4] = 195;
                out[idx4 + 1] = 200;
                out[idx4 + 2] = 212;
                out[idx4 + 3] = 255;
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CalibrationReadbackStats {
    pub dark_fraction: f64,
    pub readback_contrast_pct: f64,
    pub pure_palette_pct: f64,
    pub rw_safe: bool,
}

#[inline]
fn dvd_byte_optical_luma(q: u8) -> f64 {
    match q {
        DVD_BLACK_BYTE => 0.0,
        DVD_WHITE_BYTE => 255.0,
        DVD_BRIDGE_BYTE => 165.0,
        // Write-safe black inserts (0x3B, 0x3C, 0x63, 0x64, 0x58, 0x5D, 0xB0, 0xB7)
        0x3B | 0x3C | 0x63 | 0x64 | 0x58 | 0x5D | 0xB0 | 0xB7 => 90.0,
        // Write-safe white inserts (0x90, 0x94, 0x98, 0x9D)
        0x90 | 0x94 | 0x98 | 0x9D => 205.0,
        _ => 128.0,
    }
}

/// Computes physical dark coverage and simulated optical Readback contrast for a calibration pattern
/// under the active `DiscParameters` (including `DvdReadCompatibilityMode`).
pub fn compute_calibration_readback_stats(
    pattern: CalibrationPattern,
    params: &DiscParameters,
) -> CalibrationReadbackStats {
    let dark_fraction = if let Ok(sampler) = CalibrationSampler::new(pattern, params) {
        let mut dark_cnt = 0usize;
        let mut total_cnt = 0usize;
        let r_steps = 36usize;
        let a_steps = 72usize;
        for ri in 0..r_steps {
            let r = params.inner_radius_mm
                + (params.outer_radius_mm - params.inner_radius_mm) * ((ri as f64) + 0.5)
                    / (r_steps as f64);
            for ai in 0..a_steps {
                let th = (ai as f64) * (2.0 * std::f64::consts::PI) / (a_steps as f64);
                if sampler.sample_xy(r * th.cos(), r * th.sin()) {
                    dark_cnt += 1;
                }
                total_cnt += 1;
            }
        }
        if total_cnt > 0 {
            (dark_cnt as f64) / (total_cnt as f64)
        } else {
            0.0
        }
    } else {
        0.0
    };

    if params.family != crate::params::DiscFamily::Dvd {
        return CalibrationReadbackStats {
            dark_fraction,
            readback_contrast_pct: 100.0,
            pure_palette_pct: 100.0,
            rw_safe: true,
        };
    }

    let scrambler = EcmaScrambler::new();
    let ownership = [1u8; DVD_SECTOR_BYTES];
    let sample_lbas = [16u32, 150_000u32];
    let mut black_sum = 0.0;
    let mut white_sum = 0.0;
    let mut pure_count = 0usize;
    let mut total_bytes = 0usize;

    for &lba in &sample_lbas {
        let psn = DVD_DEFAULT_PSN_OFFSET + lba;
        let mask = scrambler.mask_for_psn(psn);
        for &is_dark in &[true, false] {
            let mut payload = [0u8; DVD_SECTOR_BYTES];
            for (i, slot) in payload.iter_mut().enumerate() {
                *slot = scrambler.encode_byte(psn, i, is_dark);
            }
            if params.dvd_read_compatibility.is_enabled() {
                apply_read_compatibility_sector(
                    &mut payload,
                    mask,
                    &ownership,
                    lba,
                    params.dvd_read_compatibility,
                );
            }
            for (i, &b) in payload.iter().enumerate() {
                let q = scrambler.decode_q_byte(psn, i, b);
                if q == DVD_BLACK_BYTE || q == DVD_WHITE_BYTE {
                    pure_count += 1;
                }
                total_bytes += 1;
                let luma = dvd_byte_optical_luma(q);
                if is_dark {
                    black_sum += luma;
                } else {
                    white_sum += luma;
                }
            }
        }
    }

    let half_bytes = (total_bytes / 2).max(1) as f64;
    let avg_black = black_sum / half_bytes;
    let avg_white = white_sum / half_bytes;
    let contrast_pct = ((avg_white - avg_black) / 255.0 * 100.0).clamp(0.0, 100.0);
    let pure_pct = ((pure_count as f64) / (total_bytes.max(1) as f64) * 100.0).clamp(0.0, 100.0);
    let rw_safe = matches!(
        params.dvd_read_compatibility,
        DvdReadCompatibilityMode::WriteSafeStrong | DvdReadCompatibilityMode::WriteSafeZone
    );

    CalibrationReadbackStats {
        dark_fraction,
        readback_contrast_pct: contrast_pct,
        pure_palette_pct: pure_pct,
        rw_safe,
    }
}
