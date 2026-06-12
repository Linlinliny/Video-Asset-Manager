use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "media_type", rename_all = "snake_case")]
pub enum MetadataDocument {
    Movie(MovieMetadata),
    Series(SeriesMetadata),
    Personal(PersonalMetadata),
}

impl MetadataDocument {
    pub const fn media_type(&self) -> &'static str {
        match self {
            Self::Movie(_) => "movie",
            Self::Series(_) => "series",
            Self::Personal(_) => "personal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MovieMetadata {
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<u32>,
    pub release_date: Option<String>,
    pub overview: Option<String>,
    pub genres: Vec<String>,
    pub tmdb_id: Option<u64>,
    pub imdb_id: Option<String>,
    pub language: Option<String>,
    pub poster: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeriesMetadata {
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<u32>,
    pub release_date: Option<String>,
    pub overview: Option<String>,
    pub genres: Vec<String>,
    pub tmdb_id: Option<u64>,
    pub imdb_id: Option<String>,
    pub language: Option<String>,
    pub poster: Option<String>,
    pub seasons: Vec<SeasonMetadata>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeasonMetadata {
    pub number: u32,
    pub episodes: Vec<EpisodeMetadata>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EpisodeMetadata {
    pub number: u32,
    pub title: Option<String>,
    pub air_date: Option<String>,
    pub overview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonalMetadata {
    pub title: String,
    pub event_date: Option<String>,
    pub location: Option<String>,
    pub category: Option<String>,
    pub project: Option<String>,
    pub people: Vec<String>,
    pub tags: Vec<String>,
    pub custom_fields: BTreeMap<String, Value>,
}
