use std::fs;
use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};
use crate::error::Result;
use crate::params::{DiscFamily, DiscParameters, BD_CHANNEL_BIT_NM};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscPreset {
    pub id: String,
    pub name: String,
    pub family: DiscFamily,
    pub inner_radius_mm: f64,
    pub outer_radius_mm: f64,
    pub total_sectors: u32,
    pub usable_sectors: u32,
    #[serde(default = "default_bit_nm")]
    pub channel_bit_nm: f64,
    #[serde(default = "default_vel")]
    pub linear_velocity_mm_s: f64,
    #[serde(default)]
    pub pitch_linear: f64,
    #[serde(default)]
    pub pitch_quadratic: f64,
    #[serde(default)]
    pub pitch_cubic: f64,
    #[serde(default)]
    pub bluray_invert_mapping: bool,
    #[serde(default)]
    pub media_id_hints: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub is_user: bool,
    #[serde(default)]
    pub calibrated_speed: Option<f64>,
    #[serde(default)]
    pub preferred_burn_tool: Option<String>,
    #[serde(default)]
    pub burn_fifo_mb: Option<u32>,
    #[serde(default)]
    pub pass_speed_flag: Option<bool>,
}

fn default_bit_nm() -> f64 {
    133.3
}
fn default_vel() -> f64 {
    1200.0
}

impl DiscPreset {
    pub fn apply_to(&self, base: &DiscParameters) -> DiscParameters {
        let mut out = base.clone();
        out.family = self.family;
        out.inner_radius_mm = self.inner_radius_mm;
        out.outer_radius_mm = self.outer_radius_mm;
        out.total_sectors = self.total_sectors;
        out.usable_sectors = self.usable_sectors;
        out.channel_bit_nm = self.channel_bit_nm;
        out.linear_velocity_mm_s = self.linear_velocity_mm_s;
        out.pitch_linear = self.pitch_linear;
        out.pitch_quadratic = self.pitch_quadratic;
        out.pitch_cubic = self.pitch_cubic;
        out.bluray_invert_mapping = self.bluray_invert_mapping;
        if out.family != DiscFamily::Cd && out.tone.levels == 4 {
            out.tone.levels = 2;
        }
        out
    }

    pub fn from_params(
        id: impl Into<String>,
        name: impl Into<String>,
        description: impl Into<String>,
        params: &DiscParameters,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            family: params.family,
            inner_radius_mm: params.inner_radius_mm,
            outer_radius_mm: params.outer_radius_mm,
            total_sectors: params.total_sectors,
            usable_sectors: params.usable_sectors,
            channel_bit_nm: params.channel_bit_nm,
            linear_velocity_mm_s: params.linear_velocity_mm_s,
            pitch_linear: params.pitch_linear,
            pitch_quadratic: params.pitch_quadratic,
            pitch_cubic: params.pitch_cubic,
            bluray_invert_mapping: params.bluray_invert_mapping,
            media_id_hints: Vec::new(),
            description: description.into(),
            is_user: true,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        }
    }
}

pub fn builtin_presets() -> Vec<DiscPreset> {
    vec![
        // --- DVD Presets ---
        DiscPreset {
            id: "dvd-5-120mm".into(),
            name: "DVD-5 Стандарт (120 мм, 4.7 ГБ)".into(),
            family: DiscFamily::Dvd,
            inner_radius_mm: 24.0,
            outer_radius_mm: 58.0,
            total_sectors: 2_295_104,
            usable_sectors: 2_295_104,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            bluray_invert_mapping: false,
            media_id_hints: vec![],
            description: "Стандартный однослойный DVD-5 (ISO/IEC 16448): 24.0–58.0 мм, 2 295 104 сектора.".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "verbatim-dvd-plus-rw-94520-95043".into(),
            name: "Verbatim DVD+RW 94520/95043 (MKM A02, откалиброван)".into(),
            family: DiscFamily::Dvd,
            inner_radius_mm: 23.980218014466367,
            outer_radius_mm: 57.992242964473164,
            total_sectors: 2_295_104,
            usable_sectors: 2_295_104,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: -1.1634886202119528e-5,
            pitch_quadratic: -3.3979833896105916e-7,
            pitch_cubic: 4.091381687648905e-6,
            bluray_invert_mapping: false,
            media_id_hints: vec!["MKM/A02".into(), "MKM A02".into(), "MKM".into()],
            description: "Откалиброванный пресет для многоразового Verbatim DVD+RW (MID: MKM A02).".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "verbatim-dvd-r-azo-43533".into(),
            name: "Verbatim DVD-R AZO 43533/43523 (MCC 03RG20, откалиброван)".into(),
            family: DiscFamily::Dvd,
            inner_radius_mm: 23.991460627731737,
            outer_radius_mm: 57.964893657925366,
            total_sectors: 2_297_888,
            usable_sectors: 2_297_888,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: -3.9256854319227684e-5,
            pitch_quadratic: 6.964795915429256e-5,
            pitch_cubic: -4.670918950137523e-5,
            bluray_invert_mapping: false,
            media_id_hints: vec!["MCC 03RG20".into(), "MCC03RG20".into()],
            description: "Откалиброванный Verbatim DVD-R AZO (MID: MCC 03RG20), кубический шаг дорожек.".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "verbatim-dvd-plus-r-azo-43498".into(),
            name: "Verbatim DVD+R AZO 43498 (откалиброван)".into(),
            family: DiscFamily::Dvd,
            inner_radius_mm: 23.954070288547207,
            outer_radius_mm: 57.981456053451275,
            total_sectors: 2_295_104,
            usable_sectors: 2_295_104,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: -1.1055153059816393e-5,
            pitch_quadratic: -1.7233535436312236e-6,
            pitch_cubic: 5.55123860136712e-6,
            bluray_invert_mapping: false,
            media_id_hints: vec!["MCC 004".into()],
            description: "Откалиброванный Verbatim DVD+R AZO 43498.".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "philips-dvd-plus-r".into(),
            name: "PHILIPS DVD+R (откалиброван)".into(),
            family: DiscFamily::Dvd,
            inner_radius_mm: 24.157723798864616,
            outer_radius_mm: 57.8810391592571,
            total_sectors: 2_295_104,
            usable_sectors: 2_295_104,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: -0.00015487792452410765,
            pitch_quadratic: 0.0001962455822194293,
            pitch_cubic: -8.668360288829189e-5,
            bluray_invert_mapping: false,
            media_id_hints: vec!["PHILIPS".into(), "CMC MAG".into()],
            description: "Откалиброванный PHILIPS DVD+R с кубической коррекцией.".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "ritek-dvd-plus-r-e-series".into(),
            name: "Ritek DVD+R E-Series (откалиброван)".into(),
            family: DiscFamily::Dvd,
            inner_radius_mm: 24.048201325754512,
            outer_radius_mm: 58.02648816120639,
            total_sectors: 2_295_104,
            usable_sectors: 2_295_104,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 0.00004448895078187968,
            pitch_quadratic: -0.00010130233076827166,
            pitch_cubic: 0.00006625808735161595,
            bluray_invert_mapping: false,
            media_id_hints: vec!["RITEK F16".into(), "RITEK R03".into()],
            description: "Откалиброванный Ritek DVD+R E-Series.".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "ritek-dvd-plus-rw-4x".into(),
            name: "Ritek Excellent X DVD+RW 4x (RITEK-004-48, откалиброван)".into(),
            family: DiscFamily::Dvd,
            inner_radius_mm: 23.94175055849737,
            outer_radius_mm: 58.14381800018976,
            total_sectors: 2_295_104,
            usable_sectors: 2_295_104,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 2.527588772812498e-5,
            pitch_quadratic: -6.043471664833591e-6,
            pitch_cubic: -8.489947530016172e-8,
            bluray_invert_mapping: false,
            media_id_hints: vec!["RITEK 004".into(), "RITEK-004".into()],
            description: "Откалиброванный Ritek DVD+RW 4x (MID: RITEK-004-48).".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "ritek-dvd-r-e-series".into(),
            name: "Ritek DVD-R E-Series (откалиброван)".into(),
            family: DiscFamily::Dvd,
            inner_radius_mm: 24.063109184084034,
            outer_radius_mm: 58.23373375457525,
            total_sectors: 2_298_496,
            usable_sectors: 2_297_888,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: -3.222943028173041e-6,
            pitch_quadratic: 1.0507210681810583e-5,
            pitch_cubic: -8.562064227346657e-6,
            bluray_invert_mapping: false,
            media_id_hints: vec!["RITEK F1".into()],
            description: "Откалиброванный Ritek DVD-R E-Series.".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "dvd-5-80mm".into(),
            name: "Mini DVD 80 мм (1.4 ГБ)".into(),
            family: DiscFamily::Dvd,
            inner_radius_mm: 24.0,
            outer_radius_mm: 38.0,
            total_sectors: 714_544,
            usable_sectors: 713_936,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            bluray_invert_mapping: false,
            media_id_hints: vec![],
            description: "Однослойный 8 см mini-DVD.".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        // --- CD Presets ---
        DiscPreset {
            id: "cd-80".into(),
            name: "CD-R 80 мин (700 МБ, Стандарт)".into(),
            family: DiscFamily::Cd,
            inner_radius_mm: 24.5,
            outer_radius_mm: 56.8,
            total_sectors: 359_849,
            usable_sectors: 359_847,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            bluray_invert_mapping: false,
            media_id_hints: vec![],
            description: "ECMA-130 / ISO/IEC 10149: 1200 мм/с, 80 мин, 359 849 секторов.".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "verbatim-azo-43438".into(),
            name: "Verbatim CD-R AZO 43438 (откалиброван)".into(),
            family: DiscFamily::Cd,
            inner_radius_mm: 24.837775,
            outer_radius_mm: 58.020875,
            total_sectors: 359_848,
            usable_sectors: 359_846,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            bluray_invert_mapping: false,
            media_id_hints: vec!["97m34s23f".into()],
            description: "Откалиброванный Verbatim CD-R AZO (MID: 97m34s23f).".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "ritek-medical-aqua".into(),
            name: "Ritek Medical Aqua CD-R (откалиброван)".into(),
            family: DiscFamily::Cd,
            inner_radius_mm: 24.911275,
            outer_radius_mm: 57.931155,
            total_sectors: 359_845,
            usable_sectors: 359_843,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            bluray_invert_mapping: false,
            media_id_hints: vec!["97m15s17f".into()],
            description: "Откалиброванный Ritek Medical Aqua CD-R (MID: 97m15s17f).".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "cd-74".into(),
            name: "CD-R 74 мин (650 МБ, Стандарт)".into(),
            family: DiscFamily::Cd,
            inner_radius_mm: 24.5,
            outer_radius_mm: 56.8,
            total_sectors: 333_000,
            usable_sectors: 332_998,
            channel_bit_nm: 133.3,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            bluray_invert_mapping: false,
            media_id_hints: vec![],
            description: "Стандартный CD-R 74 мин (333 000 секторов).".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        // --- Blu-ray Presets ---
        DiscPreset {
            id: "bd-r-sl-25gb".into(),
            name: "BD-R 25 ГБ Стандарт (120 мм)".into(),
            family: DiscFamily::BluRay,
            inner_radius_mm: 24.0,
            outer_radius_mm: 58.0,
            total_sectors: 12_219_392,
            usable_sectors: 12_219_392,
            channel_bit_nm: BD_CHANNEL_BIT_NM,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            bluray_invert_mapping: false,
            media_id_hints: vec![],
            description: "ISO/IEC 30190 однослойный BD-R 25 ГБ: 24–58 мм, 12 219 392 сектора.".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "bd-r-verbatim-64099".into(),
            name: "Verbatim BD-R 64099/64293 (CMCMAG-BA5, откалиброван)".into(),
            family: DiscFamily::BluRay,
            inner_radius_mm: 23.987042157339335,
            outer_radius_mm: 57.987960341783236,
            total_sectors: 12_219_392,
            usable_sectors: 12_219_392,
            channel_bit_nm: BD_CHANNEL_BIT_NM,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 0.0,
            pitch_quadratic: 0.0,
            pitch_cubic: 0.0,
            bluray_invert_mapping: false,
            media_id_hints: vec!["CMCMAG-BA5".into()],
            description: "Откалиброванный Verbatim BD-R (MID: CMCMAG-BA5).".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
        DiscPreset {
            id: "bd-re-verbatim-43614".into(),
            name: "Verbatim BD-RE 43614 (CMCMAG-CN2, откалиброван)".into(),
            family: DiscFamily::BluRay,
            inner_radius_mm: 23.987215945206195,
            outer_radius_mm: 57.9887794672236,
            total_sectors: 12_219_392,
            usable_sectors: 12_219_392,
            channel_bit_nm: BD_CHANNEL_BIT_NM,
            linear_velocity_mm_s: 1200.0,
            pitch_linear: 9.828857433309327e-6,
            pitch_quadratic: -2.23099595737756e-5,
            pitch_cubic: 1.4515048946969683e-5,
            bluray_invert_mapping: false,
            media_id_hints: vec!["CMCMAG-CN2".into()],
            description: "Откалиброванный многоразовый Verbatim BD-RE (MID: CMCMAG-CN2).".into(),
            is_user: false,
            calibrated_speed: None,
            preferred_burn_tool: None,
            burn_fifo_mb: None,
            pass_speed_flag: None,
        },
    ]
}

pub fn app_config_dir() -> PathBuf {
    if let Some(cfg) = dirs::config_dir() {
        let dir = cfg.join("disc-image-studio-rs");
        if fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
    }
    let fallback = std::env::temp_dir().join("disc-image-studio-rs");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

pub struct PresetStore {
    config_path: PathBuf,
    presets: Vec<DiscPreset>,
}

impl PresetStore {
    pub fn load_default() -> Self {
        let path = app_config_dir().join("user_presets.json");
        Self::load_from_path(path)
    }

    pub fn load_from_path(config_path: PathBuf) -> Self {
        let mut presets = builtin_presets();
        if let Ok(raw) = fs::read_to_string(&config_path) {
            if let Ok(mut user_presets) = serde_json::from_str::<Vec<DiscPreset>>(&raw) {
                for p in &mut user_presets {
                    p.is_user = true;
                }
                for up in user_presets {
                    presets.retain(|existing| existing.id != up.id);
                    presets.push(up);
                }
            }
        }
        Self { config_path, presets }
    }

    pub fn all(&self) -> &[DiscPreset] {
        &self.presets
    }

    pub fn by_family(&self, family: DiscFamily) -> Vec<&DiscPreset> {
        self.presets.iter().filter(|p| p.family == family).collect()
    }

    pub fn by_id(&self, id: &str) -> Option<&DiscPreset> {
        self.presets.iter().find(|p| p.id == id)
    }

    /// Stable unique ID that also survives deleting the most recently created preset.
    pub fn unique_id_for_name(&self, name: &str) -> String {
        let slug: String = name
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let slug = slug.trim_matches('-');
        let base = if slug.is_empty() { "preset" } else { slug };
        let mut id = format!("user-{base}");
        let mut index = 2;
        while self.by_id(&id).is_some() {
            id = format!("user-{base}-{index}");
            index += 1;
        }
        id
    }

    pub fn suggest_for_media(&self, media_type: &str, media_id: Option<&str>) -> Option<&DiscPreset> {
        if let Some(mid) = media_id {
            let mid_up = mid.to_ascii_uppercase();
            let mid_compact = mid_up.replace(['/', '-', ' '], "");
            for p in &self.presets {
                for hint in &p.media_id_hints {
                    let h_up = hint.to_ascii_uppercase();
                    let h_compact = h_up.replace(['/', '-', ' '], "");
                    if mid_up.contains(&h_up) || mid_compact.contains(&h_compact) {
                        return Some(p);
                    }
                }
            }
        }
        let m_up = media_type.to_ascii_uppercase();
        if m_up.contains("DVD+RW") {
            return self.by_id("verbatim-dvd-plus-rw-94520-95043");
        }
        if m_up.contains("DVD-R") {
            return self.by_id("verbatim-dvd-r-azo-43533");
        }
        if m_up.contains("DVD+R") {
            return self.by_id("verbatim-dvd-plus-r-azo-43498");
        }
        if m_up.contains("DVD") {
            return self.by_id("dvd-5-120mm");
        }
        if m_up.contains("CD") {
            return self.by_id("cd-80");
        }
        if m_up.contains("BD-RE") {
            return self.by_id("bd-re-verbatim-43614");
        }
        if m_up.contains("BD") {
            return self.by_id("bd-r-sl-25gb");
        }
        None
    }

    pub fn save_user_preset(&mut self, mut preset: DiscPreset) -> Result<()> {
        preset.is_user = true;
        self.presets.retain(|p| p.id != preset.id);
        self.presets.push(preset);
        self.persist_user_presets()
    }

    pub fn delete_user_preset(&mut self, id: &str) -> Result<bool> {
        let before = self.presets.len();
        self.presets.retain(|p| !(p.is_user && p.id == id));
        let removed = self.presets.len() != before;
        if removed {
            self.persist_user_presets()?;
        }
        Ok(removed)
    }

    fn persist_user_presets(&self) -> Result<()> {
        let user: Vec<&DiscPreset> = self.presets.iter().filter(|p| p.is_user).collect();
        atomic_write_json(&self.config_path, &user)
    }
}

pub(crate) fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let json = serde_json::to_string_pretty(value)?;
    fs::write(&tmp, json)?;
    fs::rename(&tmp, path)?;
    Ok(())
}
