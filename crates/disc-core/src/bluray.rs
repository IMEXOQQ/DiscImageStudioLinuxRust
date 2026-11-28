use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use rayon::prelude::*;

use crate::dvd::{GenerationOptions, GenerationProgress};
use crate::error::{DiscError, Result};
use crate::geometry::DiscGeometry;
use crate::params::{
    composite_layers_at, DiscParameters, ImageLayer, LoadedLayer, BD_SECTORS_PER_CLUSTER,
    DVD_SECTOR_BYTES,
};

pub const BD_THREE_T_BYTE: u8 = 0xAA;
pub const BD_SIX_T_BYTE: u8 = 0x44;
pub const BD_CLUSTER_BYTES: usize = (BD_SECTORS_PER_CLUSTER as usize) * DVD_SECTOR_BYTES; // 64 KB

/// Generates Blu-ray BD-R / BD-RE payload ISO (3T=0xAA / 6T=0x44 run-length mapping).
pub fn generate_bluray_iso<F>(
    output_path: &Path,
    image_rgba: Option<&[u8]>,
    img_w: usize,
    img_h: usize,
    params: &DiscParameters,
    options: &GenerationOptions,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<()>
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
    generate_bluray_layers_iso(output_path, slice, params, options, cancel, on_progress)
}

pub fn generate_bluray_layers_iso<F>(
    output_path: &Path,
    layers: &[LoadedLayer<'_>],
    params: &DiscParameters,
    options: &GenerationOptions,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(&GenerationProgress),
{
    params.validate()?;
    let geom = DiscGeometry::new(params)?;
    let tone = params.tone.normalized();
    let alpha_threshold = params.transform.alpha_threshold;

    let effective_sectors = match options.max_sectors {
        Some(limit) if limit > 0 && limit < params.usable_sectors => limit,
        _ => params.usable_sectors,
    };
    let aligned_sectors =
        ((effective_sectors / BD_SECTORS_PER_CLUSTER) * BD_SECTORS_PER_CLUSTER)
            .max(BD_SECTORS_PER_CLUSTER);
    let total_clusters = aligned_sectors / BD_SECTORS_PER_CLUSTER;
    let batch_clusters = options.batch_blocks.max(1);

    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(output_path)?;
    let raw_fd = file.as_raw_fd();
    let mut writer = BufWriter::with_capacity(batch_clusters * BD_CLUSTER_BYTES, file);

    let sampling_r_o = geom.usable_outer_radius_mm(params);
    let r_i = params.inner_radius_mm;
    let r_o = params.outer_radius_mm;
    let invert_map = params.bluray_invert_mapping;

    let start_time = Instant::now();
    let mut total_bytes = 0u64;
    let mut last_fadvise = 0i64;
    let mut cluster_idx = 0u32;

    while cluster_idx < total_clusters {
        if cancel.load(Ordering::Relaxed) {
            drop(writer);
            let _ = std::fs::remove_file(output_path);
            return Err(DiscError::Cancelled);
        }

        let count = (batch_clusters as u32).min(total_clusters - cluster_idx);
        let buffers: Vec<Vec<u8>> = (0..count)
            .into_par_iter()
            .map(|off| {
                let c_num = cluster_idx + off;
                let base_sec = c_num * BD_SECTORS_PER_CLUSTER;
                let mut buf = vec![0u8; BD_CLUSTER_BYTES];

                for sec in 0..BD_SECTORS_PER_CLUSTER {
                    let cur_sec = base_sec + sec;
                    let sec_off = (sec as usize) * DVD_SECTOR_BYTES;
                    for byte_i in 0..DVD_SECTOR_BYTES {
                        let sector_pos =
                            (cur_sec as f64) + ((byte_i as f64) + 0.5) / (DVD_SECTOR_BYTES as f64);
                        let (x_mm, y_mm) = geom.bd_sector_to_xy(sector_pos, params.total_sectors);
                        let r = (x_mm * x_mm + y_mm * y_mm).sqrt();

                        let (lum, eff_tone) = if r < r_i || r > r_o {
                            (255u8, tone)
                        } else {
                            let comp = composite_layers_at(layers, x_mm, y_mm, sampling_r_o, &tone);
                            if comp.alpha < alpha_threshold {
                                (255u8, tone)
                            } else {
                                (comp.lum, comp.tone)
                            }
                        };

                        let sample_id =
                            u64::from(cur_sec) * (DVD_SECTOR_BYTES as u64) + (byte_i as u64);
                        let mut is_dark =
                            !eff_tone.use_white_at(lum, x_mm, y_mm, sample_id, 128.0);
                        if invert_map {
                            is_dark = !is_dark;
                        }
                        buf[sec_off + byte_i] = if is_dark {
                            BD_THREE_T_BYTE
                        } else {
                            BD_SIX_T_BYTE
                        };
                    }
                }
                buf
            })
            .collect();

        for b in buffers {
            writer.write_all(&b)?;
            total_bytes += b.len() as u64;
        }

        if options.drop_page_cache && total_bytes >= (last_fadvise as u64) + 8 * 1024 * 1024 {
            writer.flush()?;
            let len = (total_bytes as i64) - last_fadvise;
            unsafe {
                libc::posix_fadvise(raw_fd, last_fadvise, len, libc::POSIX_FADV_DONTNEED);
            }
            last_fadvise = total_bytes as i64;
        }

        cluster_idx += count;
        let done_secs = cluster_idx * BD_SECTORS_PER_CLUSTER;
        let elapsed = start_time.elapsed().as_secs_f64();
        let mb = (total_bytes as f64) / (1024.0 * 1024.0);
        let speed = if elapsed > 0.05 { mb / elapsed } else { 0.0 };
        let pct = ((done_secs as f64) / (aligned_sectors as f64) * 100.0).min(100.0);

        on_progress(&GenerationProgress {
            current_sectors: done_secs,
            total_sectors: aligned_sectors,
            mb_written: mb,
            speed_mb_s: speed,
            percent: pct,
            stage: "Генерация Blu-ray ISO...".into(),
        });
    }

    writer.flush()?;
    if options.drop_page_cache {
        unsafe {
            libc::posix_fadvise(raw_fd, 0, total_bytes as i64, libc::POSIX_FADV_DONTNEED);
        }
    }

    Ok(())
}
