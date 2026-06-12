mod error;
mod import;
mod model;
mod nfo;

use std::{collections::BTreeMap, path::Path};

pub use error::{FieldViolation, MetadataError, MetadataErrorKind, StableErrorCode};
pub use import::{
    ImportDiagnostics, ImportedMetadata, MetadataFormat, UnknownField, import_metadata_bytes,
    import_metadata_file, import_metadata_reader,
};
pub use model::{
    EpisodeMetadata, MetadataDocument, MovieMetadata, PersonalMetadata, SeasonMetadata,
    SeriesMetadata,
};
pub use nfo::{NfoDiagnostics, NfoMetadata, parse_nfo_bytes, read_nfo_file};
use vidman_domain::{
    EpisodeMetadata as DomainEpisodeMetadata, ErrorCode, MediaKind, MetadataDraft, VidmanError,
};

pub const METADATA_SCHEMA_V1: &str = "vidman.metadata/v1";
pub const MAX_METADATA_FILE_BYTES: usize = 10 * 1024 * 1024;

pub fn load_metadata_file(path: impl AsRef<Path>) -> Result<MetadataDraft, VidmanError> {
    imported_to_domain(import_metadata_file(path)?, None)
}

pub fn load_nfo(
    path: impl AsRef<Path>,
    media_kind: MediaKind,
) -> Result<MetadataDraft, VidmanError> {
    imported_to_domain(read_nfo_file(path)?.imported, Some(media_kind))
}

fn imported_to_domain(
    imported: ImportedMetadata,
    requested_kind: Option<MediaKind>,
) -> Result<MetadataDraft, VidmanError> {
    let ImportedMetadata {
        schema_version,
        document,
        diagnostics,
    } = imported;
    let document_kind = match &document {
        MetadataDocument::Movie(_) => MediaKind::Movie,
        MetadataDocument::Series(_) => MediaKind::Series,
        MetadataDocument::Personal(_) => MediaKind::Personal,
    };
    let media_type = requested_kind.unwrap_or(document_kind);
    if !compatible_kind(document_kind, media_type) {
        return Err(VidmanError::new(
            ErrorCode::InvalidInput,
            "NFO root is incompatible with the requested media kind",
        ));
    }

    let mut custom_fields: BTreeMap<String, serde_json::Value> = diagnostics
        .unknown_fields
        .into_iter()
        .map(|field| (field.path, field.value))
        .collect();
    let (
        title,
        original_title,
        year,
        release_date,
        overview,
        genres,
        tmdb_id,
        imdb_id,
        language,
        poster,
        episodes,
    ) = match document {
        MetadataDocument::Movie(movie) => (
            movie.title,
            movie.original_title,
            domain_year(movie.year)?,
            movie.release_date,
            movie.overview,
            movie.genres,
            movie.tmdb_id,
            movie.imdb_id,
            movie.language,
            movie.poster,
            Vec::new(),
        ),
        MetadataDocument::Series(series) => (
            series.title,
            series.original_title,
            domain_year(series.year)?,
            series.release_date,
            series.overview,
            series.genres,
            series.tmdb_id,
            series.imdb_id,
            series.language,
            series.poster,
            series
                .seasons
                .into_iter()
                .flat_map(|season| {
                    season
                        .episodes
                        .into_iter()
                        .map(move |episode| DomainEpisodeMetadata {
                            season: season.number,
                            episode: episode.number,
                            title: episode.title,
                            air_date: episode.air_date,
                            overview: episode.overview,
                        })
                })
                .collect(),
        ),
        MetadataDocument::Personal(personal) => {
            custom_fields.extend(personal.custom_fields);
            insert_personal_string(
                &mut custom_fields,
                "event_date",
                personal.event_date.as_ref(),
            );
            insert_personal_string(&mut custom_fields, "location", personal.location.as_ref());
            insert_personal_string(&mut custom_fields, "category", personal.category.as_ref());
            insert_personal_string(&mut custom_fields, "project", personal.project.as_ref());
            if !personal.people.is_empty() {
                custom_fields.insert("people".to_owned(), serde_json::json!(personal.people));
            }
            if !personal.tags.is_empty() {
                custom_fields.insert("tags".to_owned(), serde_json::json!(personal.tags));
            }
            (
                personal.title,
                None,
                None,
                personal.event_date,
                None,
                Vec::new(),
                None,
                None,
                None,
                None,
                Vec::new(),
            )
        }
    };

    let draft = MetadataDraft {
        schema_version,
        media_type,
        title,
        original_title,
        year,
        release_date,
        overview,
        genres,
        tmdb_id,
        imdb_id,
        language,
        poster,
        episodes,
        custom_fields,
        nfo_xml: None,
    };
    draft
        .validate()
        .map_err(|message| VidmanError::new(ErrorCode::InvalidInput, message))?;
    Ok(draft)
}

fn compatible_kind(document_kind: MediaKind, requested_kind: MediaKind) -> bool {
    document_kind == requested_kind
        || (document_kind == MediaKind::Series
            && matches!(
                requested_kind,
                MediaKind::Anime | MediaKind::Variety | MediaKind::DocumentarySeries
            ))
}

fn domain_year(year: Option<u32>) -> Result<Option<u16>, VidmanError> {
    year.map(|year| {
        u16::try_from(year).map_err(|_| {
            VidmanError::new(
                ErrorCode::InvalidInput,
                "year exceeds the supported domain range",
            )
            .with_details(serde_json::json!({"field":"$.year"}))
        })
    })
    .transpose()
}

fn insert_personal_string(
    custom_fields: &mut BTreeMap<String, serde_json::Value>,
    key: &str,
    value: Option<&String>,
) {
    if let Some(value) = value {
        custom_fields.insert(key.to_owned(), serde_json::Value::String(value.clone()));
    }
}

#[cfg(test)]
mod facade_tests {
    use std::fs;

    use serde_json::Value;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn cli_facade_loads_metadata_into_domain_draft() {
        let directory = tempdir().expect("temporary directory");
        let path = directory.path().join("metadata.json");
        fs::write(
            &path,
            r#"{
                "schema_version":"vidman.metadata/v1",
                "media_type":"series",
                "title":"Example",
                "seasons":[{"number":1,"episodes":[{"number":2,"title":"Second"}]}],
                "legacy_id":"abc"
            }"#,
        )
        .expect("write metadata");

        let draft = load_metadata_file(&path).expect("domain draft");
        assert_eq!(draft.media_type, MediaKind::Series);
        assert_eq!(draft.episodes[0].season, 1);
        assert_eq!(draft.episodes[0].episode, 2);
        assert_eq!(
            draft.custom_fields["$.legacy_id"],
            Value::String("abc".into())
        );
    }

    #[test]
    fn cli_facade_loads_tvshow_nfo_as_anime_when_requested() {
        let directory = tempdir().expect("temporary directory");
        let path = directory.path().join("tvshow.nfo");
        fs::write(&path, "<tvshow><title>Example Anime</title></tvshow>").expect("write NFO");

        let draft = load_nfo(&path, MediaKind::Anime).expect("domain draft");
        assert_eq!(draft.media_type, MediaKind::Anime);
    }

    #[test]
    fn cli_facade_preserves_personal_fields_missing_from_domain_model() {
        let directory = tempdir().expect("temporary directory");
        let path = directory.path().join("metadata.json");
        fs::write(
            &path,
            r#"{
                "schema_version":"vidman.metadata/v1",
                "media_type":"personal",
                "title":"Family Trip",
                "event_date":"2024-06-07",
                "location":"Shanghai",
                "category":"Travel",
                "project":"Summer",
                "people":["Alice"],
                "tags":["family"]
            }"#,
        )
        .expect("write metadata");

        let draft = load_metadata_file(&path).expect("domain draft");
        assert_eq!(draft.release_date.as_deref(), Some("2024-06-07"));
        assert_eq!(draft.custom_fields["location"], "Shanghai");
        assert_eq!(draft.custom_fields["people"], serde_json::json!(["Alice"]));
    }

    #[test]
    fn cli_facade_rejects_nfo_kind_mismatch() {
        let directory = tempdir().expect("temporary directory");
        let path = directory.path().join("movie.nfo");
        fs::write(&path, "<movie><title>Example Movie</title></movie>").expect("write NFO");

        let error = load_nfo(&path, MediaKind::Series).expect_err("kind mismatch");
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
}
