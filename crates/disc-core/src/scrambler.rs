use crate::params::{
    DvdReadCompatibilityMode, DVD_BLOCK_BYTES, DVD_SECTORS_PER_BLOCK, DVD_SECTOR_BYTES,
};

pub const DVD_BLACK_BYTE: u8 = 0xA5;
pub const DVD_WHITE_BYTE: u8 = 0x92;
pub const DVD_BRIDGE_BYTE: u8 = 0x9B;

const SCRAMBLER_PRESETS: [u16; 16] = [
    0x0001, 0x5500, 0x0002, 0x2A00,
    0x0004, 0x5400, 0x0008, 0x2800,
    0x0010, 0x5000, 0x0020, 0x2001,
    0x0040, 0x4002, 0x0080, 0x0005,
];

const WHITE_INSERTS: [u8; 4] = [0x90, 0x94, 0x98, 0x9D];
const LIGHT_BLACK_INSERTS: [u8; 4] = [0x3B, 0x3C, 0x63, 0x64];
const STRONG_BLACK_INSERTS: [u8; 4] = [0x58, 0x5D, 0xB0, 0xB7];
const LIGHT_PERIOD: usize = 4;
const STRONG_PERIOD: usize = 2;
const STRONG_ZONE_START_LBA: u32 = 100_000;
const STRONG_ZONE_END_LBA_EXCL: u32 = 300_000;

/// ECMA-267 16-preset scrambler + exact recording-frame channel offsets per block payload byte.
pub struct EcmaScrambler {
    masks: [[u8; DVD_SECTOR_BYTES]; 16],
    payload_channel_centers: [u32; DVD_BLOCK_BYTES],
}

impl EcmaScrambler {
    pub fn new() -> Self {
        let mut masks = [[0u8; DVD_SECTOR_BYTES]; 16];
        for (p, &init) in SCRAMBLER_PRESETS.iter().enumerate() {
            let mut reg = init;
            for byte in &mut masks[p] {
                *byte = (reg & 0xFF) as u8;
                for _ in 0..8 {
                    let incoming = ((reg >> 14) ^ (reg >> 10)) & 1;
                    reg = ((reg << 1) | incoming) & 0x7FFF;
                }
            }
        }

        let mut payload_channel_centers = [0u32; DVD_BLOCK_BYTES];
        for payload_idx in 0..DVD_BLOCK_BYTES {
            let sector = payload_idx / DVD_SECTOR_BYTES;
            let frame_idx = 12 + (payload_idx % DVD_SECTOR_BYTES);
            let ecc_row = (sector * 12) + (frame_idx / 172);
            let ecc_col = frame_idx % 172;

            let rec_row = if ecc_row < 192 {
                ecc_row + (ecc_row / 12)
            } else {
                13 * (ecc_row - 191) - 1
            };
            let rec_idx = (rec_row * 182) + ecc_col;
            let sync_frame = rec_idx / 91;
            let byte_in_sync = rec_idx % 91;
            payload_channel_centers[payload_idx] =
                ((sync_frame * 1488) + 32 + (byte_in_sync * 16) + 8) as u32;
        }

        Self {
            masks,
            payload_channel_centers,
        }
    }

    #[inline(always)]
    pub fn mask_for_psn(&self, psn: u32) -> &[u8; DVD_SECTOR_BYTES] {
        let idx = ((psn >> 4) & 0x0F) as usize;
        &self.masks[idx]
    }

    #[inline(always)]
    pub fn payload_channel_offset(&self, block_byte_idx: usize) -> u64 {
        self.payload_channel_centers[block_byte_idx] as u64
    }

    #[inline(always)]
    pub fn encode_byte(&self, psn: u32, byte_idx: usize, is_dark: bool) -> u8 {
        let q = if is_dark { DVD_BLACK_BYTE } else { DVD_WHITE_BYTE };
        q ^ self.mask_for_psn(psn)[byte_idx]
    }

    #[inline(always)]
    pub fn decode_q_byte(&self, psn: u32, byte_idx: usize, payload_byte: u8) -> u8 {
        payload_byte ^ self.mask_for_psn(psn)[byte_idx]
    }
}

impl Default for EcmaScrambler {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
pub fn uses_strong_black(mode: DvdReadCompatibilityMode, lba: u32) -> bool {
    mode == DvdReadCompatibilityMode::WriteSafeStrong
        || (mode == DvdReadCompatibilityMode::WriteSafeZone
            && (STRONG_ZONE_START_LBA..STRONG_ZONE_END_LBA_EXCL).contains(&lba))
}

/// Applies DVD read-compatibility bridge/write-safe byte substitutions in-place on one 2048-byte sector.
/// Only bytes with `ownership[i] != 0` are modified.
pub fn apply_read_compatibility_sector(
    payload: &mut [u8],
    mask: &[u8; DVD_SECTOR_BYTES],
    ownership: &[u8; DVD_SECTOR_BYTES],
    lba: u32,
    mode: DvdReadCompatibilityMode,
) -> usize {
    debug_assert_eq!(payload.len(), DVD_SECTOR_BYTES);
    match mode {
        DvdReadCompatibilityMode::Off => 0,
        DvdReadCompatibilityMode::WriteSafeLight
        | DvdReadCompatibilityMode::WriteSafeStrong
        | DvdReadCompatibilityMode::WriteSafeZone => {
            let strong = uses_strong_black(mode, lba);
            let black_period = if strong { STRONG_PERIOD } else { LIGHT_PERIOD };
            let black_inserts = if strong {
                &STRONG_BLACK_INSERTS
            } else {
                &LIGHT_BLACK_INSERTS
            };
            let mut changes = 0usize;
            let mut index = 0usize;
            while index < DVD_SECTOR_BYTES {
                if ownership[index] != 0 {
                    let q = payload[index] ^ mask[index];
                    let insert = if q == DVD_BLACK_BYTE {
                        Some(black_inserts[(index / black_period) % black_inserts.len()])
                    } else if q == DVD_WHITE_BYTE && (index % LIGHT_PERIOD == 0) {
                        Some(WHITE_INSERTS[(index / LIGHT_PERIOD) % WHITE_INSERTS.len()])
                    } else {
                        None
                    };
                    if let Some(ins) = insert {
                        payload[index] = ins ^ mask[index];
                        changes += 1;
                    }
                }
                index += black_period;
            }
            changes
        }
        DvdReadCompatibilityMode::Periodic9B16 => {
            let mut changes = 0usize;
            let mut index = 0usize;
            while index < DVD_SECTOR_BYTES {
                if ownership[index] != 0 {
                    let q = payload[index] ^ mask[index];
                    if q != DVD_BLACK_BYTE && q != DVD_BRIDGE_BYTE {
                        payload[index] = DVD_BRIDGE_BYTE ^ mask[index];
                        changes += 1;
                    }
                }
                index += 16;
            }
            changes
        }
        DvdReadCompatibilityMode::LegacyBridge9B => {
            const WINDOW: usize = 64;
            const MIN_PALETTE: usize = 58;
            let mut original = [0u8; DVD_SECTOR_BYTES];
            let mut prefix = [0usize; DVD_SECTOR_BYTES + 1];
            for i in 0..DVD_SECTOR_BYTES {
                let q = payload[i] ^ mask[i];
                original[i] = q;
                prefix[i + 1] = prefix[i] + usize::from(q == DVD_BLACK_BYTE || q == DVD_WHITE_BYTE);
            }
            let mut changes = 0usize;
            let mut i = 0usize;
            while i < DVD_SECTOR_BYTES {
                if original[i] != DVD_WHITE_BYTE {
                    i += 1;
                    continue;
                }
                let start = i;
                i += 1;
                while i < DVD_SECTOR_BYTES && original[i] == DVD_WHITE_BYTE {
                    i += 1;
                }
                if i - start < 2 || ownership[start] == 0 {
                    continue;
                }
                if start > 0 && (original[start - 1] == 0x75 || original[start - 1] == DVD_BRIDGE_BYTE) {
                    continue;
                }
                let forward = start + WINDOW <= DVD_SECTOR_BYTES
                    && (prefix[start + WINDOW] - prefix[start]) >= MIN_PALETTE;
                let backward = start + 1 >= WINDOW
                    && (prefix[start + 1] - prefix[start + 1 - WINDOW]) >= MIN_PALETTE;
                if !forward && !backward {
                    continue;
                }
                payload[start] = DVD_BRIDGE_BYTE ^ mask[start];
                changes += 1;
            }
            changes
        }
    }
}

/// Classifies a descrambled Q byte into grayscale luminance (0 = black, 255 = white, None = non-drawing/unclassified).
#[inline]
pub fn classify_q_byte(q: u8, byte_index: usize, lba: u32, mode: DvdReadCompatibilityMode) -> Option<u8> {
    if q == DVD_BLACK_BYTE {
        return Some(0);
    }
    if q == DVD_WHITE_BYTE {
        return Some(255);
    }
    match mode {
        DvdReadCompatibilityMode::WriteSafeLight
        | DvdReadCompatibilityMode::WriteSafeStrong
        | DvdReadCompatibilityMode::WriteSafeZone => {
            if byte_index % LIGHT_PERIOD == 0
                && q == WHITE_INSERTS[(byte_index / LIGHT_PERIOD) % WHITE_INSERTS.len()]
            {
                return Some(255);
            }
            let strong = uses_strong_black(mode, lba);
            let black_period = if strong { STRONG_PERIOD } else { LIGHT_PERIOD };
            let black_inserts = if strong {
                &STRONG_BLACK_INSERTS
            } else {
                &LIGHT_BLACK_INSERTS
            };
            if byte_index % black_period == 0
                && q == black_inserts[(byte_index / black_period) % black_inserts.len()]
            {
                return Some(0);
            }
            None
        }
        DvdReadCompatibilityMode::Periodic9B16 | DvdReadCompatibilityMode::LegacyBridge9B => {
            if q == DVD_BRIDGE_BYTE {
                Some(255)
            } else {
                None
            }
        }
        DvdReadCompatibilityMode::Off => None,
    }
}

pub const fn sectors_per_block() -> usize {
    DVD_SECTORS_PER_BLOCK
}
