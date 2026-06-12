use std::{
    collections::BTreeSet,
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    FieldViolation, ImportDiagnostics, MAX_METADATA_FILE_BYTES, MetadataError, UnknownField,
    import::parse_metadata_value,
};

const MAX_XML_DEPTH: usize = 64;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NfoDiagnostics {
    pub ignored_elements: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NfoMetadata {
    pub imported: crate::ImportedMetadata,
    pub diagnostics: NfoDiagnostics,
}

pub fn read_nfo_file(path: impl AsRef<Path>) -> Result<NfoMetadata, MetadataError> {
    let file = File::open(path).map_err(|error| MetadataError::from_io(&error))?;
    let mut reader = file.take((MAX_METADATA_FILE_BYTES + 1) as u64);
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|error| MetadataError::from_io(&error))?;
    if bytes.len() > MAX_METADATA_FILE_BYTES {
        return Err(MetadataError::too_large());
    }
    parse_nfo_bytes(&bytes)
}

pub fn parse_nfo_bytes(bytes: &[u8]) -> Result<NfoMetadata, MetadataError> {
    if bytes.len() > MAX_METADATA_FILE_BYTES {
        return Err(MetadataError::too_large());
    }
    if std::str::from_utf8(bytes).is_err() {
        return Err(MetadataError::invalid_encoding());
    }

    let mut reader = Reader::from_reader(Cursor::new(bytes));
    reader.config_mut().trim_text(false);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut root = None;
    let mut capture: Option<Capture> = None;
    let mut fields = NfoFields::default();
    let mut ignored = BTreeSet::new();

    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(element)) => {
                depth += 1;
                if depth > MAX_XML_DEPTH {
                    return Err(MetadataError::unsafe_xml(
                        "XML nesting exceeds the supported depth",
                    ));
                }
                let name = decode_name(element.name().as_ref())?;
                if depth == 1 {
                    root = Some(match name.as_str() {
                        "movie" => NfoRoot::Movie,
                        "tvshow" => NfoRoot::TvShow,
                        _ => return Err(MetadataError::unsupported_media_type("$")),
                    });
                } else if depth == 2 {
                    capture = Capture::from_element(&element, name, &reader)?;
                    if capture.is_none() {
                        ignored.insert(decode_name(element.name().as_ref())?);
                    }
                }
            }
            Ok(Event::Empty(element)) => {
                depth += 1;
                if depth > MAX_XML_DEPTH {
                    return Err(MetadataError::unsafe_xml(
                        "XML nesting exceeds the supported depth",
                    ));
                }
                if depth == 1 {
                    return Err(MetadataError::validation(vec![FieldViolation::new(
                        "$",
                        "NFO root must contain metadata fields",
                    )]));
                }
                if depth == 2 {
                    let name = decode_name(element.name().as_ref())?;
                    if Capture::from_element(&element, name.clone(), &reader)?.is_none() {
                        ignored.insert(name);
                    }
                }
                depth -= 1;
            }
            Ok(Event::Text(text)) => {
                if let Some(capture) = capture.as_mut()
                    && depth == 2
                {
                    let decoded = text
                        .xml_content()
                        .map_err(|_| MetadataError::invalid_syntax("XML"))?;
                    let unescaped = quick_xml::escape::unescape(&decoded)
                        .map_err(|_| MetadataError::invalid_syntax("XML"))?;
                    capture.text.push_str(&unescaped);
                }
            }
            Ok(Event::CData(text)) => {
                if let Some(capture) = capture.as_mut()
                    && depth == 2
                {
                    let decoded = text
                        .xml_content()
                        .map_err(|_| MetadataError::invalid_syntax("XML"))?;
                    capture.text.push_str(&decoded);
                }
            }
            Ok(Event::End(_)) => {
                if depth == 2
                    && let Some(capture) = capture.take()
                {
                    fields.apply(capture)?;
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::DocType(_)) => {
                return Err(MetadataError::unsafe_xml(
                    "DOCTYPE declarations are not allowed",
                ));
            }
            Ok(Event::GeneralRef(reference)) => {
                let reference = reference
                    .decode()
                    .map_err(|_| MetadataError::invalid_syntax("XML"))?;
                let encoded = format!("&{reference};");
                let resolved = quick_xml::escape::unescape(&encoded).map_err(|_| {
                    MetadataError::unsafe_xml("custom entity references are not allowed")
                })?;
                if let Some(capture) = capture.as_mut()
                    && depth == 2
                {
                    capture.text.push_str(&resolved);
                }
            }
            Ok(Event::Eof) => break,
            Ok(Event::Decl(_) | Event::PI(_) | Event::Comment(_)) => {}
            Err(_) => return Err(MetadataError::invalid_syntax("XML")),
        }
        buffer.clear();
    }

    let root = root.ok_or_else(|| {
        MetadataError::validation(vec![FieldViolation::new("$", "NFO document is empty")])
    })?;
    if depth != 0 {
        return Err(MetadataError::invalid_syntax("XML"));
    }

    let imported = fields.into_imported(root)?;
    Ok(NfoMetadata {
        imported,
        diagnostics: NfoDiagnostics {
            ignored_elements: ignored.into_iter().collect(),
        },
    })
}

#[derive(Debug, Clone, Copy)]
enum NfoRoot {
    Movie,
    TvShow,
}

struct Capture {
    name: String,
    text: String,
    id_type: Option<String>,
    poster: bool,
}

impl Capture {
    fn from_element(
        element: &BytesStart<'_>,
        name: String,
        reader: &Reader<Cursor<&[u8]>>,
    ) -> Result<Option<Self>, MetadataError> {
        let recognized = matches!(
            name.as_str(),
            "title"
                | "originaltitle"
                | "year"
                | "premiered"
                | "releasedate"
                | "plot"
                | "outline"
                | "genre"
                | "language"
                | "uniqueid"
                | "tmdbid"
                | "imdbid"
                | "thumb"
        );
        if !recognized {
            return Ok(None);
        }

        let mut id_type = None;
        let mut poster = name != "thumb";
        for attribute in element.attributes().with_checks(true) {
            let attribute = attribute.map_err(|_| MetadataError::invalid_syntax("XML"))?;
            let key = decode_name(attribute.key.as_ref())?;
            if key == "type" && name == "uniqueid" {
                id_type = Some(
                    attribute
                        .decode_and_unescape_value(reader.decoder())
                        .map_err(|_| MetadataError::invalid_syntax("XML"))?
                        .into_owned(),
                );
            } else if key == "aspect" && name == "thumb" {
                let value = attribute
                    .decode_and_unescape_value(reader.decoder())
                    .map_err(|_| MetadataError::invalid_syntax("XML"))?;
                poster = value.eq_ignore_ascii_case("poster");
            }
        }

        Ok(Some(Self {
            name,
            text: String::new(),
            id_type,
            poster,
        }))
    }
}

#[derive(Default)]
struct NfoFields {
    title: Option<String>,
    original_title: Option<String>,
    year: Option<Value>,
    release_date: Option<String>,
    overview: Option<String>,
    genres: Vec<String>,
    tmdb_id: Option<Value>,
    imdb_id: Option<String>,
    language: Option<String>,
    poster: Option<String>,
}

impl NfoFields {
    fn apply(&mut self, capture: Capture) -> Result<(), MetadataError> {
        let value = capture.text.trim();
        if value.is_empty() {
            return Ok(());
        }
        match capture.name.as_str() {
            "title" => self.title = Some(value.to_owned()),
            "originaltitle" => self.original_title = Some(value.to_owned()),
            "year" => {
                self.year = Some(value.parse::<u32>().map(Value::from).map_err(|_| {
                    MetadataError::validation(vec![FieldViolation::new(
                        "$.year",
                        "expected an unsigned 32-bit integer",
                    )])
                })?)
            }
            "premiered" | "releasedate" => {
                if self.release_date.is_none() {
                    self.release_date = Some(value.to_owned());
                }
            }
            "plot" | "outline" => {
                if self.overview.is_none() {
                    self.overview = Some(value.to_owned());
                }
            }
            "genre" => {
                self.genres.extend(
                    value
                        .split(['/', '|'])
                        .map(str::trim)
                        .filter(|genre| !genre.is_empty())
                        .map(str::to_owned),
                );
            }
            "language" => self.language = Some(value.to_owned()),
            "tmdbid" => self.tmdb_id = Some(parse_tmdb_id(value)?),
            "imdbid" => self.imdb_id = Some(value.to_owned()),
            "uniqueid" => match capture.id_type.as_deref() {
                Some(kind) if kind.eq_ignore_ascii_case("tmdb") => {
                    self.tmdb_id = Some(parse_tmdb_id(value)?)
                }
                Some(kind) if kind.eq_ignore_ascii_case("imdb") => {
                    self.imdb_id = Some(value.to_owned())
                }
                _ => {}
            },
            "thumb" if capture.poster => self.poster = Some(value.to_owned()),
            _ => {}
        }
        Ok(())
    }

    fn into_imported(self, root: NfoRoot) -> Result<crate::ImportedMetadata, MetadataError> {
        let mut object = Map::new();
        object.insert(
            "schema_version".to_owned(),
            Value::String(crate::METADATA_SCHEMA_V1.to_owned()),
        );
        object.insert(
            "media_type".to_owned(),
            Value::String(
                match root {
                    NfoRoot::Movie => "movie",
                    NfoRoot::TvShow => "series",
                }
                .to_owned(),
            ),
        );
        insert_option(&mut object, "title", self.title.map(Value::String));
        insert_option(
            &mut object,
            "original_title",
            self.original_title.map(Value::String),
        );
        insert_option(&mut object, "year", self.year);
        insert_option(
            &mut object,
            "release_date",
            self.release_date.map(Value::String),
        );
        insert_option(&mut object, "overview", self.overview.map(Value::String));
        if !self.genres.is_empty() {
            object.insert("genres".to_owned(), json!(self.genres));
        }
        insert_option(&mut object, "tmdb_id", self.tmdb_id);
        insert_option(&mut object, "imdb_id", self.imdb_id.map(Value::String));
        insert_option(&mut object, "language", self.language.map(Value::String));
        insert_option(&mut object, "poster", self.poster.map(Value::String));
        if matches!(root, NfoRoot::TvShow) {
            object.insert("seasons".to_owned(), Value::Array(Vec::new()));
        }

        let mut imported = parse_metadata_value(Value::Object(object))?;
        imported.diagnostics = ImportDiagnostics {
            unknown_fields: Vec::<UnknownField>::new(),
        };
        Ok(imported)
    }
}

fn insert_option(object: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        object.insert(key.to_owned(), value);
    }
}

fn parse_tmdb_id(value: &str) -> Result<Value, MetadataError> {
    let id = value.parse::<u64>().map_err(|_| {
        MetadataError::validation(vec![FieldViolation::new(
            "$.tmdb_id",
            "expected a positive integer",
        )])
    })?;
    Ok(Value::from(id))
}

fn decode_name(bytes: &[u8]) -> Result<String, MetadataError> {
    std::str::from_utf8(bytes)
        .map(str::to_ascii_lowercase)
        .map_err(|_| MetadataError::invalid_encoding())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MetadataDocument, MetadataErrorKind, StableErrorCode};

    #[test]
    fn reads_common_movie_nfo_fields() {
        let nfo = parse_nfo_bytes(
            br#"<?xml version="1.0" encoding="UTF-8"?>
            <movie>
              <title>Example Movie</title>
              <originaltitle>Original &amp; Title</originaltitle>
              <year>2024</year>
              <premiered>2024-06-07</premiered>
              <plot>Overview</plot>
              <genre>Drama / Mystery</genre>
              <uniqueid type="tmdb" default="true">123</uniqueid>
              <uniqueid type="imdb">tt1234567</uniqueid>
              <language>en</language>
              <thumb aspect="poster">poster.jpg</thumb>
              <actor><name>Ignored</name></actor>
            </movie>"#,
        )
        .expect("valid movie NFO");

        let MetadataDocument::Movie(movie) = nfo.imported.document else {
            panic!("expected movie");
        };
        assert_eq!(movie.title, "Example Movie");
        assert_eq!(movie.original_title.as_deref(), Some("Original & Title"));
        assert_eq!(movie.genres, ["Drama", "Mystery"]);
        assert_eq!(movie.tmdb_id, Some(123));
        assert_eq!(movie.imdb_id.as_deref(), Some("tt1234567"));
        assert_eq!(nfo.diagnostics.ignored_elements, ["actor"]);
    }

    #[test]
    fn reads_tvshow_as_series() {
        let nfo = parse_nfo_bytes(
            br#"<tvshow><title>Example Series</title><year>2024</year><tmdbid>456</tmdbid></tvshow>"#,
        )
        .expect("valid tvshow NFO");

        let MetadataDocument::Series(series) = nfo.imported.document else {
            panic!("expected series");
        };
        assert_eq!(series.title, "Example Series");
        assert_eq!(series.tmdb_id, Some(456));
        assert!(series.seasons.is_empty());
    }

    #[test]
    fn rejects_doctype_and_entity_references() {
        let error = parse_nfo_bytes(
            br#"<!DOCTYPE movie [<!ENTITY secret SYSTEM "file:///etc/passwd">]>
                <movie><title>&secret;</title></movie>"#,
        )
        .expect_err("unsafe XML");
        assert_eq!(error.code(), StableErrorCode::InvalidInput);
        assert_eq!(error.kind(), MetadataErrorKind::UnsafeXml);
    }

    #[test]
    fn requires_supported_root_and_title() {
        let root_error =
            parse_nfo_bytes(br#"<episodedetails><title>Pilot</title></episodedetails>"#)
                .expect_err("unsupported root");
        assert_eq!(root_error.kind(), MetadataErrorKind::UnsupportedMediaType);

        let title_error =
            parse_nfo_bytes(br#"<movie><year>2024</year></movie>"#).expect_err("missing title");
        assert_eq!(title_error.kind(), MetadataErrorKind::Validation);
        assert_eq!(title_error.violations()[0].field, "$.title");
    }
}
