use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::dvd::GenerationProgress;
use crate::error::{DiscError, Result};
use crate::geometry::DiscGeometry;
use crate::params::{
    composite_layers_at, CdByteOrder, DiscParameters, ImageLayer, LoadedLayer, ToneProfile,
    CD_SECTOR_BYTES,
};
use crate::patterns::{CalibrationPattern, CalibrationSampler};

pub const CD_BYTES_PER_FRAME: usize = 24;
pub const CD_FRAMES_PER_CYCLE: usize = 109;
pub const CD_RING_SIZE: usize = CD_FRAMES_PER_CYCLE * CD_BYTES_PER_FRAME;

pub const CD_TWO_LEVEL_PALETTE: [u8; 2] = [0x0D, 0xAA];
pub const CD_FOUR_LEVEL_PALETTE: [u8; 4] = [0x0D, 0x10, 0x63, 0xAA];

/// Builds exact ECMA-130 / cdimage CIRC delay table for 24-byte frames.
pub fn build_cd_delay_table() -> [i32; CD_BYTES_PER_FRAME] {
    let k0_even = [0, 8, 16, 2, 10, 18];
    let k0_odd = [4, 12, 20, 6, 14, 22];
    let mut table = [0i32; CD_BYTES_PER_FRAME];
    for i in 0..12 {
        let odd = (i & 1) != 0;
        let mult = (i as i32) * 4 + if odd { 2 } else { 3 };
        table[i] = if odd { 1 } else { 0 } - (CD_BYTES_PER_FRAME as i32) * mult + k0_even[i / 2];
    }
    for i in 12..CD_BYTES_PER_FRAME {
        let odd = ((i - 12) & 1) != 0;
        let mult = ((i as i32) + 4) * 4 + if odd { 0 } else { 1 };
        table[i] =
            if odd { 1 } else { 0 } - (CD_BYTES_PER_FRAME as i32) * mult + k0_odd[(i - 12) / 2];
    }
    table
}

/// Maps source grey (0..255) to CD-DA palette byte (2 or 4 levels) using ToneProfile.
#[inline]
pub fn map_cd_tone(gray: u8, tone: &ToneProfile, sample_index: u64) -> u8 {
    map_cd_tone_at(gray, 0.0, 0.0, tone, sample_index)
}

#[inline]
pub fn map_cd_tone_at(
    gray: u8,
    x_mm: f64,
    y_mm: f64,
    tone: &ToneProfile,
    sample_index: u64,
) -> u8 {
    if tone.is_legacy_binary() {
        return if gray < 128 {
            CD_TWO_LEVEL_PALETTE[0]
        } else {
            CD_TWO_LEVEL_PALETTE[1]
        };
    }
    let palette: &[u8] = if tone.levels == 4 {
        &CD_FOUR_LEVEL_PALETTE
    } else {
        &CD_TWO_LEVEL_PALETTE
    };
    let last = palette.len() - 1;
    let adj = tone.adjusted_gray(gray) as f64;
    let pos = (adj / 255.0).clamp(0.0, 1.0) * (last as f64);
    let idx = pos as usize;
    if idx >= last {
        return palette[last];
    }
    let frac = pos - (idx as f64);
    let mut threshold = 0.5;
    if tone.dither_strength > 0.0 && tone.algorithm != crate::params::DitherAlgorithm::Threshold {
        let phase = tone.dither_phase(x_mm, y_mm, sample_index);
        threshold += tone.dither_strength.clamp(0.0, 1.0) * (phase - 0.5);
    }
    if frac >= threshold {
        palette[idx + 1]
    } else {
        palette[idx]
    }
}

#[inline]
pub fn cd_palette_display_gray(palette_byte: u8) -> u8 {
    match palette_byte {
        0x0D => 0,
        0x10 => 85,
        0x21 => 96,
        0x28 => 160,
        0x63 => 170,
        0xAA => 255,
        other => other,
    }
}

pub struct CddaInterleaver {
    ring: Vec<u8>,
    sector: Vec<u8>,
    head: i32,
    input_pos: usize,
    sector_pos: usize,
    delay_table: [i32; CD_BYTES_PER_FRAME],
    byte_order: CdByteOrder,
}

impl CddaInterleaver {
    pub fn new(byte_order: CdByteOrder) -> Self {
        Self {
            ring: vec![0u8; CD_RING_SIZE],
            sector: vec![0u8; CD_SECTOR_BYTES],
            head: (CD_FRAMES_PER_CYCLE - 1) as i32,
            input_pos: 0,
            sector_pos: 0,
            delay_table: build_cd_delay_table(),
            byte_order,
        }
    }

    #[inline]
    pub fn push_byte<W: Write>(&mut self, val: u8, out: &mut W) -> Result<()> {
        let ring_target = (self.head * (CD_BYTES_PER_FRAME as i32)
            + (self.input_pos as i32)
            + self.delay_table[self.input_pos])
            .rem_euclid(CD_RING_SIZE as i32) as usize;
        self.ring[ring_target] = val;

        let read_target = (self.head as usize) * CD_BYTES_PER_FRAME + self.input_pos;
        self.sector[self.sector_pos] = self.ring[read_target];
        self.sector_pos += 1;

        self.input_pos += 1;
        if self.input_pos >= CD_BYTES_PER_FRAME {
            self.input_pos = 0;
            self.head += 1;
            if self.head >= CD_FRAMES_PER_CYCLE as i32 {
                self.head = 0;
            }
        }

        if self.sector_pos >= CD_SECTOR_BYTES {
            self.sector_pos = 0;
            write_cd_sector(out, &mut self.sector, self.byte_order)?;
        }
        Ok(())
    }

    pub fn flush<W: Write>(&mut self, out: &mut W) -> Result<()> {
        if self.sector_pos > 0 {
            self.sector[self.sector_pos..].fill(0);
            write_cd_sector(out, &mut self.sector, self.byte_order)?;
            self.sector_pos = 0;
        }
        Ok(())
    }
}

fn write_cd_sector<W: Write>(out: &mut W, sector: &mut [u8], order: CdByteOrder) -> Result<()> {
    if order == CdByteOrder::LittleEndian {
        for pair in sector.chunks_exact_mut(2) {
            pair.swap(0, 1);
        }
    }
    out.write_all(sector)?;
    Ok(())
}

fn write_wav_header<W: Write>(out: &mut W, data_bytes: u64) -> Result<()> {
    let data_u32 = u32::try_from(data_bytes).map_err(|_| {
        DiscError::InvalidParameters("CD WAV payload exceeds 4 GiB RIFF limit".into())
    })?;
    let riff_size = data_u32.saturating_add(36);
    let mut hdr = [0u8; 44];
    hdr[0..4].copy_from_slice(b"RIFF");
    hdr[4..8].copy_from_slice(&riff_size.to_le_bytes());
    hdr[8..12].copy_from_slice(b"WAVE");
    hdr[12..16].copy_from_slice(b"fmt ");
    hdr[16..20].copy_from_slice(&16u32.to_le_bytes());
    hdr[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    hdr[22..24].copy_from_slice(&2u16.to_le_bytes()); // stereo
    hdr[24..28].copy_from_slice(&44_100u32.to_le_bytes());
    hdr[28..32].copy_from_slice(&176_400u32.to_le_bytes());
    hdr[32..34].copy_from_slice(&4u16.to_le_bytes());
    hdr[34..36].copy_from_slice(&16u16.to_le_bytes());
    hdr[36..40].copy_from_slice(b"data");
    hdr[40..44].copy_from_slice(&data_u32.to_le_bytes());
    out.write_all(&hdr)?;
    Ok(())
}

pub fn generate_cd_audio_disc<F>(
    output_path: &Path,
    cue_path: Option<&Path>,
    image_rgba: Option<&[u8]>,
    img_w: usize,
    img_h: usize,
    params: &DiscParameters,
    interleave: bool,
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
    generate_cd_layers_disc(
        output_path,
        cue_path,
        slice,
        params,
        interleave,
        cancel,
        on_progress,
    )
}

pub fn generate_cd_layers_disc<F>(
    output_path: &Path,
    cue_path: Option<&Path>,
    layers: &[LoadedLayer<'_>],
    params: &DiscParameters,
    interleave: bool,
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

    let is_wav = output_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(true);
    let byte_order = if is_wav {
        CdByteOrder::LittleEndian
    } else {
        CdByteOrder::BigEndian
    };

    let usable_sectors = params.usable_sectors;
    let data_bytes = u64::from(usable_sectors) * (CD_SECTOR_BYTES as u64);

    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(output_path)?;
    let raw_fd = file.as_raw_fd();
    let mut writer = BufWriter::with_capacity(1024 * 1024, file);
    if is_wav {
        write_wav_header(&mut writer, data_bytes)?;
    }

    let mut interleaver = CddaInterleaver::new(byte_order);
    let mut direct_sector = vec![0u8; CD_SECTOR_BYTES];

    let sampling_r_o = geom.usable_outer_radius_mm(params);
    let r_i = params.inner_radius_mm;
    let r_o = params.outer_radius_mm;

    let start_time = Instant::now();
    let mut total_written = if is_wav { 44u64 } else { 0u64 };
    let mut last_fadvise = 0u64;

    for sec in 0..usable_sectors {
        if cancel.load(Ordering::Relaxed) {
            drop(writer);
            let _ = std::fs::remove_file(output_path);
            return Err(DiscError::Cancelled);
        }

        for byte_i in 0..CD_SECTOR_BYTES {
            let sample_id = u64::from(sec) * (CD_SECTOR_BYTES as u64) + (byte_i as u64);
            let (x_mm, y_mm) = geom.cd_byte_to_xy(sample_id, params.total_sectors);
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

            let val = map_cd_tone_at(lum, x_mm, y_mm, &eff_tone, sample_id);

            if interleave {
                interleaver.push_byte(val, &mut writer)?;
            } else {
                direct_sector[byte_i] = val;
            }
        }

        if !interleave {
            write_cd_sector(&mut writer, &mut direct_sector, byte_order)?;
        }

        total_written += CD_SECTOR_BYTES as u64;
        if total_written - last_fadvise >= 8 * 1024 * 1024 {
            writer.flush()?;
            let len = (total_written - last_fadvise) as i64;
            unsafe {
                libc::posix_fadvise(raw_fd, last_fadvise as i64, len, libc::POSIX_FADV_DONTNEED);
            }
            last_fadvise = total_written;
        }

        if sec % 512 == 0 || sec + 1 == usable_sectors {
            let elapsed = start_time.elapsed().as_secs_f64();
            let mb = (total_written as f64) / (1024.0 * 1024.0);
            let speed = if elapsed > 0.05 { mb / elapsed } else { 0.0 };
            let pct = ((sec + 1) as f64) / (usable_sectors as f64) * 100.0;
            on_progress(&GenerationProgress {
                current_sectors: sec + 1,
                total_sectors: usable_sectors,
                mb_written: mb,
                speed_mb_s: speed,
                percent: pct,
                stage: "Генерация CD-Audio...".into(),
            });
        }
    }

    if interleave {
        interleaver.flush(&mut writer)?;
    }
    writer.flush()?;
    unsafe {
        libc::posix_fadvise(raw_fd, 0, total_written as i64, libc::POSIX_FADV_DONTNEED);
    }

    if let Some(cue_p) = cue_path {
        let mut cue = File::create(cue_p)?;
        let base_wav = output_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("track01.wav");
        writeln!(cue, "FILE \"{}\" WAVE", base_wav)?;
        writeln!(cue, "  TRACK 01 AUDIO")?;
        writeln!(cue, "    INDEX 01 00:00:00")?;
    }

    Ok(())
}

pub fn generate_cd_calibration_disc<F>(
    output_path: &Path,
    cue_path: Option<&Path>,
    pattern: CalibrationPattern,
    params: &DiscParameters,
    interleave: bool,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(&GenerationProgress),
{
    params.validate()?;
    let geom = DiscGeometry::new(params)?;
    let sampler = CalibrationSampler::new(pattern, params)?;
    let is_wav = output_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(true);
    let byte_order = if is_wav {
        CdByteOrder::LittleEndian
    } else {
        CdByteOrder::BigEndian
    };

    let usable_sectors = params.usable_sectors;
    let data_bytes = u64::from(usable_sectors) * (CD_SECTOR_BYTES as u64);

    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(output_path)?;
    let mut writer = BufWriter::with_capacity(1024 * 1024, file);
    if is_wav {
        write_wav_header(&mut writer, data_bytes)?;
    }

    let mut interleaver = CddaInterleaver::new(byte_order);
    let mut direct_sector = vec![0u8; CD_SECTOR_BYTES];

    for sec in 0..usable_sectors {
        if cancel.load(Ordering::Relaxed) {
            drop(writer);
            let _ = std::fs::remove_file(output_path);
            return Err(DiscError::Cancelled);
        }

        for byte_i in 0..CD_SECTOR_BYTES {
            let sample_id = u64::from(sec) * (CD_SECTOR_BYTES as u64) + (byte_i as u64);
            let (x_mm, y_mm) = geom.cd_byte_to_xy(sample_id, params.total_sectors);
            let dark = sampler.sample_xy(x_mm, y_mm);
            let val = if dark {
                CD_TWO_LEVEL_PALETTE[0]
            } else {
                CD_TWO_LEVEL_PALETTE[1]
            };
            if interleave {
                interleaver.push_byte(val, &mut writer)?;
            } else {
                direct_sector[byte_i] = val;
            }
        }
        if !interleave {
            write_cd_sector(&mut writer, &mut direct_sector, byte_order)?;
        }
        if sec % 1024 == 0 || sec + 1 == usable_sectors {
            on_progress(&GenerationProgress {
                current_sectors: sec + 1,
                total_sectors: usable_sectors,
                mb_written: ((sec as f64) * CD_SECTOR_BYTES as f64) / (1024.0 * 1024.0),
                speed_mb_s: 0.0,
                percent: ((sec + 1) as f64) / (usable_sectors as f64) * 100.0,
                stage: format!("Калибровка CD ({})...", pattern.id()),
            });
        }
    }

    if interleave {
        interleaver.flush(&mut writer)?;
    }
    writer.flush()?;

    if let Some(cue_p) = cue_path {
        let mut cue = File::create(cue_p)?;
        let base_wav = output_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("track01.wav");
        writeln!(cue, "FILE \"{}\" WAVE", base_wav)?;
        writeln!(cue, "  TRACK 01 AUDIO")?;
        writeln!(cue, "    INDEX 01 00:00:00")?;
    }

    Ok(())
}

/// Renders readback simulation from a generated CD `.wav` or `.raw` audio file.
/// Undoes CIRC delay interleave when `deinterleave == true`.
pub fn render_cd_track_readback(
    track_path: &Path,
    params: &DiscParameters,
    dim: usize,
    byte_step: usize,
    deinterleave: bool,
) -> Result<Vec<u8>> {
    let mut f = File::open(track_path)?;
    let total_len = f.metadata()?.len();
    let mut sig = [0u8; 12];
    let n = f.read(&mut sig)?;
    let is_wav = n == 12 && &sig[0..4] == b"RIFF" && &sig[8..12] == b"WAVE";
    let audio_offset = if is_wav { 44u64 } else { 0u64 };
    if total_len <= audio_offset {
        return Err(DiscError::InvalidParameters("CD track file is empty".into()));
    }
    let audio_len = total_len - audio_offset;
    let max_bytes = audio_len.min(u64::from(params.total_sectors) * CD_SECTOR_BYTES as u64);

    let geom = DiscGeometry::new(params)?;
    let delay_table = build_cd_delay_table();
    let max_lookahead = (CD_FRAMES_PER_CYCLE * CD_BYTES_PER_FRAME) + 256;

    let outer_r = params.outer_radius_mm.max(60.0);
    let half = (dim as f64 - 1.0) * 0.5;
    let step = byte_step.max(1);

    let mut sums = vec![0u64; dim * dim];
    let mut counts = vec![0u32; dim * dim];

    let window_size = 1024 * 1024usize;
    let mut buf = vec![0u8; window_size + max_lookahead];

    let mut win_start = 0u64;
    while win_start < max_bytes {
        let logical_count = (window_size as u64).min(max_bytes - win_start) as usize;
        let remaining = (audio_len - win_start) as usize;
        let wanted = buf.len().min(remaining);
        if wanted == 0 {
            break;
        }
        f.seek(SeekFrom::Start(audio_offset + win_start))?;
        let mut read_total = 0usize;
        while read_total < wanted {
            let r = f.read(&mut buf[read_total..wanted])?;
            if r == 0 {
                break;
            }
            read_total += r;
        }
        read_total &= !1;
        if is_wav {
            for pair in buf[..read_total].chunks_exact_mut(2) {
                pair.swap(0, 1);
            }
        }

        let mut logical = ((win_start + step as u64 - 1) / step as u64) * step as u64;
        if win_start == 0 {
            logical = 0;
        }
        while logical < win_start + logical_count as u64 {
            let file_idx = if deinterleave {
                let frame_pos = (logical as usize) % CD_BYTES_PER_FRAME;
                let file_off = ((CD_FRAMES_PER_CYCLE as i32 - 1) * CD_BYTES_PER_FRAME as i32
                    - delay_table[frame_pos]) as i64;
                (logical as i64 + file_off) - (win_start as i64)
            } else {
                (logical - win_start) as i64
            };

            if file_idx >= 0 && (file_idx as usize) < read_total {
                let gray = cd_palette_display_gray(buf[file_idx as usize]);
                let (x_mm, y_mm) = geom.cd_byte_to_xy(logical, params.total_sectors);
                let px = ((x_mm / outer_r) * half + half).round() as isize;
                let py = ((y_mm / outer_r) * half + half).round() as isize;
                if px >= 0 && py >= 0 && (px as usize) < dim && (py as usize) < dim {
                    let idx = (py as usize) * dim + (px as usize);
                    sums[idx] += u64::from(gray);
                    counts[idx] += 1;
                }
            }
            logical += step as u64;
        }

        win_start += window_size as u64;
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
