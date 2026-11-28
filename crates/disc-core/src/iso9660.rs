use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use chrono::{DateTime, Datelike, Timelike, Utc};
use crate::error::{DiscError, Result};
use crate::params::DVD_SECTOR_BYTES;

const PVD_LBA: u32 = 16;
const FIRST_META_LBA: u32 = 19;

#[derive(Debug, Clone)]
struct IsoEntry {
    name: String,
    iso_name: String,
    joliet_name: String,
    is_dir: bool,
    source_path: Option<PathBuf>,
    size: u64,
    children: Vec<usize>,
    parent: usize,
    dir_number: u16,
    iso_dir_lba: u32,
    iso_dir_bytes: u32,
    joliet_dir_lba: u32,
    joliet_dir_bytes: u32,
    file_lba: u32,
}

#[derive(Debug, Clone)]
pub struct IsoLayoutPlan {
    pub source_directory: PathBuf,
    pub volume_sectors: u32,
    pub primary_label: String,
    pub joliet_label: String,
    pub files_at_outer_ring: bool,
    pub file_count: usize,
    pub directory_count: usize,
    pub file_bytes: u64,
    pub metadata_end_lba_exclusive: u32,
    pub file_data_start_lba: u32,
    pub data_end_lba_exclusive: u32,
    pub drawing_start_lba: u32,
    pub drawing_end_lba_exclusive: u32,
    nodes: Vec<IsoEntry>,
    dir_order: Vec<usize>,
    iso_pt_bytes: u32,
    iso_pt_l_lba: u32,
    iso_pt_m_lba: u32,
    joliet_pt_bytes: u32,
    joliet_pt_l_lba: u32,
    joliet_pt_m_lba: u32,
    timestamp: DateTime<Utc>,
}

impl IsoLayoutPlan {
    pub fn plan(
        source_dir: &Path,
        volume_sectors: u32,
        volume_label: &str,
        files_at_outer_ring: bool,
        block_align: u32,
    ) -> Result<Self> {
        if volume_sectors <= FIRST_META_LBA + 16 {
            return Err(DiscError::Filesystem(
                "Volume sector capacity too small for ISO9660/Joliet metadata".into(),
            ));
        }
        if !source_dir.is_dir() {
            return Err(DiscError::Filesystem(format!(
                "Data directory does not exist: {}",
                source_dir.display()
            )));
        }

        let primary_label = normalize_primary_label(volume_label);
        let joliet_label = normalize_joliet_label(volume_label);

        let mut nodes = vec![IsoEntry {
            name: String::new(),
            iso_name: String::new(),
            joliet_name: String::new(),
            is_dir: true,
            source_path: None,
            size: 0,
            children: Vec::new(),
            parent: 0,
            dir_number: 1,
            iso_dir_lba: 0,
            iso_dir_bytes: 0,
            joliet_dir_lba: 0,
            joliet_dir_bytes: 0,
            file_lba: 0,
        }];

        read_tree_recursive(source_dir, 0, &mut nodes)?;

        // BFS directory numbering (ISO9660 path table requirement: parents before children)
        let mut dir_order = Vec::new();
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(0usize);
        while let Some(idx) = queue.pop_front() {
            let num = (dir_order.len() + 1) as u16;
            nodes[idx].dir_number = num;
            dir_order.push(idx);
            let children = nodes[idx].children.clone();
            for c in children {
                if nodes[c].is_dir {
                    queue.push_back(c);
                }
            }
        }

        assign_identifiers(&mut nodes);

        // Compute path table sizes
        let mut iso_pt_bytes = 0u32;
        let mut joliet_pt_bytes = 0u32;
        for &d_idx in &dir_order {
            let iso_id_len = if d_idx == 0 { 1 } else { nodes[d_idx].iso_name.len() as u32 };
            let iso_rec = 8 + iso_id_len + (iso_id_len & 1);
            iso_pt_bytes += iso_rec;

            let j_id_len = if d_idx == 0 { 1 } else { nodes[d_idx].joliet_name.encode_utf16().count() as u32 * 2 };
            let j_rec = 8 + j_id_len + (j_id_len & 1);
            joliet_pt_bytes += j_rec;
        }

        let iso_pt_sectors = bytes_to_sectors(iso_pt_bytes);
        let joliet_pt_sectors = bytes_to_sectors(joliet_pt_bytes);

        let mut cursor = FIRST_META_LBA;
        let iso_pt_l_lba = cursor;
        cursor += iso_pt_sectors;
        let iso_pt_m_lba = cursor;
        cursor += iso_pt_sectors;
        let joliet_pt_l_lba = cursor;
        cursor += joliet_pt_sectors;
        let joliet_pt_m_lba = cursor;
        cursor += joliet_pt_sectors;

        // Directory sectors (Primary & Joliet)
        for &d_idx in &dir_order {
            let sz = measure_dir_bytes(&nodes, d_idx, false);
            nodes[d_idx].iso_dir_lba = cursor;
            nodes[d_idx].iso_dir_bytes = sz;
            cursor += bytes_to_sectors(sz);
        }
        for &d_idx in &dir_order {
            let sz = measure_dir_bytes(&nodes, d_idx, true);
            nodes[d_idx].joliet_dir_lba = cursor;
            nodes[d_idx].joliet_dir_bytes = sz;
            cursor += bytes_to_sectors(sz);
        }

        let metadata_end_lba_exclusive = cursor;

        // Collect all files
        let mut file_indices = Vec::new();
        let mut total_file_sectors = 0u64;
        let mut file_bytes = 0u64;
        for (i, n) in nodes.iter().enumerate() {
            if !n.is_dir {
                file_indices.push(i);
                file_bytes += n.size;
                total_file_sectors += u64::from(bytes_to_sectors_u64(n.size).max(1));
            }
        }

        let align = block_align.max(1);
        let (file_data_start_lba, data_end_lba_exclusive, drawing_start_lba, drawing_end_lba_exclusive) =
            if files_at_outer_ring {
                let total_u32 = u32::try_from(total_file_sectors)
                    .map_err(|_| DiscError::Filesystem("File data exceeds 32-bit LBA range".into()))?;
                if u64::from(metadata_end_lba_exclusive) + u64::from(total_u32) + u64::from(align)
                    > u64::from(volume_sectors)
                {
                    return Err(DiscError::Filesystem(
                        "Files do not fit on disc with drawing area".into(),
                    ));
                }
                let start = volume_sectors - total_u32;
                let mut f_cur = start;
                for &fi in &file_indices {
                    nodes[fi].file_lba = f_cur;
                    f_cur += bytes_to_sectors_u64(nodes[fi].size).max(1);
                }
                let draw_start = align_up(metadata_end_lba_exclusive, align);
                let draw_end = (start / align) * align;
                if draw_end <= draw_start || draw_end - draw_start < align {
                    return Err(DiscError::Filesystem(
                        "No complete aligned block remains for drawing".into(),
                    ));
                }
                (start, f_cur, draw_start, draw_end)
            } else {
                let mut f_cur = metadata_end_lba_exclusive;
                for &fi in &file_indices {
                    nodes[fi].file_lba = f_cur;
                    let secs = bytes_to_sectors_u64(nodes[fi].size).max(1);
                    f_cur = f_cur.checked_add(secs).ok_or_else(|| {
                        DiscError::Filesystem("LBA overflow placing files".into())
                    })?;
                }
                let draw_start = align_up(f_cur, align);
                let draw_end = (volume_sectors / align) * align;
                if draw_end <= draw_start || draw_end - draw_start < align {
                    return Err(DiscError::Filesystem(
                        "Files leave no complete aligned block for drawing".into(),
                    ));
                }
                (metadata_end_lba_exclusive, f_cur, draw_start, draw_end)
            };

        Ok(Self {
            source_directory: source_dir.to_path_buf(),
            volume_sectors,
            primary_label,
            joliet_label,
            files_at_outer_ring,
            file_count: file_indices.len(),
            directory_count: dir_order.len(),
            file_bytes,
            metadata_end_lba_exclusive,
            file_data_start_lba,
            data_end_lba_exclusive,
            drawing_start_lba,
            drawing_end_lba_exclusive,
            nodes,
            dir_order,
            iso_pt_bytes,
            iso_pt_l_lba,
            iso_pt_m_lba,
            joliet_pt_bytes,
            joliet_pt_l_lba,
            joliet_pt_m_lba,
            timestamp: Utc::now(),
        })
    }

    pub fn write_metadata_prefix<W: Write + Seek>(&self, out: &mut W, pad_to_lba: u32) -> Result<()> {
        let zeros = [0u8; DVD_SECTOR_BYTES];
        for _ in 0..PVD_LBA {
            out.write_all(&zeros)?;
        }

        // LBA 16: PVD
        let pvd = self.build_volume_descriptor(false);
        out.write_all(&pvd)?;
        // LBA 17: SVD (Joliet)
        let svd = self.build_volume_descriptor(true);
        out.write_all(&svd)?;
        // LBA 18: Terminator
        let mut term = [0u8; DVD_SECTOR_BYTES];
        term[0] = 255;
        term[1..6].copy_from_slice(b"CD001");
        term[6] = 1;
        out.write_all(&term)?;

        // Path tables
        let iso_pt_l = self.build_path_table(false, false);
        write_padded_sectors(out, &iso_pt_l)?;
        let iso_pt_m = self.build_path_table(false, true);
        write_padded_sectors(out, &iso_pt_m)?;
        let j_pt_l = self.build_path_table(true, false);
        write_padded_sectors(out, &j_pt_l)?;
        let j_pt_m = self.build_path_table(true, true);
        write_padded_sectors(out, &j_pt_m)?;

        // Directories
        for &d_idx in &self.dir_order {
            let dir_bytes = self.build_dir_bytes(d_idx, false);
            write_padded_sectors(out, &dir_bytes)?;
        }
        for &d_idx in &self.dir_order {
            let dir_bytes = self.build_dir_bytes(d_idx, true);
            write_padded_sectors(out, &dir_bytes)?;
        }

        if !self.files_at_outer_ring {
            self.write_files_payload(out)?;
        }

        let current_lba = (out.stream_position()? / DVD_SECTOR_BYTES as u64) as u32;
        if pad_to_lba > current_lba {
            for _ in current_lba..pad_to_lba {
                out.write_all(&zeros)?;
            }
        }
        Ok(())
    }

    pub fn write_outer_files_suffix<W: Write + Seek>(&self, out: &mut W) -> Result<()> {
        if !self.files_at_outer_ring {
            return Ok(());
        }
        let target_offset = u64::from(self.file_data_start_lba) * DVD_SECTOR_BYTES as u64;
        let cur = out.stream_position()?;
        let zeros = [0u8; DVD_SECTOR_BYTES];
        if target_offset > cur {
            let gap_secs = ((target_offset - cur) / DVD_SECTOR_BYTES as u64) as u32;
            for _ in 0..gap_secs {
                out.write_all(&zeros)?;
            }
        } else if cur != target_offset {
            out.seek(SeekFrom::Start(target_offset))?;
        }
        self.write_files_payload(out)?;
        let end_cur = out.stream_position()?;
        let total_bytes = u64::from(self.volume_sectors) * DVD_SECTOR_BYTES as u64;
        if total_bytes > end_cur {
            let tail_secs = ((total_bytes - end_cur) / DVD_SECTOR_BYTES as u64) as u32;
            for _ in 0..tail_secs {
                out.write_all(&zeros)?;
            }
        }
        Ok(())
    }

    fn write_files_payload<W: Write>(&self, out: &mut W) -> Result<()> {
        let mut buf = vec![0u8; 64 * 1024];
        for n in &self.nodes {
            if n.is_dir {
                continue;
            }
            if let Some(ref src) = n.source_path {
                let mut f = File::open(src)?;
                let mut written = 0u64;
                while written < n.size {
                    let to_read = ((n.size - written) as usize).min(buf.len());
                    let read = f.read(&mut buf[..to_read])?;
                    if read == 0 {
                        break;
                    }
                    out.write_all(&buf[..read])?;
                    written += read as u64;
                }
                let target_secs = bytes_to_sectors_u64(n.size).max(1) as u64;
                let target_bytes = target_secs * DVD_SECTOR_BYTES as u64;
                if target_bytes > written {
                    let pad = (target_bytes - written) as usize;
                    let zeros = vec![0u8; pad];
                    out.write_all(&zeros)?;
                }
            }
        }
        Ok(())
    }

    fn build_volume_descriptor(&self, joliet: bool) -> [u8; DVD_SECTOR_BYTES] {
        let mut sec = [0u8; DVD_SECTOR_BYTES];
        sec[0] = if joliet { 2 } else { 1 };
        sec[1..6].copy_from_slice(b"CD001");
        sec[6] = 1; // version

        if joliet {
            write_ucs2be_padded(&mut sec[8..40], "");
            write_ucs2be_padded(&mut sec[40..72], &self.joliet_label);
            sec[88..91].copy_from_slice(b"%/E");
        } else {
            write_ascii_padded(&mut sec[8..40], "");
            write_ascii_padded(&mut sec[40..72], &self.primary_label);
        }

        write_both32(&mut sec[80..88], self.volume_sectors);
        write_both16(&mut sec[120..124], 1); // volume set size
        write_both16(&mut sec[124..128], 1); // sequence number
        write_both16(&mut sec[128..132], DVD_SECTOR_BYTES as u16);

        let (pt_size, pt_l, pt_m, root_lba, root_size) = if joliet {
            (
                self.joliet_pt_bytes,
                self.joliet_pt_l_lba,
                self.joliet_pt_m_lba,
                self.nodes[0].joliet_dir_lba,
                self.nodes[0].joliet_dir_bytes,
            )
        } else {
            (
                self.iso_pt_bytes,
                self.iso_pt_l_lba,
                self.iso_pt_m_lba,
                self.nodes[0].iso_dir_lba,
                self.nodes[0].iso_dir_bytes,
            )
        };

        write_both32(&mut sec[132..140], pt_size);
        sec[140..144].copy_from_slice(&pt_l.to_le_bytes());
        sec[148..152].copy_from_slice(&pt_m.to_be_bytes());

        // Root directory record (34 bytes) at offset 156
        let root_rec = build_dir_record(&[0], true, root_lba, root_size, self.timestamp);
        sec[156..156 + 34].copy_from_slice(&root_rec[..34]);

        write_ascii_padded(&mut sec[190..318], ""); // Volume Set ID
        write_ascii_padded(&mut sec[318..446], ""); // Publisher
        write_ascii_padded(&mut sec[446..574], ""); // Preparer
        write_ascii_padded(&mut sec[574..702], "DISCIMAGESTUDIO-RUST");

        let dt_str = format!(
            "{:04}{:02}{:02}{:02}{:02}{:02}00",
            self.timestamp.year(),
            self.timestamp.month(),
            self.timestamp.day(),
            self.timestamp.hour(),
            self.timestamp.minute(),
            self.timestamp.second()
        );
        sec[813..829].copy_from_slice(dt_str.as_bytes());
        sec[830..846].copy_from_slice(dt_str.as_bytes());
        sec[847..864].copy_from_slice(b"0000000000000000\0");
        sec[864..881].copy_from_slice(b"0000000000000000\0");
        sec[881] = 1; // File structure version
        sec
    }

    fn build_path_table(&self, joliet: bool, big_endian: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for &d_idx in &self.dir_order {
            let n = &self.nodes[d_idx];
            let id_bytes: Vec<u8> = if d_idx == 0 {
                vec![0]
            } else if joliet {
                encode_ucs2be(&n.joliet_name)
            } else {
                n.iso_name.as_bytes().to_vec()
            };
            let id_len = id_bytes.len() as u8;
            let lba = if joliet { n.joliet_dir_lba } else { n.iso_dir_lba };
            let parent_num = self.nodes[n.parent].dir_number;

            out.push(id_len);
            out.push(0); // ext attr
            if big_endian {
                out.extend_from_slice(&lba.to_be_bytes());
                out.extend_from_slice(&parent_num.to_be_bytes());
            } else {
                out.extend_from_slice(&lba.to_le_bytes());
                out.extend_from_slice(&parent_num.to_le_bytes());
            }
            out.extend_from_slice(&id_bytes);
            if id_bytes.len() % 2 == 1 {
                out.push(0);
            }
        }
        out
    }

    fn build_dir_bytes(&self, d_idx: usize, joliet: bool) -> Vec<u8> {
        let n = &self.nodes[d_idx];
        let p = &self.nodes[n.parent];
        let self_lba = if joliet { n.joliet_dir_lba } else { n.iso_dir_lba };
        let self_bytes = if joliet { n.joliet_dir_bytes } else { n.iso_dir_bytes };
        let parent_lba = if joliet { p.joliet_dir_lba } else { p.iso_dir_lba };
        let parent_bytes = if joliet { p.joliet_dir_bytes } else { p.iso_dir_bytes };

        let mut records = Vec::new();
        records.push(build_dir_record(&[0], true, self_lba, self_bytes, self.timestamp));
        records.push(build_dir_record(&[1], true, parent_lba, parent_bytes, self.timestamp));

        let mut children = n.children.clone();
        if joliet {
            children.sort_by(|&a, &b| self.nodes[a].joliet_name.cmp(&self.nodes[b].joliet_name));
        } else {
            children.sort_by(|&a, &b| self.nodes[a].iso_name.cmp(&self.nodes[b].iso_name));
        }

        for c_idx in children {
            let c = &self.nodes[c_idx];
            let id = if joliet {
                let mut s = c.joliet_name.clone();
                if !c.is_dir {
                    s.push_str(";1");
                }
                encode_ucs2be(&s)
            } else {
                let mut s = c.iso_name.clone();
                if !c.is_dir {
                    s.push_str(";1");
                }
                s.into_bytes()
            };
            let (lba, size) = if c.is_dir {
                if joliet {
                    (c.joliet_dir_lba, c.joliet_dir_bytes)
                } else {
                    (c.iso_dir_lba, c.iso_dir_bytes)
                }
            } else {
                (c.file_lba, c.size as u32)
            };
            records.push(build_dir_record(&id, c.is_dir, lba, size, self.timestamp));
        }

        pack_dir_records(&records)
    }
}

fn measure_dir_bytes(nodes: &[IsoEntry], d_idx: usize, joliet: bool) -> u32 {
    let n = &nodes[d_idx];
    let mut rec_lens = vec![34usize, 34usize]; // '.' and '..'
    for &c_idx in &n.children {
        let c = &nodes[c_idx];
        let id_len = if joliet {
            let extra = if c.is_dir { 0 } else { 2 };
            (c.joliet_name.encode_utf16().count() + extra) * 2
        } else {
            let extra = if c.is_dir { 0 } else { 2 };
            c.iso_name.len() + extra
        };
        let mut len = 33 + id_len;
        if len % 2 == 1 {
            len += 1;
        }
        rec_lens.push(len);
    }

    let mut pos_in_sec = 0usize;
    let mut total = 0usize;
    for len in rec_lens {
        if pos_in_sec + len > DVD_SECTOR_BYTES {
            total += DVD_SECTOR_BYTES - pos_in_sec;
            pos_in_sec = 0;
        }
        total += len;
        pos_in_sec += len;
    }
    let sectors = total.div_ceil(DVD_SECTOR_BYTES).max(1);
    (sectors * DVD_SECTOR_BYTES) as u32
}

fn pack_dir_records(records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos_in_sec = 0usize;
    for rec in records {
        if pos_in_sec + rec.len() > DVD_SECTOR_BYTES {
            out.resize(out.len() + (DVD_SECTOR_BYTES - pos_in_sec), 0);
            pos_in_sec = 0;
        }
        out.extend_from_slice(rec);
        pos_in_sec += rec.len();
    }
    if pos_in_sec > 0 {
        out.resize(out.len() + (DVD_SECTOR_BYTES - pos_in_sec), 0);
    }
    out
}

fn build_dir_record(
    id: &[u8],
    is_dir: bool,
    lba: u32,
    size: u32,
    ts: DateTime<Utc>,
) -> Vec<u8> {
    let mut len = 33 + id.len();
    if len % 2 == 1 {
        len += 1;
    }
    let mut rec = vec![0u8; len];
    rec[0] = len as u8;
    rec[1] = 0;
    write_both32(&mut rec[2..10], lba);
    write_both32(&mut rec[10..18], size);
    rec[18] = (ts.year() - 1900).clamp(0, 255) as u8;
    rec[19] = ts.month() as u8;
    rec[20] = ts.day() as u8;
    rec[21] = ts.hour() as u8;
    rec[22] = ts.minute() as u8;
    rec[23] = ts.second() as u8;
    rec[24] = 0; // UTC
    rec[25] = if is_dir { 2 } else { 0 };
    write_both16(&mut rec[28..32], 1);
    rec[32] = id.len() as u8;
    rec[33..33 + id.len()].copy_from_slice(id);
    rec
}

fn read_tree_recursive(dir: &Path, parent_idx: usize, nodes: &mut Vec<IsoEntry>) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let idx = nodes.len();
        if meta.is_dir() {
            nodes.push(IsoEntry {
                name: name.clone(),
                iso_name: String::new(),
                joliet_name: String::new(),
                is_dir: true,
                source_path: None,
                size: 0,
                children: Vec::new(),
                parent: parent_idx,
                dir_number: 0,
                iso_dir_lba: 0,
                iso_dir_bytes: 0,
                joliet_dir_lba: 0,
                joliet_dir_bytes: 0,
                file_lba: 0,
            });
            nodes[parent_idx].children.push(idx);
            read_tree_recursive(&path, idx, nodes)?;
        } else if meta.is_file() {
            let size = meta.len();
            if size > u64::from(u32::MAX) {
                return Err(DiscError::Filesystem(format!(
                    "File '{}' exceeds 4 GiB ISO9660 single-extent limit",
                    path.display()
                )));
            }
            nodes.push(IsoEntry {
                name,
                iso_name: String::new(),
                joliet_name: String::new(),
                is_dir: false,
                source_path: Some(path),
                size,
                children: Vec::new(),
                parent: parent_idx,
                dir_number: 0,
                iso_dir_lba: 0,
                iso_dir_bytes: 0,
                joliet_dir_lba: 0,
                joliet_dir_bytes: 0,
                file_lba: 0,
            });
            nodes[parent_idx].children.push(idx);
        }
    }
    Ok(())
}

fn assign_identifiers(nodes: &mut [IsoEntry]) {
    for d_idx in 0..nodes.len() {
        if !nodes[d_idx].is_dir {
            continue;
        }
        let children = nodes[d_idx].children.clone();
        let mut used_iso = std::collections::HashSet::new();
        let mut used_joliet = std::collections::HashSet::new();
        for c_idx in children {
            let raw = nodes[c_idx].name.clone();
            let iso = make_unique_iso_name(&raw, &mut used_iso);
            let jol = make_unique_joliet_name(&raw, &mut used_joliet);
            nodes[c_idx].iso_name = iso;
            nodes[c_idx].joliet_name = jol;
        }
    }
}

fn make_unique_iso_name(name: &str, used: &mut std::collections::HashSet<String>) -> String {
    let base: String = name
        .to_ascii_uppercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .take(30)
        .collect();
    let mut candidate = if base.is_empty() {
        "FILE".to_string()
    } else {
        base.clone()
    };
    let mut n = 1usize;
    while !used.insert(candidate.clone()) {
        let suffix = format!("_{}", n);
        let max_base = 30usize.saturating_sub(suffix.len());
        let trimmed: String = base.chars().take(max_base).collect();
        candidate = format!("{}{}", trimmed, suffix);
        n += 1;
    }
    candidate
}

fn make_unique_joliet_name(name: &str, used: &mut std::collections::HashSet<String>) -> String {
    let base: String = name.chars().take(60).collect();
    let mut candidate = if base.is_empty() {
        "File".to_string()
    } else {
        base.clone()
    };
    let mut n = 1usize;
    while !used.insert(candidate.clone()) {
        let suffix = format!("_{}", n);
        let max_base = 60usize.saturating_sub(suffix.len());
        let trimmed: String = base.chars().take(max_base).collect();
        candidate = format!("{}{}", trimmed, suffix);
        n += 1;
    }
    candidate
}

fn normalize_primary_label(label: &str) -> String {
    let s: String = label
        .to_ascii_uppercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .take(32)
        .collect();
    if s.is_empty() { "DISC_IMAGE".into() } else { s }
}

fn normalize_joliet_label(label: &str) -> String {
    let s: String = label.chars().take(16).collect();
    if s.is_empty() { "DISC_IMAGE".into() } else { s }
}

fn write_ascii_padded(dst: &mut [u8], s: &str) {
    dst.fill(b' ');
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len());
    dst[..n].copy_from_slice(&bytes[..n]);
}

fn write_ucs2be_padded(dst: &mut [u8], s: &str) {
    for chunk in dst.chunks_exact_mut(2) {
        chunk[0] = 0x00;
        chunk[1] = 0x20;
    }
    let encoded = encode_ucs2be(s);
    let n = encoded.len().min(dst.len());
    dst[..n].copy_from_slice(&encoded[..n]);
}

fn encode_ucs2be(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_be_bytes());
    }
    out
}

fn write_both16(dst: &mut [u8], val: u16) {
    dst[0..2].copy_from_slice(&val.to_le_bytes());
    dst[2..4].copy_from_slice(&val.to_be_bytes());
}

fn write_both32(dst: &mut [u8], val: u32) {
    dst[0..4].copy_from_slice(&val.to_le_bytes());
    dst[4..8].copy_from_slice(&val.to_be_bytes());
}

fn write_padded_sectors<W: Write>(out: &mut W, data: &[u8]) -> Result<()> {
    out.write_all(data)?;
    let rem = data.len() % DVD_SECTOR_BYTES;
    if rem != 0 {
        let pad = vec![0u8; DVD_SECTOR_BYTES - rem];
        out.write_all(&pad)?;
    }
    Ok(())
}

fn bytes_to_sectors(bytes: u32) -> u32 {
    bytes.div_ceil(DVD_SECTOR_BYTES as u32).max(1)
}

fn bytes_to_sectors_u64(bytes: u64) -> u32 {
    bytes.div_ceil(DVD_SECTOR_BYTES as u64) as u32
}

fn align_up(val: u32, align: u32) -> u32 {
    val.div_ceil(align) * align
}
