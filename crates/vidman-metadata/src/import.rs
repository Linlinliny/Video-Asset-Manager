use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::File,
    io::{Read, Take},
    path::Path,
};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    EpisodeMetadata, FieldViolation, MAX_METADATA_FILE_BYTES, METADATA_SCHEMA_V1, MetadataDocument,
    MetadataError, MovieMetadata, PersonalMetadata, SeasonMetadata, SeriesMetadata,
};

const COMMON_FIELDS: &[&str] = &[
    "schema_version",
    "media_type",
    "title",
    "original_title",
    "year",
    "release_date",
    "overview",
    "genres",
    "tmdb_id",
    "imdb_id",
    "language",
    "poster",
];
const SERIES_FIELDS: &[&str] = &[
    "schema_version",
    "media_type",
    "title",
    "original_title",
    "year",
    "release_date",
    "overview",
    "genres",
    "tmdb_id",
    "imdb_id",
    "language",
    "poster",
    "seasons",
];
const PERSONAL_FIELDS: &[&str] = &[
    "schema_version",
    "media_type",
    "title",
    "event_date",
    "location",
    "category",
    "project",
    "people",
    "tags",
    "custom_fields",
];
const SEASON_FIELDS: &[&str] = &["number", "episodes"];
const EPISODE_FIELDS: &[&str] = &["number", "title", "air_date", "overview"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataFormat {
    Json,
    Toml,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnknownField {
    pub path: String,
    pub value: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportDiagnostics {
    pub unknown_fields: Vec<UnknownField>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedMetadata {
    pub schema_version: String,
    pub document: MetadataDocument,
    pub diagnostics: ImportDiagnostics,
}

pub fn import_metadata_file(path: impl AsRef<Path>) -> Result<ImportedMetadata, MetadataError> {
    let path = path.as_ref();
    let format = match path.extension().and_then(OsStr::to_str) {
        Some(extension) if extension.eq_ignore_ascii_case("json") => MetadataFormat::Json,
        Some(extension) if extension.eq_ignore_ascii_case("toml") => MetadataFormat::Toml,
        _ => {
            return Err(MetadataError::validation(vec![FieldViolation::new(
                "$file",
                "expected a .json or .toml file",
            )]));
        }
    };
    let file = File::open(path).map_err(|error| MetadataError::from_io(&error))?;
    import_metadata_reader(file, format)
}

pub fn import_metadata_reader(
    reader: impl Read,
    format: MetadataFormat,
) -> Result<ImportedMetadata, MetadataError> {
    let bytes = read_bounded(reader)?;
    import_metadata_bytes(&bytes, format)
}

pub fn import_metadata_bytes(
    bytes: &[u8],
    format: MetadataFormat,
) -> Result<ImportedMetadata, MetadataError> {
    if bytes.len() > MAX_METADATA_FILE_BYTES {
        return Err(MetadataError::too_large());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| MetadataError::invalid_encoding())?;
    let value = match format {
        MetadataFormat::Json => {
            serde_json::from_str(text).map_err(|_| MetadataError::invalid_syntax("JSON"))?
        }
        MetadataFormat::Toml => {
            let value: toml::Value =
                toml::from_str(text).map_err(|_| MetadataError::invalid_syntax("TOML"))?;
            serde_json::to_value(value).map_err(|_| MetadataError::invalid_syntax("TOML"))?
        }
    };
    parse_metadata_value(value)
}

pub(crate) fn parse_metadata_value(value: Value) -> Result<ImportedMetadata, MetadataError> {
    let object = value.as_object().ok_or_else(|| {
        MetadataError::validation(vec![FieldViolation::new("$", "expected a metadata object")])
    })?;
    let mut violations = Vec::new();

    let schema_version = required_string(object, "schema_version", "$", &mut violations);
    if let Some(schema_version) = &schema_version
        && schema_version != METADATA_SCHEMA_V1
    {
        return Err(MetadataError::unsupported_schema("$.schema_version"));
    }

    let media_type = required_string(object, "media_type", "$", &mut violations);
    if !violations.is_empty() {
        return Err(MetadataError::validation(violations));
    }

    let mut diagnostics = ImportDiagnostics::default();
    let document = match media_type.as_deref() {
        Some("movie") => {
            MetadataDocument::Movie(parse_movie(object, &mut violations, &mut diagnostics))
        }
        Some("series") => {
            MetadataDocument::Series(parse_series(object, &mut violations, &mut diagnostics))
        }
        Some("personal") => {
            MetadataDocument::Personal(parse_personal(object, &mut violations, &mut diagnostics))
        }
        _ => return Err(MetadataError::unsupported_media_type("$.media_type")),
    };

    if !violations.is_empty() {
        return Err(MetadataError::validation(violations));
    }
    let schema_version = schema_version.ok_or_else(|| {
        MetadataError::validation(vec![FieldViolation::new(
            "$.schema_version",
            "field is required",
        )])
    })?;
    diagnostics
        .unknown_fields
        .sort_by(|left, right| left.path.cmp(&right.path));

    Ok(ImportedMetadata {
        schema_version,
        document,
        diagnostics,
    })
}

fn read_bounded(reader: impl Read) -> Result<Vec<u8>, MetadataError> {
    let mut reader: Take<_> = reader.take((MAX_METADATA_FILE_BYTES + 1) as u64);
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|error| MetadataError::from_io(&error))?;
    if bytes.len() > MAX_METADATA_FILE_BYTES {
        return Err(MetadataError::too_large());
    }
    Ok(bytes)
}

fn parse_movie(
    object: &Map<String, Value>,
    violations: &mut Vec<FieldViolation>,
    diagnostics: &mut ImportDiagnostics,
) -> MovieMetadata {
    collect_unknown(object, COMMON_FIELDS, "$", diagnostics);
    MovieMetadata {
        title: required_string(object, "title", "$", violations).unwrap_or_default(),
        original_title: optional_string(object, "original_title", "$", violations),
        year: optional_u32(object, "year", "$", violations),
        release_date: optional_date(object, "release_date", "$", violations),
        overview: optional_string(object, "overview", "$", violations),
        genres: optional_string_array(object, "genres", "$", violations),
        tmdb_id: optional_positive_u64(object, "tmdb_id", "$", violations),
        imdb_id: optional_imdb_id(object, "imdb_id", "$", violations),
        language: optional_string(object, "language", "$", violations),
        poster: optional_string(object, "poster", "$", violations),
    }
}

fn parse_series(
    object: &Map<String, Value>,
    violations: &mut Vec<FieldViolation>,
    diagnostics: &mut ImportDiagnostics,
) -> SeriesMetadata {
    collect_unknown(object, SERIES_FIELDS, "$", diagnostics);
    let seasons = parse_seasons(object.get("seasons"), violations, diagnostics);
    SeriesMetadata {
        title: required_string(object, "title", "$", violations).unwrap_or_default(),
        original_title: optional_string(object, "original_title", "$", violations),
        year: optional_u32(object, "year", "$", violations),
        release_date: optional_date(object, "release_date", "$", violations),
        overview: optional_string(object, "overview", "$", violations),
        genres: optional_string_array(object, "genres", "$", violations),
        tmdb_id: optional_positive_u64(object, "tmdb_id", "$", violations),
        imdb_id: optional_imdb_id(object, "imdb_id", "$", violations),
        language: optional_string(object, "language", "$", violations),
        poster: optional_string(object, "poster", "$", violations),
        seasons,
    }
}

fn parse_personal(
    object: &Map<String, Value>,
    violations: &mut Vec<FieldViolation>,
    diagnostics: &mut ImportDiagnostics,
) -> PersonalMetadata {
    collect_unknown(object, PERSONAL_FIELDS, "$", diagnostics);
    PersonalMetadata {
        title: required_string(object, "title", "$", violations).unwrap_or_default(),
        event_date: optional_date(object, "event_date", "$", violations),
        location: optional_string(object, "location", "$", violations),
        category: optional_string(object, "category", "$", violations),
        project: optional_string(object, "project", "$", violations),
        people: optional_string_array(object, "people", "$", violations),
        tags: optional_string_array(object, "tags", "$", violations),
        custom_fields: optional_object(object, "custom_fields", "$", violations),
    }
}

fn parse_seasons(
    value: Option<&Value>,
    violations: &mut Vec<FieldViolation>,
    diagnostics: &mut ImportDiagnostics,
) -> Vec<SeasonMetadata> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        violations.push(FieldViolation::new("$.seasons", "expected an array"));
        return Vec::new();
    };

    let mut seasons = Vec::with_capacity(items.len());
    for (season_index, item) in items.iter().enumerate() {
        let path = format!("$.seasons[{season_index}]");
        let Some(object) = item.as_object() else {
            violations.push(FieldViolation::new(&path, "expected an object"));
            continue;
        };
        collect_unknown(object, SEASON_FIELDS, &path, diagnostics);
        let number = required_u32(object, "number", &path, violations).unwrap_or_default();
        let episodes = parse_episodes(object.get("episodes"), &path, violations, diagnostics);
        seasons.push(SeasonMetadata { number, episodes });
    }
    seasons
}

fn parse_episodes(
    value: Option<&Value>,
    season_path: &str,
    violations: &mut Vec<FieldViolation>,
    diagnostics: &mut ImportDiagnostics,
) -> Vec<EpisodeMetadata> {
    let Some(value) = value else {
        return Vec::new();
    };
    let path = format!("{season_path}.episodes");
    let Some(items) = value.as_array() else {
        violations.push(FieldViolation::new(path, "expected an array"));
        return Vec::new();
    };

    let mut episodes = Vec::with_capacity(items.len());
    for (episode_index, item) in items.iter().enumerate() {
        let path = format!("{season_path}.episodes[{episode_index}]");
        let Some(object) = item.as_object() else {
            violations.push(FieldViolation::new(&path, "expected an object"));
            continue;
        };
        collect_unknown(object, EPISODE_FIELDS, &path, diagnostics);
        episodes.push(EpisodeMetadata {
            number: required_u32(object, "number", &path, violations).unwrap_or_default(),
            title: optional_string(object, "title", &path, violations),
            air_date: optional_date(object, "air_date", &path, violations),
            overview: optional_string(object, "overview", &path, violations),
        });
    }
    episodes
}

fn collect_unknown(
    object: &Map<String, Value>,
    known: &[&str],
    path: &str,
    diagnostics: &mut ImportDiagnostics,
) {
    let known: BTreeSet<_> = known.iter().copied().collect();
    diagnostics.unknown_fields.extend(
        object
            .iter()
            .filter(|(key, _)| !known.contains(key.as_str()))
            .map(|(key, value)| UnknownField {
                path: format!("{path}.{key}"),
                value: value.clone(),
            }),
    );
}

fn required_string(
    object: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<FieldViolation>,
) -> Option<String> {
    match object.get(field) {
        Some(Value::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        Some(Value::String(_)) => {
            violations.push(FieldViolation::new(
                format!("{path}.{field}"),
                "must not be empty",
            ));
            None
        }
        Some(_) => {
            violations.push(FieldViolation::new(
                format!("{path}.{field}"),
                "expected a string",
            ));
            None
        }
        None => {
            violations.push(FieldViolation::new(
                format!("{path}.{field}"),
                "field is required",
            ));
            None
        }
    }
}

fn optional_string(
    object: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<FieldViolation>,
) -> Option<String> {
    match object.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        Some(Value::String(_)) => {
            violations.push(FieldViolation::new(
                format!("{path}.{field}"),
                "must not be empty",
            ));
            None
        }
        Some(_) => {
            violations.push(FieldViolation::new(
                format!("{path}.{field}"),
                "expected a string or null",
            ));
            None
        }
    }
}

fn required_u32(
    object: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<FieldViolation>,
) -> Option<u32> {
    match object.get(field).and_then(Value::as_u64) {
        Some(value) if value <= u32::MAX as u64 => Some(value as u32),
        _ => {
            violations.push(FieldViolation::new(
                format!("{path}.{field}"),
                "expected an unsigned 32-bit integer",
            ));
            None
        }
    }
}

fn optional_u32(
    object: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<FieldViolation>,
) -> Option<u32> {
    match object.get(field) {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_u64() {
            Some(value) if value <= u32::MAX as u64 => Some(value as u32),
            _ => {
                violations.push(FieldViolation::new(
                    format!("{path}.{field}"),
                    "expected an unsigned 32-bit integer or null",
                ));
                None
            }
        },
    }
}

fn optional_positive_u64(
    object: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<FieldViolation>,
) -> Option<u64> {
    match object.get(field) {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_u64() {
            Some(value) if value > 0 => Some(value),
            _ => {
                violations.push(FieldViolation::new(
                    format!("{path}.{field}"),
                    "expected a positive integer or null",
                ));
                None
            }
        },
    }
}

fn optional_date(
    object: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<FieldViolation>,
) -> Option<String> {
    let value = optional_string(object, field, path, violations)?;
    if NaiveDate::parse_from_str(&value, "%Y-%m-%d").is_err() {
        violations.push(FieldViolation::new(
            format!("{path}.{field}"),
            "expected a valid YYYY-MM-DD date",
        ));
        return None;
    }
    Some(value)
}

fn optional_imdb_id(
    object: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<FieldViolation>,
) -> Option<String> {
    let value = optional_string(object, field, path, violations)?;
    if !is_imdb_id(&value) {
        violations.push(FieldViolation::new(
            format!("{path}.{field}"),
            "expected tt followed by digits",
        ));
        return None;
    }
    Some(value)
}

fn is_imdb_id(value: &str) -> bool {
    value.strip_prefix("tt").is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn optional_string_array(
    object: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<FieldViolation>,
) -> Vec<String> {
    let Some(value) = object.get(field) else {
        return Vec::new();
    };
    if value.is_null() {
        return Vec::new();
    }
    let Some(items) = value.as_array() else {
        violations.push(FieldViolation::new(
            format!("{path}.{field}"),
            "expected an array of strings",
        ));
        return Vec::new();
    };
    let mut strings = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match item {
            Value::String(value) if !value.trim().is_empty() => strings.push(value.clone()),
            _ => violations.push(FieldViolation::new(
                format!("{path}.{field}[{index}]"),
                "expected a non-empty string",
            )),
        }
    }
    strings
}

fn optional_object(
    object: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<FieldViolation>,
) -> BTreeMap<String, Value> {
    match object.get(field) {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Object(values)) => values
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        Some(_) => {
            violations.push(FieldViolation::new(
                format!("{path}.{field}"),
                "expected an object or null",
            ));
            BTreeMap::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::{MetadataErrorKind, StableErrorCode};

    #[test]
    fn imports_movie_json_and_preserves_unknown_fields_as_diagnostics() {
        let imported = import_metadata_bytes(
            br#"{
                "schema_version":"vidman.metadata/v1",
                "media_type":"movie",
                "title":"Example",
                "release_date":"2024-06-07",
                "tmdb_id":123,
                "imdb_id":"tt1234567",
                "extra":{"source":"legacy"}
            }"#,
            MetadataFormat::Json,
        )
        .expect("valid movie");

        let MetadataDocument::Movie(movie) = imported.document else {
            panic!("expected movie");
        };
        assert_eq!(movie.title, "Example");
        assert_eq!(movie.tmdb_id, Some(123));
        assert_eq!(imported.diagnostics.unknown_fields.len(), 1);
        assert_eq!(imported.diagnostics.unknown_fields[0].path, "$.extra");
    }

    #[test]
    fn imports_nested_series_toml() {
        let imported = import_metadata_bytes(
            br#"
                schema_version = "vidman.metadata/v1"
                media_type = "series"
                title = "Example Series"

                [[seasons]]
                number = 1

                [[seasons.episodes]]
                number = 1
                title = "Pilot"
                air_date = "2024-06-07"
            "#,
            MetadataFormat::Toml,
        )
        .expect("valid series");

        let MetadataDocument::Series(series) = imported.document else {
            panic!("expected series");
        };
        assert_eq!(
            series.seasons[0].episodes[0].title.as_deref(),
            Some("Pilot")
        );
    }

    #[test]
    fn imports_personal_metadata_and_custom_fields() {
        let imported = import_metadata_bytes(
            br#"{
                "schema_version":"vidman.metadata/v1",
                "media_type":"personal",
                "title":"Family Trip",
                "event_date":"2024-06-07",
                "people":["Alice","Bob"],
                "custom_fields":{"camera":"Example Camera"}
            }"#,
            MetadataFormat::Json,
        )
        .expect("valid personal metadata");

        let MetadataDocument::Personal(personal) = imported.document else {
            panic!("expected personal metadata");
        };
        assert_eq!(personal.people, ["Alice", "Bob"]);
        assert_eq!(personal.custom_fields["camera"], "Example Camera");
    }

    #[test]
    fn reports_specific_validation_paths() {
        let error = import_metadata_bytes(
            br#"{
                "schema_version":"vidman.metadata/v1",
                "media_type":"series",
                "title":"",
                "tmdb_id":0,
                "seasons":[{"number":"one","episodes":[{"number":1,"air_date":"2024-02-31"}]}]
            }"#,
            MetadataFormat::Json,
        )
        .expect_err("invalid metadata");

        assert_eq!(error.code(), StableErrorCode::InvalidInput);
        assert_eq!(error.kind(), MetadataErrorKind::Validation);
        let fields: Vec<_> = error
            .violations()
            .iter()
            .map(|violation| violation.field.as_str())
            .collect();
        assert!(fields.contains(&"$.title"));
        assert!(fields.contains(&"$.tmdb_id"));
        assert!(fields.contains(&"$.seasons[0].number"));
        assert!(fields.contains(&"$.seasons[0].episodes[0].air_date"));
    }

    #[test]
    fn rejects_unsupported_schema_and_media_type() {
        let schema_error = import_metadata_bytes(
            br#"{"schema_version":"vidman.metadata/v2","media_type":"movie","title":"X"}"#,
            MetadataFormat::Json,
        )
        .expect_err("unsupported schema");
        assert_eq!(schema_error.kind(), MetadataErrorKind::UnsupportedSchema);

        let media_error = import_metadata_bytes(
            br#"{"schema_version":"vidman.metadata/v1","media_type":"clip","title":"X"}"#,
            MetadataFormat::Json,
        )
        .expect_err("unsupported media type");
        assert_eq!(media_error.kind(), MetadataErrorKind::UnsupportedMediaType);
    }

    #[test]
    fn reader_enforces_ten_mib_limit_without_relying_on_size_metadata() {
        let input = vec![b' '; MAX_METADATA_FILE_BYTES + 1];
        let error = import_metadata_reader(Cursor::new(input), MetadataFormat::Json)
            .expect_err("oversized input");
        assert_eq!(error.code(), StableErrorCode::PayloadTooLarge);
        assert_eq!(error.kind(), MetadataErrorKind::PayloadTooLarge);
    }

    #[test]
    fn rejects_invalid_utf8_before_parsing() {
        let error =
            import_metadata_bytes(&[0xff, 0xfe], MetadataFormat::Json).expect_err("invalid UTF-8");
        assert_eq!(error.kind(), MetadataErrorKind::InvalidEncoding);
    }
}
