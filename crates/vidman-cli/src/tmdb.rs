#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use vidman_domain::{ErrorCode, VidmanError};

#[derive(Debug, Clone, Deserialize)]
pub struct TmdbConfig {
    pub token: String,
    pub api_url: Option<String>,
    /// Whether to use ?api_key= query param (v3) vs Bearer token (v4)
    #[serde(default = "default_use_api_key")]
    pub use_api_key: bool,
}

fn default_use_api_key() -> bool {
    true // Default to v3 api_key query param (most common)
}

const IMAGE_BASE_URL: &str = "https://image.tmdb.org";

impl TmdbConfig {
    /// Returns true if the token looks like a v3 API key (32 hex chars)
    pub fn is_v3_api_key(token: &str) -> bool {
        token.len() == 32 && token.chars().all(|c| c.is_ascii_hexdigit())
    }

    /// Add authentication to a URL and optionally set the Authorization header
    fn auth_url(&self, url: &str) -> String {
        if self.use_api_key || Self::is_v3_api_key(&self.token) {
            format!("{url}&api_key={}", self.token)
        } else {
            url.to_string()
        }
    }

    fn auth_headers(&self) -> Vec<(&str, String)> {
        if !self.use_api_key && !Self::is_v3_api_key(&self.token) {
            vec![("Authorization", format!("Bearer {}", self.token))]
        } else {
            vec![]
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmdbSearchResult {
    pub media_type: String,
    pub tmdb_id: u64,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<u16>,
    pub overview: Option<String>,
    pub poster_url: Option<String>,
    pub match_score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmdbSeriesDetails {
    pub name: String,
    pub original_name: Option<String>,
    pub first_air_date: Option<String>,
    pub overview: Option<String>,
    pub poster_url: Option<String>,
    pub tmdb_id: u64,
    pub seasons: Vec<TmdbSeasonInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmdbSeasonInfo {
    pub season_number: u32,
    pub episode_count: u32,
    pub name: Option<String>,
    pub air_date: Option<String>,
    pub overview: Option<String>,
    pub poster_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmdbEpisodeInfo {
    pub episode_number: u32,
    pub name: Option<String>,
    pub air_date: Option<String>,
    pub overview: Option<String>,
    pub still_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct TmdbMultiSearchItem {
    adult: Option<bool>,
    media_type: Option<String>,
    id: Option<u64>,
    title: Option<String>,
    name: Option<String>,
    original_title: Option<String>,
    original_name: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
    poster_path: Option<String>,
    overview: Option<String>,
    popularity: Option<f64>,
    vote_average: Option<f64>,
    vote_count: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TmdbMultiSearchResponse {
    results: Vec<TmdbMultiSearchItem>,
}

#[derive(Debug, Deserialize)]
struct TmdbFindResponse {
    movie_results: Vec<TmdbMultiSearchItem>,
    tv_results: Vec<TmdbMultiSearchItem>,
}

#[derive(Debug, Deserialize)]
struct TmdbSeasonResponse {
    episodes: Vec<TmdbEpisodeRaw>,
}

#[derive(Debug, Deserialize)]
struct TmdbEpisodeRaw {
    episode_number: u32,
    name: Option<String>,
    air_date: Option<String>,
    overview: Option<String>,
    still_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TmdbSeriesDetailResponse {
    id: u64,
    name: String,
    original_name: Option<String>,
    first_air_date: Option<String>,
    overview: Option<String>,
    poster_path: Option<String>,
    seasons: Vec<TmdbSeasonRaw>,
}

#[derive(Debug, Deserialize)]
struct TmdbSeasonRaw {
    season_number: u32,
    episode_count: u32,
    name: Option<String>,
    air_date: Option<String>,
    overview: Option<String>,
    poster_path: Option<String>,
}

fn poster_url(path: &Option<String>, base_url: &str) -> Option<String> {
    path.as_ref()
        .filter(|p| !p.is_empty())
        .map(|p| format!("{base_url}/t/p/w500{p}"))
}

fn extract_year(date: &Option<String>) -> Option<u16> {
    date.as_ref()
        .and_then(|d| d.split('-').next())
        .and_then(|y| y.parse::<u16>().ok())
}

fn tmdb_api_url(config: &TmdbConfig) -> &str {
    config
        .api_url
        .as_deref()
        .unwrap_or("https://api.themoviedb.org/3")
}

pub async fn search_multi(
    query: &str,
    config: &TmdbConfig,
) -> Result<Vec<TmdbSearchResult>, VidmanError> {
    let base = tmdb_api_url(config);
    let encoded: String =
        percent_encoding::utf8_percent_encode(query, percent_encoding::NON_ALPHANUMERIC).collect();
    let url = format!("{base}/search/multi?query={encoded}&language=zh-CN&include_adult=false");

    let client = reqwest::Client::new();
    let url = config.auth_url(&url);
    let mut req = client.get(&url);
    for (k, v) in config.auth_headers() {
        req = req.header(k, v);
    }
    let resp = req
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|_| VidmanError::new(ErrorCode::ProviderUnavailable, "TMDB request failed"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        return Err(VidmanError::new(
            if matches!(status.as_u16(), 401 | 403) {
                ErrorCode::CredentialMissing
            } else if status.as_u16() == 429 {
                ErrorCode::RateLimited
            } else {
                ErrorCode::ProviderUnavailable
            },
            if matches!(status.as_u16(), 401 | 403) {
                "TMDB authentication failed".to_string()
            } else {
                format!("TMDB returned {}", status)
            },
        ));
    }

    let body: TmdbMultiSearchResponse = resp
        .json()
        .await
        .map_err(|_| VidmanError::new(ErrorCode::ProviderUnavailable, "TMDB parse failed"))?;

    Ok(body
        .results
        .into_iter()
        .filter(|item| item.adult != Some(true))
        .filter(|item| matches!(item.media_type.as_deref(), Some("movie") | Some("tv")))
        .map(|item| {
            let title = item.title.or(item.name).unwrap_or_default();
            let original = item.original_title.or(item.original_name);
            let year = extract_year(&item.release_date.or(item.first_air_date));
            let score = item.popularity.unwrap_or(0.0).max(0.0).min(100.0) / 100.0;
            TmdbSearchResult {
                media_type: item.media_type.unwrap_or_default(),
                tmdb_id: item.id.unwrap_or(0),
                title,
                original_title: original,
                year,
                overview: item.overview,
                poster_url: poster_url(&item.poster_path, IMAGE_BASE_URL),
                match_score: score,
            }
        })
        .collect())
}

pub async fn find_by_imdb_id(
    imdb_id: &str,
    config: &TmdbConfig,
) -> Result<Vec<TmdbSearchResult>, VidmanError> {
    let base = tmdb_api_url(config);
    let encoded: String =
        percent_encoding::utf8_percent_encode(imdb_id, percent_encoding::NON_ALPHANUMERIC)
            .collect();
    let url = format!("{base}/find/{encoded}?external_source=imdb_id&language=zh-CN");

    let client = reqwest::Client::new();
    let url = config.auth_url(&url);
    let mut req = client.get(&url);
    for (k, v) in config.auth_headers() {
        req = req.header(k, v);
    }
    let resp = req
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|_| VidmanError::new(ErrorCode::ProviderUnavailable, "TMDB find failed"))?;

    let body: TmdbFindResponse = resp
        .json()
        .await
        .map_err(|_| VidmanError::new(ErrorCode::ProviderUnavailable, "TMDB find parse failed"))?;

    let mut results = Vec::new();
    for item in body.movie_results {
        results.push(TmdbSearchResult {
            media_type: "movie".into(),
            tmdb_id: item.id.unwrap_or(0),
            title: item.title.unwrap_or_default(),
            original_title: item.original_title,
            year: extract_year(&item.release_date),
            overview: item.overview,
            poster_url: poster_url(&item.poster_path, IMAGE_BASE_URL),
            match_score: 0.9,
        });
    }
    for item in body.tv_results {
        results.push(TmdbSearchResult {
            media_type: "tv".into(),
            tmdb_id: item.id.unwrap_or(0),
            title: item.name.unwrap_or_default(),
            original_title: item.original_name,
            year: extract_year(&item.first_air_date),
            overview: item.overview,
            poster_url: poster_url(&item.poster_path, IMAGE_BASE_URL),
            match_score: 0.9,
        });
    }
    Ok(results)
}

pub async fn series_details(
    tmdb_id: u64,
    config: &TmdbConfig,
) -> Result<TmdbSeriesDetails, VidmanError> {
    let base = tmdb_api_url(config);
    let url = format!("{base}/tv/{tmdb_id}?language=zh-CN");

    let client = reqwest::Client::new();
    let url = config.auth_url(&url);
    let mut req = client.get(&url);
    for (k, v) in config.auth_headers() {
        req = req.header(k, v);
    }
    let resp = req
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|_| {
            VidmanError::new(
                ErrorCode::ProviderUnavailable,
                "TMDB series detail request failed",
            )
        })?;

    let body: TmdbSeriesDetailResponse = resp.json().await.map_err(|_| {
        VidmanError::new(ErrorCode::ProviderUnavailable, "TMDB series parse failed")
    })?;

    Ok(TmdbSeriesDetails {
        name: body.name,
        original_name: body.original_name,
        first_air_date: body.first_air_date,
        overview: body.overview,
        poster_url: poster_url(&body.poster_path, IMAGE_BASE_URL),
        tmdb_id: body.id,
        seasons: body
            .seasons
            .into_iter()
            .map(|s| TmdbSeasonInfo {
                season_number: s.season_number,
                episode_count: s.episode_count,
                name: s.name,
                air_date: s.air_date,
                overview: s.overview,
                poster_url: poster_url(&s.poster_path, IMAGE_BASE_URL),
            })
            .collect(),
    })
}

pub async fn season_episodes(
    series_id: u64,
    season_number: u32,
    config: &TmdbConfig,
) -> Result<Vec<TmdbEpisodeInfo>, VidmanError> {
    let base = tmdb_api_url(config);
    let url = format!("{base}/tv/{series_id}/season/{season_number}?language=zh-CN");

    let client = reqwest::Client::new();
    let url = config.auth_url(&url);
    let mut req = client.get(&url);
    for (k, v) in config.auth_headers() {
        req = req.header(k, v);
    }
    let resp = req
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|_| {
            VidmanError::new(ErrorCode::ProviderUnavailable, "TMDB season request failed")
        })?;

    let body: TmdbSeasonResponse = resp.json().await.map_err(|_| {
        VidmanError::new(ErrorCode::ProviderUnavailable, "TMDB season parse failed")
    })?;

    Ok(body
        .episodes
        .into_iter()
        .map(|e| TmdbEpisodeInfo {
            episode_number: e.episode_number,
            name: e.name,
            air_date: e.air_date,
            overview: e.overview,
            still_url: poster_url(&e.still_path, IMAGE_BASE_URL),
        })
        .collect())
}
