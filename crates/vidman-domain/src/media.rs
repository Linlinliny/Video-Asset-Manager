use crate::BackendPath;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Movie,
    Series,
    Anime,
    Variety,
    DocumentarySeries,
    Personal,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectType {
    File,
    Directory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectSnapshot {
    pub object_type: ObjectType,
    pub size: u64,
    pub modified_at: Option<DateTime<Utc>>,
    pub etag: Option<String>,
    pub quick_hash: Option<String>,
    pub backend_revision: Option<String>,
}

impl ObjectSnapshot {
    pub fn has_change_basis(&self) -> bool {
        self.modified_at.is_some()
            || self.etag.is_some()
            || self.quick_hash.is_some()
            || self.backend_revision.is_some()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionTags {
    pub resolution: Option<String>,
    pub source: Option<String>,
    pub dynamic_range: Option<String>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub audio_channels: Option<String>,
    pub languages: Vec<String>,
    pub subtitles: Vec<String>,
    pub release_group: Option<String>,
}

impl VersionTags {
    pub fn display(&self) -> String {
        let mut values = Vec::new();
        values.extend(self.resolution.clone());
        values.extend(self.source.clone());
        values.extend(self.dynamic_range.clone());
        values.extend(self.video_codec.clone());
        values.extend(self.audio_codec.clone());
        values.extend(self.audio_channels.clone());
        values.extend(self.languages.iter().cloned());
        values.extend(self.subtitles.iter().cloned());
        values.extend(self.release_group.clone());
        values.join(" ")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MediaInspectionMode {
    Quick,
    Detailed,
    #[default]
    Auto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedName {
    pub original: String,
    pub title: Option<String>,
    pub year: Option<u16>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub episode_end: Option<u32>,
    pub parse_reason: Option<String>,
    pub parse_confidence: u8,
    pub needs_user_confirmation: bool,
    pub version_tags: VersionTags,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedAsset {
    pub id: String,
    pub path: BackendPath,
    pub file_name: String,
    pub extension: String,
    pub snapshot: ObjectSnapshot,
    pub parsed: ParsedName,
    pub media_kind: MediaKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResult {
    pub schema_version: String,
    pub task_id: uuid::Uuid,
    pub backend_id: String,
    pub root_path: BackendPath,
    pub complete: bool,
    pub assets: Vec<ScannedAsset>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EpisodeMetadata {
    pub season: u32,
    pub episode: u32,
    pub title: Option<String>,
    pub air_date: Option<String>,
    pub overview: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetadataDraft {
    pub schema_version: String,
    pub media_type: MediaKind,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<u16>,
    pub release_date: Option<String>,
    pub overview: Option<String>,
    pub genres: Vec<String>,
    pub tmdb_id: Option<u64>,
    pub imdb_id: Option<String>,
    pub language: Option<String>,
    pub poster: Option<String>,
    pub episodes: Vec<EpisodeMetadata>,
    pub custom_fields: BTreeMap<String, serde_json::Value>,
    /// NFO content (Kodi-compatible XML) — when set, a WriteSidecar operation is added
    #[serde(skip)]
    pub nfo_xml: Option<String>,
}

impl MetadataDraft {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != "vidman.metadata/v1" {
            return Err("unsupported metadata schema_version".into());
        }
        if self.title.trim().is_empty() {
            return Err("title is required".into());
        }
        if let Some(imdb_id) = &self.imdb_id {
            let valid = imdb_id.starts_with("tt")
                && imdb_id.len() > 2
                && imdb_id[2..].bytes().all(|byte| byte.is_ascii_digit());
            if !valid {
                return Err("imdb_id must use tt followed by digits".into());
            }
        }
        if self.media_type == MediaKind::Unknown {
            return Err("media_type cannot be unknown".into());
        }
        Ok(())
    }
}

/// Infer a season number from a directory name.
/// Supports "第1季", "Season 1", "S01", "S1", "第01季".
pub fn infer_season_from_dir(dir_name: &str) -> Option<u32> {
    let lower = dir_name.to_ascii_lowercase();
    let clean = lower.trim();
    // 第N季 / 第NN季
    let re_season = regex::Regex::new(r"第(\d{1,3})季").ok()?;
    if let Some(caps) = re_season.captures(clean) {
        if let Ok(n) = caps[1].parse::<u32>() {
            if (1..=1000).contains(&n) {
                return Some(n);
            }
        }
    }
    // Season N / S0N / SN
    let re_en = regex::Regex::new(r"(?i)\b(?:season|s)\s*(\d{1,3})\b").ok()?;
    if let Some(caps) = re_en.captures(clean) {
        if let Ok(n) = caps[1].parse::<u32>() {
            if (1..=1000).contains(&n) {
                return Some(n);
            }
        }
    }
    None
}

/// Check if a file name is a 'weak' episode identifier:
/// pure number stem like "01.mp4" / "1.mp4" / "第01集.mp4" / "第1集.mp4" / "EP01.mp4" / "E01.mp4".
/// Returns the extracted episode number if weak.
pub fn is_weak_episode_file(file_name: &str) -> Option<u32> {
    let stem = file_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(file_name);
    let clean = stem.trim();
    // 第NN集 / 第N集
    let re_cn = regex::Regex::new(r"^第(\d{1,3})集$").ok()?;
    if let Some(caps) = re_cn.captures(clean) {
        return caps[1]
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=9999).contains(n));
    }
    // EP NN / E NN
    let re_ep = regex::Regex::new(r"(?i)^(?:EP|E)\s*(\d{1,4})$").ok()?;
    if let Some(caps) = re_ep.captures(clean) {
        return caps[1]
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=9999).contains(n));
    }
    // pure digits
    let re_num = regex::Regex::new(r"^\d{1,4}$").ok()?;
    if re_num.is_match(clean) {
        return clean.parse::<u32>().ok().filter(|n| (1..=9999).contains(n));
    }
    None
}
