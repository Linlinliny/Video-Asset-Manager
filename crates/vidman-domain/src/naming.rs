use crate::{BackendPath, MediaKind, MetadataDraft, ParsedName, VidmanError};
use blake3::Hasher;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamingOptions {
    pub detailed: bool,
    pub include_tmdb_id: bool,
    pub max_component_bytes: usize,
    pub max_path_bytes: usize,
}

impl Default for NamingOptions {
    fn default() -> Self {
        Self {
            detailed: true,
            include_tmdb_id: true,
            max_component_bytes: 240,
            max_path_bytes: 1024,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamingResult {
    pub path: BackendPath,
    pub shortened: bool,
    pub warnings: Vec<String>,
}

pub fn render_target_path(
    metadata: &MetadataDraft,
    parsed: &ParsedName,
    extension: &str,
    options: &NamingOptions,
) -> Result<NamingResult, VidmanError> {
    let mut warnings = Vec::new();
    let title = sanitize_component(&metadata.title);
    let provider = metadata
        .tmdb_id
        .filter(|_| options.include_tmdb_id)
        .map(|id| format!(" {{tmdb-{id}}}"))
        .unwrap_or_default();
    let year = metadata
        .year
        .map(|year| format!(" ({year})"))
        .unwrap_or_else(|| {
            warnings.push("year is missing; it was omitted from the target name".into());
            String::new()
        });
    let work_root = format!("{title}{year}{provider}");
    let version = parsed.version_tags.display();
    let extension = extension.trim_start_matches('.');

    let relative = match metadata.media_type {
        MediaKind::Movie | MediaKind::Personal => {
            let suffix = if options.detailed && !version.is_empty() {
                format!(" - {version}")
            } else {
                String::new()
            };
            format!("{work_root}/{work_root}{suffix}.{extension}")
        }
        MediaKind::Series
        | MediaKind::Anime
        | MediaKind::Variety
        | MediaKind::DocumentarySeries => {
            let season = parsed.season.unwrap_or(1);
            let episode = parsed.episode.ok_or_else(|| {
                crate::VidmanError::new(
                    crate::ErrorCode::PlanInvalid,
                    "episode number is required before naming a series target",
                )
            })?;
            let end = parsed
                .episode_end
                .filter(|end| *end != episode)
                .map(|end| format!("-E{end:02}"))
                .unwrap_or_default();
            let episode_title = metadata
                .episodes
                .iter()
                .find(|item| item.season == season && item.episode == episode)
                .and_then(|item| item.title.as_deref())
                .map(sanitize_component)
                .filter(|item| !item.is_empty())
                .map(|item| format!(" - {item}"))
                .unwrap_or_default();
            let version = if options.detailed && !version.is_empty() {
                format!(" - {version}")
            } else {
                String::new()
            };
            format!(
                "{work_root}/Season {season:02}/{title} - S{season:02}E{episode:02}{end}{episode_title}{version}.{extension}"
            )
        }
        MediaKind::Unknown => {
            return Err(crate::VidmanError::new(
                crate::ErrorCode::InvalidInput,
                "unknown media type cannot be named",
            ));
        }
    };

    let (relative, shortened) = enforce_lengths(&relative, options);
    if shortened {
        warnings.push("target name was shortened to satisfy path limits".into());
    }
    Ok(NamingResult {
        path: BackendPath::new(relative)?,
        shortened,
        warnings,
    })
}

pub fn sanitize_component(input: &str) -> String {
    let nfc: String = input.nfc().collect();
    let mut output = String::with_capacity(nfc.len());
    let mut previous_space = false;
    for character in nfc.chars() {
        let replacement = character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            );
        let character = if replacement { ' ' } else { character };
        if character.is_whitespace() {
            if !previous_space {
                output.push(' ');
            }
            previous_space = true;
        } else {
            output.push(character);
            previous_space = false;
        }
    }
    let mut output = output.trim().trim_end_matches(['.', ' ']).to_string();
    if is_windows_reserved(&output) {
        output.push('_');
    }
    if output.is_empty() {
        let digest = blake3::hash(input.as_bytes()).to_hex();
        output = format!("Video-{}", &digest[..6]);
    }
    output
}

fn is_windows_reserved(value: &str) -> bool {
    let base = value
        .split('.')
        .next()
        .unwrap_or(value)
        .trim()
        .to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base[3..]
                .parse::<u8>()
                .is_ok_and(|number| (1..=9).contains(&number)))
}

fn enforce_lengths(path: &str, options: &NamingOptions) -> (String, bool) {
    let mut shortened = false;
    let components: Vec<String> = path
        .split('/')
        .map(|component| {
            if component.len() <= options.max_component_bytes {
                return component.to_string();
            }
            shortened = true;
            truncate_with_hash(component, options.max_component_bytes)
        })
        .collect();
    let mut result = components.join("/");
    if result.len() > options.max_path_bytes {
        shortened = true;
        let digest = short_hash(&result);
        let keep = options
            .max_path_bytes
            .saturating_sub(digest.len() + 1)
            .max(1);
        result = format!("{}-{digest}", truncate_utf8(&result, keep));
    }
    (result, shortened)
}

fn truncate_with_hash(value: &str, max: usize) -> String {
    let hash = short_hash(value);
    let (stem, extension) = value
        .rsplit_once('.')
        .filter(|(_, extension)| extension.len() <= 12)
        .unwrap_or((value, ""));
    let extension_bytes = if extension.is_empty() {
        0
    } else {
        extension.len() + 1
    };
    let reserved = hash.len() + 1 + extension_bytes;
    let stem = truncate_utf8(stem, max.saturating_sub(reserved).max(1));
    if extension.is_empty() {
        format!("{stem}-{hash}")
    } else {
        format!("{stem}-{hash}.{extension}")
    }
}

fn truncate_utf8(value: &str, max_bytes: usize) -> &str {
    let mut end = value.len().min(max_bytes);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn short_hash(value: &str) -> String {
    let mut hasher = Hasher::new();
    hasher.update(value.as_bytes());
    hasher.finalize().to_hex()[..8].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_reserved_and_illegal_names() {
        assert_eq!(sanitize_component("CON"), "CON_");
        assert_eq!(sanitize_component("A/B:*?"), "A B");
    }
}
