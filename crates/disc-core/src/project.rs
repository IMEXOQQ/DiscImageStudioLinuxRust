use std::fs;
use std::path::{Path, PathBuf};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use crate::error::Result;
use crate::params::{
    DiscFamily, DiscParameters, DvdReadCompatibilityMode, ImageLayer, ImageTransform, ToneProfile,
};
use crate::presets::{app_config_dir, atomic_write_json};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDocument {
    pub schema_version: u32,
    pub name: String,
    #[serde(default)]
    pub preset_id: String,
    pub parameters: DiscParameters,
    #[serde(default)]
    pub image_path: String,
    #[serde(default)]
    pub layers: Vec<ImageLayer>,
    #[serde(default)]
    pub output_path: String,
    #[serde(default)]
    pub data_directory: String,
    #[serde(default = "default_volume_label")]
    pub volume_label: String,
    #[serde(default)]
    pub files_at_outer_ring: bool,
    #[serde(default = "default_true")]
    pub write_cue: bool,
    #[serde(default = "default_true")]
    pub cd_interleave: bool,
    #[serde(default)]
    pub calibration_session_path: Option<String>,
    pub created_utc: DateTime<Utc>,
    pub modified_utc: DateTime<Utc>,
}

fn default_volume_label() -> String {
    "DISC_IMAGE".to_string()
}
fn default_true() -> bool {
    true
}

impl Default for ProjectDocument {
    fn default() -> Self {
        Self::new("Новый проект", DiscFamily::Dvd)
    }
}

impl ProjectDocument {
    pub fn new(name: impl Into<String>, family: DiscFamily) -> Self {
        let now = Utc::now();
        let parameters = match family {
            DiscFamily::Cd => DiscParameters::default_cd(),
            DiscFamily::Dvd => DiscParameters::default_dvd(),
            DiscFamily::BluRay => DiscParameters::default_bluray(),
        };
        Self {
            schema_version: 3,
            name: name.into(),
            preset_id: match family {
                DiscFamily::Cd => "cd-80".into(),
                DiscFamily::Dvd => "dvd-5-120mm".into(),
                DiscFamily::BluRay => "bd-r-sl-25gb".into(),
            },
            parameters,
            image_path: String::new(),
            layers: Vec::new(),
            output_path: String::new(),
            data_directory: String::new(),
            volume_label: "DISC_IMAGE".to_string(),
            files_at_outer_ring: false,
            write_cue: true,
            cd_interleave: true,
            calibration_session_path: None,
            created_utc: now,
            modified_utc: now,
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)?;
        let doc: Self = serde_json::from_str(&raw)?;
        doc.parameters.validate()?;
        Ok(doc)
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        self.parameters.validate()?;
        self.modified_utc = Utc::now();
        atomic_write_json(path, self)
    }

    pub fn set_transform(&mut self, transform: ImageTransform) {
        self.parameters.transform = transform;
    }

    pub fn set_tone(&mut self, tone: ToneProfile) {
        self.parameters.tone = tone;
    }

    pub fn set_dvd_compatibility(&mut self, mode: DvdReadCompatibilityMode) {
        self.parameters.dvd_read_compatibility = mode;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentProjectEntry {
    pub path: String,
    pub name: String,
    pub family: DiscFamily,
    pub modified_utc: DateTime<Utc>,
}

pub struct RecentProjectsStore {
    store_path: PathBuf,
    entries: Vec<RecentProjectEntry>,
}

impl RecentProjectsStore {
    pub fn load_default() -> Self {
        Self::load_from_path(app_config_dir().join("recent_projects.json"))
    }

    pub fn load_from_path(store_path: PathBuf) -> Self {
        let mut entries = Vec::new();
        if let Ok(raw) = fs::read_to_string(&store_path) {
            if let Ok(parsed) = serde_json::from_str::<Vec<RecentProjectEntry>>(&raw) {
                entries = parsed
                    .into_iter()
                    .filter(|e| Path::new(&e.path).exists())
                    .collect();
            }
        }
        Self { store_path, entries }
    }

    pub fn entries(&self) -> &[RecentProjectEntry] {
        &self.entries
    }

    pub fn add(&mut self, path: &Path, name: &str, family: DiscFamily) -> Result<()> {
        let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let abs_str = abs.to_string_lossy().to_string();
        self.entries.retain(|e| e.path != abs_str);
        self.entries.insert(
            0,
            RecentProjectEntry {
                path: abs_str,
                name: name.to_string(),
                family,
                modified_utc: Utc::now(),
            },
        );
        self.entries.truncate(12);
        atomic_write_json(&self.store_path, &self.entries)
    }

    pub fn remove(&mut self, path: &str) -> Result<()> {
        self.entries.retain(|e| e.path != path);
        atomic_write_json(&self.store_path, &self.entries)
    }

    pub fn clear(&mut self) -> Result<()> {
        self.entries.clear();
        atomic_write_json(&self.store_path, &self.entries)
    }
}
