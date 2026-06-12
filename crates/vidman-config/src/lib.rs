//! Versioned, format-preserving configuration support for Vidman.
//!
//! Credentials are intentionally outside this crate. A configuration file may
//! contain secret references such as `auth_ref`, but never plaintext secret
//! fields.

use chrono::Utc;
use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;
use toml_edit::{DocumentMut, Item, Table, Value};

pub const CONFIG_VERSION: i64 = 1;
pub const CONFIG_SCHEMA: &str = "vidman.config/v1";

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub type AppConfig = ConfigFile;
pub type AppPaths = PlatformPaths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformPaths {
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub database_file: PathBuf,
    pub cache_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub plans_dir: PathBuf,
    pub temp_dir: PathBuf,
}

impl PlatformPaths {
    pub fn default_for_platform() -> Result<Self, ConfigError> {
        Self::discover()
    }

    pub fn discover() -> Result<Self, ConfigError> {
        let config_root = dirs::config_dir().ok_or(ConfigError::HomeDirectoryUnavailable)?;
        let data_root = dirs::data_dir().ok_or(ConfigError::HomeDirectoryUnavailable)?;
        let cache_root = dirs::cache_dir().ok_or(ConfigError::HomeDirectoryUnavailable)?;
        let config_dir = config_root.join("vidman");
        let data_dir = data_root.join("vidman");
        let cache_dir = cache_root.join("vidman");

        Ok(Self {
            config_file: config_dir.join("config.toml"),
            database_file: data_dir.join("vidman.db"),
            logs_dir: data_dir.join("logs"),
            plans_dir: data_dir.join("plans"),
            temp_dir: cache_dir.join("tmp"),
            data_dir,
            cache_dir,
        })
    }

    pub fn from_config(config: &AppConfig) -> Result<Self, ConfigError> {
        Ok(Self {
            config_file: config.path().to_path_buf(),
            data_dir: configured_path(config, "paths.data_dir")?,
            database_file: configured_path(config, "paths.database_file")?,
            cache_dir: configured_path(config, "paths.cache_dir")?,
            logs_dir: configured_path(config, "paths.logs_dir")?,
            plans_dir: configured_path(config, "paths.plans_dir")?,
            temp_dir: configured_path(config, "paths.temp_dir")?,
        })
    }

    #[cfg(test)]
    fn under(root: &Path) -> Self {
        let data_dir = root.join("data");
        let cache_dir = root.join("cache");
        Self {
            config_file: data_dir.join("config.toml"),
            database_file: data_dir.join("vidman.db"),
            logs_dir: data_dir.join("logs"),
            plans_dir: data_dir.join("plans"),
            temp_dir: cache_dir.join("tmp"),
            data_dir,
            cache_dir,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigCompatibility {
    V1,
    NewerVersion(i64),
}

impl ConfigCompatibility {
    pub fn writable(self) -> bool {
        matches!(self, Self::V1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigWarning {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationReport {
    pub schema: &'static str,
    pub compatibility: ConfigCompatibility,
    pub writable: bool,
    pub warnings: Vec<ConfigWarning>,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("the platform configuration directory is unavailable")]
    HomeDirectoryUnavailable,
    #[error("configuration file not found: {path}")]
    NotFound { path: PathBuf },
    #[error("configuration file already exists: {path}")]
    AlreadyExists { path: PathBuf },
    #[error("configuration I/O failed for {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid TOML syntax in {path} at line {line}, column {column}")]
    Parse {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    #[error("missing required configuration field `{path}`")]
    MissingField { path: String },
    #[error("invalid type for `{path}`: expected {expected}, found {actual}")]
    InvalidFieldType {
        path: String,
        expected: &'static str,
        actual: &'static str,
    },
    #[error("invalid value for `{path}`: {reason}")]
    InvalidValue { path: String, reason: &'static str },
    #[error("plaintext credential field `{path}` is forbidden")]
    PlaintextCredential { path: String },
    #[error("configuration version {found} is unsupported by this build")]
    UnsupportedVersion { found: i64 },
    #[error("configuration version {found} is read-only in this build")]
    NewerVersionReadOnly { found: i64 },
    #[error("unknown or non-settable configuration key `{path}`")]
    UnknownKey { path: String },
    #[error("configuration key `{path}` cannot be changed")]
    ReadOnlyKey { path: String },
    #[error("invalid value syntax for `{path}`; expected {expected}")]
    InvalidSetValue {
        path: String,
        expected: &'static str,
    },
    #[error("configuration key path `{path}` crosses a non-table value")]
    NonTablePath { path: String },
}

#[derive(Debug, Clone)]
pub struct ConfigFile {
    path: PathBuf,
    document: DocumentMut,
    compatibility: ConfigCompatibility,
    warnings: Vec<ConfigWarning>,
}

impl ConfigFile {
    pub fn default_for_platform() -> Result<Self, ConfigError> {
        let paths = AppPaths::default_for_platform()?;
        Self::parse(paths.config_file.clone(), &default_config_text(&paths))
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref().to_path_buf();
        let text = fs::read_to_string(&path).map_err(|source| {
            if source.kind() == io::ErrorKind::NotFound {
                ConfigError::NotFound { path: path.clone() }
            } else {
                ConfigError::Io {
                    path: path.clone(),
                    source,
                }
            }
        })?;
        Self::parse(path, &text)
    }

    pub fn validate_path(path: impl AsRef<Path>) -> Result<ValidationReport, ConfigError> {
        Ok(Self::load(path)?.report())
    }

    pub fn parse(path: PathBuf, text: &str) -> Result<Self, ConfigError> {
        let document = DocumentMut::from_str(text).map_err(|error| {
            let (line, column) = error
                .span()
                .map(|span| line_column(text, span.start))
                .unwrap_or((1, 1));
            ConfigError::Parse {
                path: path.clone(),
                line,
                column,
            }
        })?;
        let (compatibility, warnings) = validate_document(&document)?;
        Ok(Self {
            path,
            document,
            compatibility,
            warnings,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn compatibility(&self) -> ConfigCompatibility {
        self.compatibility
    }

    pub fn report(&self) -> ValidationReport {
        ValidationReport {
            schema: CONFIG_SCHEMA,
            compatibility: self.compatibility,
            writable: self.compatibility.writable(),
            warnings: self.warnings.clone(),
        }
    }

    pub fn validate(&self) -> Result<ValidationReport, ConfigError> {
        let (compatibility, warnings) = validate_document(&self.document)?;
        Ok(ValidationReport {
            schema: CONFIG_SCHEMA,
            compatibility,
            writable: compatibility.writable(),
            warnings,
        })
    }

    pub fn warnings(&self) -> &[ConfigWarning] {
        &self.warnings
    }

    pub fn show(&self) -> String {
        self.document.to_string()
    }

    pub fn show_redacted(&self) -> String {
        let mut redacted = self.document.clone();
        redact_sensitive_document(&mut redacted);
        redacted.to_string()
    }

    pub fn get(&self, key: &str) -> Result<String, ConfigError> {
        let item = get_item(&self.document, key)
            .ok_or_else(|| ConfigError::UnknownKey { path: key.into() })?;
        Ok(render_item(item))
    }

    pub fn get_redacted(&self, key: &str) -> Result<String, ConfigError> {
        if path_allows_plaintext_but_requires_redaction(key) {
            let item = get_item(&self.document, key)
                .ok_or_else(|| ConfigError::UnknownKey { path: key.into() })?;
            let value = render_item(item);
            if value.is_empty() {
                Ok(value)
            } else {
                Ok(REDACTED_VALUE.to_string())
            }
        } else {
            self.get(key)
        }
    }

    pub fn set(&mut self, key: &str, input: &str) -> Result<(), ConfigError> {
        if let ConfigCompatibility::NewerVersion(found) = self.compatibility {
            return Err(ConfigError::NewerVersionReadOnly { found });
        }
        if key == "config_version" {
            return Err(ConfigError::ReadOnlyKey { path: key.into() });
        }
        if is_sensitive_key(last_segment(key)) && !path_allows_plaintext_but_requires_redaction(key)
        {
            return Err(ConfigError::PlaintextCredential { path: key.into() });
        }

        let rule = field_rule(key)
            .filter(|rule| rule.settable)
            .ok_or_else(|| ConfigError::UnknownKey { path: key.into() })?;
        let value = parse_set_value(key, input, rule)?;
        let mut candidate = self.document.clone();
        replace_value(&mut candidate, key, value)?;
        let (compatibility, warnings) = validate_document(&candidate)?;
        self.document = candidate;
        self.compatibility = compatibility;
        self.warnings = warnings;
        Ok(())
    }

    pub fn save(&self) -> Result<(), ConfigError> {
        if let ConfigCompatibility::NewerVersion(found) = self.compatibility {
            return Err(ConfigError::NewerVersionReadOnly { found });
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        if self.path.exists() {
            create_latest_backup(&self.path)?;
        }
        atomic_write(&self.path, self.document.to_string().as_bytes())
    }

    pub fn write_new(&self, path: impl AsRef<Path>) -> Result<AppConfig, ConfigError> {
        let path = path.as_ref().to_path_buf();
        if path.exists() {
            return Err(ConfigError::AlreadyExists { path });
        }
        let mut candidate = self.clone();
        candidate.path = path.clone();
        candidate.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        atomic_write(&path, candidate.document.to_string().as_bytes())?;
        Ok(candidate)
    }
}

const REDACTED_VALUE: &str = "[REDACTED]";

fn redact_sensitive_document(document: &mut DocumentMut) {
    redact_sensitive_table(document.as_table_mut(), "");
}

fn redact_sensitive_table(table: &mut Table, prefix: &str) {
    let keys: Vec<String> = table.iter().map(|(key, _)| key.to_string()).collect();
    for key in keys {
        let path = join_path(prefix, &key);
        let Some(item) = table.get_mut(&key) else {
            continue;
        };
        if path_allows_plaintext_but_requires_redaction(&path) {
            if let Some(existing) = item.as_value() {
                let needs_redaction = existing
                    .as_str()
                    .map(|value| !value.is_empty())
                    .unwrap_or_else(|| !existing.to_string().trim().is_empty());
                if needs_redaction {
                    let mut replacement = Value::from(REDACTED_VALUE);
                    *replacement.decor_mut() = existing.decor().clone();
                    *item = Item::Value(replacement);
                }
            }
            continue;
        }
        if let Some(child) = item.as_table_mut() {
            redact_sensitive_table(child, &path);
        } else if let Some(children) = item.as_array_of_tables_mut() {
            for child in children.iter_mut() {
                redact_sensitive_table(child, &format!("{path}[]"));
            }
        }
    }
}

fn path_allows_plaintext_but_requires_redaction(path: &str) -> bool {
    normalize_path(path) == "metadata.providers.tmdb.token"
}

fn normalize_path(path: &str) -> String {
    path.trim().to_ascii_lowercase().replace('-', "_")
}

pub fn initialize(paths: &PlatformPaths, overwrite: bool) -> Result<ConfigFile, ConfigError> {
    if paths.config_file.exists() && !overwrite {
        return Err(ConfigError::AlreadyExists {
            path: paths.config_file.clone(),
        });
    }

    let text = default_config_text(paths);
    let config = ConfigFile::parse(paths.config_file.clone(), &text)?;
    if let Some(parent) = paths.config_file.parent() {
        fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    if overwrite && paths.config_file.exists() {
        create_latest_backup(&paths.config_file)?;
    }
    atomic_write(&paths.config_file, text.as_bytes())?;
    Ok(config)
}

pub fn default_config_text(paths: &PlatformPaths) -> String {
    let data_dir = toml_string(&paths.data_dir);
    let database_file = toml_string(&paths.database_file);
    let cache_dir = toml_string(&paths.cache_dir);
    let logs_dir = toml_string(&paths.logs_dir);
    let plans_dir = toml_string(&paths.plans_dir);
    let temp_dir = toml_string(&paths.temp_dir);

    format!(
        r#"config_version = 1

[app]
language = "system"
default_output = "human"
color = "auto"
timezone = "system"

[paths]
data_dir = {data_dir}
database_file = {database_file}
cache_dir = {cache_dir}
logs_dir = {logs_dir}
plans_dir = {plans_dir}
temp_dir = {temp_dir}

[metadata]
default_provider = "tmdb"
language = "system"
allow_offline = true
candidate_limit = 5
confidence_threshold = 90
detail_cache_days = 7

[metadata.providers.tmdb]
enabled = true
token = ""
auth_ref = ""

[storage]
default_backend_id = ""

[scan]
mode = "auto"
quick_hash = false
video_extensions_add = []
video_extensions_exclude = []
subtitle_extensions_add = []
subtitle_extensions_exclude = []
attachment_extensions_add = []
attachment_extensions_exclude = []
ignore_globs = []
symlink_policy = "ignore"
finder_alias_policy = "ignore"
permission_error_policy = "skip_warn"
incremental_cache = true
incremental_cache_max_age_days = 30
use_modified_time = true
quick_hash_algorithm = "blake3"
quick_hash_head_bytes = 1048576
quick_hash_tail_bytes = 1048576

[inspect]
mode = "auto"
concurrency = 2
cache = true
remote_range = true
allow_temporary_download = "ask"
temporary_download_limit_bytes = 1073741824

[organize]
default_metadata_provider = "tmdb"
trash_strategy = "per_root"
conflict_strategy = "move_to_conflicts"
unsorted_strategy = "preview"
poster = true
fanart = false
empty_directory_strategy = "move_to_trash"
unknown_attachment_strategy = "keep"

[naming]
directory_language = "system"
media_server_compatibility = true
simple_template = false
include_tmdb_id = true
template_files = []
regex_rule_files = []
version_tag_order = ["resolution", "source", "dynamic_range", "video_codec", "audio_codec", "audio_channels", "audio_language", "subtitle_language", "release_group"]
unicode_normalization = "nfc"
cross_platform_safe_names = true

[tasks]
local_concurrency = 2
retry_attempts = 3
request_timeout_seconds = 30
long_operation_timeout_seconds = 300
plan_valid_for_hours = 24
history_retention_days = 90
ctrl_c = "safe_then_force"

[api]
enabled = false
listen = "0.0.0.0"
port = 8080
base_path = "/"
token_ref = ""
trusted_proxies = []
cors_origins = []
read_rate_per_minute = 60
write_rate_per_minute = 10
apply_rate_per_minute = 2

[mcp]
enabled = false
transport = "stdio"
listen = "127.0.0.1"
port = 0
read_only = false
read_rate_per_minute = 60
write_rate_per_minute = 10
apply_rate_per_minute = 2

[cache]
max_size_gb = 5
cleanup_policy = "oldest_first"
scan_ttl_days = 30
metadata_detail_ttl_days = 7
inspection_ttl_days = 30
temporary_file_ttl_hours = 2

[logging]
level = "info"
format = "text"
rotation = "daily"
retention_days = 90
path_redaction = "relative"

[security]
redact_logs = true
detailed_paths = false
trusted_tls_fingerprints = []
confirmation_token_minutes = 10
diagnostic_export = "strict"
"#
    )
}

fn validate_document(
    document: &DocumentMut,
) -> Result<(ConfigCompatibility, Vec<ConfigWarning>), ConfigError> {
    scan_sensitive_table(document.as_table(), "")?;

    let version_item = document
        .get("config_version")
        .ok_or_else(|| ConfigError::MissingField {
            path: "config_version".into(),
        })?;
    let version = version_item
        .as_integer()
        .ok_or_else(|| ConfigError::InvalidFieldType {
            path: "config_version".into(),
            expected: "integer",
            actual: item_type(version_item),
        })?;

    if version > CONFIG_VERSION {
        return Ok((
            ConfigCompatibility::NewerVersion(version),
            vec![ConfigWarning {
                path: "config_version".into(),
                message: format!(
                    "configuration version {version} is newer than supported version {CONFIG_VERSION}; writes are disabled"
                ),
            }],
        ));
    }
    if version != CONFIG_VERSION {
        return Err(ConfigError::UnsupportedVersion { found: version });
    }

    let mut warnings = Vec::new();
    validate_table(document.as_table(), "", &mut warnings)?;
    validate_cross_fields(document)?;
    Ok((ConfigCompatibility::V1, warnings))
}

fn validate_table(
    table: &Table,
    prefix: &str,
    warnings: &mut Vec<ConfigWarning>,
) -> Result<(), ConfigError> {
    for (key, item) in table {
        let path = join_path(prefix, key);
        if let Some(rule) = field_rule(&path) {
            validate_field(&path, item, rule)?;
            continue;
        }

        match container_rule(&path) {
            Some(ContainerKind::Table) => {
                let child = item
                    .as_table()
                    .ok_or_else(|| ConfigError::InvalidFieldType {
                        path: path.clone(),
                        expected: "table",
                        actual: item_type(item),
                    })?;
                validate_table(child, &path, warnings)?;
            }
            Some(ContainerKind::ArrayOfTables) => {
                let children =
                    item.as_array_of_tables()
                        .ok_or_else(|| ConfigError::InvalidFieldType {
                            path: path.clone(),
                            expected: "array of tables",
                            actual: item_type(item),
                        })?;
                for child in children {
                    validate_table(child, &format!("{path}[]"), warnings)?;
                }
            }
            None => warnings.push(ConfigWarning {
                path: path.clone(),
                message: format!("unknown field `{path}` was preserved"),
            }),
        }
    }
    Ok(())
}

fn validate_field(path: &str, item: &Item, rule: FieldRule) -> Result<(), ConfigError> {
    let type_matches = match rule.kind {
        FieldKind::String => item.is_str(),
        FieldKind::Integer => item.is_integer(),
        FieldKind::Float => item.is_float() || item.is_integer(),
        FieldKind::Boolean => item.is_bool(),
        FieldKind::StringArray => item
            .as_array()
            .is_some_and(|values| values.iter().all(Value::is_str)),
    };
    if !type_matches {
        return Err(ConfigError::InvalidFieldType {
            path: path.into(),
            expected: rule.kind.description(),
            actual: item_type(item),
        });
    }

    if let Some(allowed) = rule.allowed {
        let value = item.as_str().expect("string rule checked above");
        if !allowed.contains(&value) {
            return Err(ConfigError::InvalidValue {
                path: path.into(),
                reason: "value is outside the allowed enum",
            });
        }
    }

    if let Some(min) = rule.min {
        let number = numeric_value(item).expect("numeric rule checked above");
        if number < min as f64 {
            return Err(ConfigError::InvalidValue {
                path: path.into(),
                reason: "value is below the allowed minimum",
            });
        }
    }
    if let Some(max) = rule.max {
        let number = numeric_value(item).expect("numeric rule checked above");
        if number > max as f64 {
            return Err(ConfigError::InvalidValue {
                path: path.into(),
                reason: "value is above the allowed maximum",
            });
        }
    }
    Ok(())
}

fn validate_cross_fields(document: &DocumentMut) -> Result<(), ConfigError> {
    require_true(document, "security.redact_logs")?;
    require_true(document, "naming.cross_platform_safe_names")?;
    require_string(document, "security.diagnostic_export", "strict")?;
    require_string(document, "naming.unicode_normalization", "nfc")?;

    for key in [
        "paths.data_dir",
        "paths.database_file",
        "paths.cache_dir",
        "paths.logs_dir",
        "paths.plans_dir",
        "paths.temp_dir",
    ] {
        if get_item(document, key)
            .and_then(Item::as_str)
            .is_some_and(str::is_empty)
        {
            return Err(ConfigError::InvalidValue {
                path: key.into(),
                reason: "path cannot be empty",
            });
        }
    }

    let mut backend_ids = HashSet::new();
    let mut enabled_backend_ids = HashSet::new();
    if let Some(backends) =
        get_item(document, "storage.backends").and_then(Item::as_array_of_tables)
    {
        for backend in backends {
            let id = required_table_string(backend, "storage.backends[].id")?;
            let backend_type = required_table_string(backend, "storage.backends[].type")?;
            required_table_string(backend, "storage.backends[].name")?;
            if id.is_empty() {
                return Err(ConfigError::InvalidValue {
                    path: "storage.backends[].id".into(),
                    reason: "backend id cannot be empty",
                });
            }
            if !backend_ids.insert(id.to_owned()) {
                return Err(ConfigError::InvalidValue {
                    path: "storage.backends[].id".into(),
                    reason: "backend ids must be unique",
                });
            }
            if backend_type == "webdav" && backend.get("base_url").and_then(Item::as_str).is_none()
            {
                return Err(ConfigError::MissingField {
                    path: "storage.backends[].base_url".into(),
                });
            }
            if backend
                .get("enabled")
                .and_then(Item::as_bool)
                .unwrap_or(true)
            {
                enabled_backend_ids.insert(id.to_owned());
            }
        }
    }

    let default_backend = get_item(document, "storage.default_backend_id")
        .and_then(Item::as_str)
        .unwrap_or_default();
    if !default_backend.is_empty() && !enabled_backend_ids.contains(default_backend) {
        return Err(ConfigError::InvalidValue {
            path: "storage.default_backend_id".into(),
            reason: "default backend must reference an enabled backend",
        });
    }
    Ok(())
}

fn required_table_string<'a>(table: &'a Table, path: &str) -> Result<&'a str, ConfigError> {
    let key = last_segment(path);
    let item = table
        .get(key)
        .ok_or_else(|| ConfigError::MissingField { path: path.into() })?;
    item.as_str().ok_or_else(|| ConfigError::InvalidFieldType {
        path: path.into(),
        expected: "string",
        actual: item_type(item),
    })
}

fn require_true(document: &DocumentMut, path: &str) -> Result<(), ConfigError> {
    if get_item(document, path).and_then(Item::as_bool) != Some(true) {
        return Err(ConfigError::InvalidValue {
            path: path.into(),
            reason: "security baseline cannot be disabled",
        });
    }
    Ok(())
}

fn require_string(
    document: &DocumentMut,
    path: &str,
    expected: &'static str,
) -> Result<(), ConfigError> {
    if get_item(document, path).and_then(Item::as_str) != Some(expected) {
        return Err(ConfigError::InvalidValue {
            path: path.into(),
            reason: "security baseline value cannot be changed",
        });
    }
    Ok(())
}

fn scan_sensitive_table(table: &Table, prefix: &str) -> Result<(), ConfigError> {
    for (key, item) in table {
        let path = join_path(prefix, key);
        if is_sensitive_key(key) && path != "metadata.providers.tmdb.token" {
            return Err(ConfigError::PlaintextCredential { path });
        }
        if let Some(child) = item.as_table() {
            scan_sensitive_table(child, &path)?;
        } else if let Some(children) = item.as_array_of_tables() {
            for child in children {
                scan_sensitive_table(child, &format!("{path}[]"))?;
            }
        } else if let Some(value) = item.as_value() {
            scan_sensitive_value(value, &path)?;
        }
    }
    Ok(())
}

fn scan_sensitive_value(value: &Value, prefix: &str) -> Result<(), ConfigError> {
    match value {
        Value::InlineTable(table) => {
            for (key, child) in table {
                let path = join_path(prefix, key);
                if is_sensitive_key(key) && path != "metadata.providers.tmdb.token" {
                    return Err(ConfigError::PlaintextCredential { path });
                }
                scan_sensitive_value(child, &path)?;
            }
        }
        Value::Array(array) => {
            for child in array {
                scan_sensitive_value(child, &format!("{prefix}[]"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_sensitive_key(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace('-', "_");
    if normalized.ends_with("_ref") || normalized.ends_with("_file") {
        return false;
    }
    if normalized == "confirmation_token_minutes" {
        return false;
    }
    // TMDB token is a read-only public API key, not a secret credential
    if normalized == "metadata.providers.tmdb.token" {
        return false;
    }
    normalized.split('_').any(|segment| {
        matches!(
            segment,
            "credential"
                | "credentials"
                | "password"
                | "passwd"
                | "token"
                | "cookie"
                | "cookies"
                | "authorization"
                | "secret"
        )
    })
}

#[derive(Debug, Clone, Copy)]
enum ContainerKind {
    Table,
    ArrayOfTables,
}

fn container_rule(path: &str) -> Option<ContainerKind> {
    match path {
        "app"
        | "paths"
        | "metadata"
        | "metadata.providers"
        | "metadata.providers.tmdb"
        | "storage"
        | "scan"
        | "inspect"
        | "organize"
        | "naming"
        | "tasks"
        | "api"
        | "mcp"
        | "cache"
        | "logging"
        | "security"
        | "storage.backends[].options" => Some(ContainerKind::Table),
        "storage.backends" => Some(ContainerKind::ArrayOfTables),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy)]
enum FieldKind {
    String,
    Integer,
    Float,
    Boolean,
    StringArray,
}

impl FieldKind {
    fn description(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Float => "number",
            Self::Boolean => "boolean",
            Self::StringArray => "array of strings",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FieldRule {
    kind: FieldKind,
    allowed: Option<&'static [&'static str]>,
    min: Option<i64>,
    max: Option<i64>,
    settable: bool,
}

impl FieldRule {
    const fn scalar(kind: FieldKind) -> Self {
        Self {
            kind,
            allowed: None,
            min: None,
            max: None,
            settable: true,
        }
    }

    const fn enumeration(allowed: &'static [&'static str]) -> Self {
        Self {
            kind: FieldKind::String,
            allowed: Some(allowed),
            min: None,
            max: None,
            settable: true,
        }
    }

    const fn range(kind: FieldKind, min: i64, max: i64) -> Self {
        Self {
            kind,
            allowed: None,
            min: Some(min),
            max: Some(max),
            settable: true,
        }
    }
}

fn field_rule(path: &str) -> Option<FieldRule> {
    use FieldKind::{Boolean, Float, Integer, String, StringArray};

    let rule = match path {
        "config_version" => FieldRule {
            settable: false,
            ..FieldRule::scalar(Integer)
        },
        "app.language" | "metadata.language" | "naming.directory_language" => {
            FieldRule::enumeration(&["system", "en", "zh-CN"])
        }
        "app.default_output" => FieldRule::enumeration(&["human", "json", "ndjson"]),
        "app.color" => FieldRule::enumeration(&["auto", "always", "never"]),
        "app.timezone" => FieldRule::enumeration(&["system", "utc"]),
        "paths.data_dir"
        | "paths.database_file"
        | "paths.cache_dir"
        | "paths.logs_dir"
        | "paths.plans_dir"
        | "paths.temp_dir"
        | "metadata.default_provider"
        | "metadata.providers.tmdb.auth_ref"
        | "storage.default_backend_id"
        | "organize.default_metadata_provider"
        | "api.listen"
        | "api.base_path"
        | "api.token_ref"
        | "mcp.listen" => FieldRule::scalar(String),
        "metadata.allow_offline"
        | "metadata.providers.tmdb.enabled"
        | "scan.quick_hash"
        | "scan.incremental_cache"
        | "scan.use_modified_time"
        | "inspect.cache"
        | "inspect.remote_range"
        | "organize.poster"
        | "organize.fanart"
        | "naming.media_server_compatibility"
        | "naming.simple_template"
        | "naming.include_tmdb_id"
        | "naming.cross_platform_safe_names"
        | "api.enabled"
        | "mcp.enabled"
        | "mcp.read_only"
        | "security.redact_logs"
        | "security.detailed_paths"
        | "storage.backends[].enabled"
        | "storage.backends[].options.use_modified_time" => FieldRule::scalar(Boolean),
        "metadata.providers.tmdb.token" => FieldRule::scalar(String),
        "metadata.candidate_limit" => FieldRule::range(Integer, 1, 20),
        "metadata.confidence_threshold" => FieldRule::range(Integer, 0, 100),
        "metadata.detail_cache_days" => FieldRule::range(Integer, 0, 365),
        "scan.incremental_cache_max_age_days"
        | "cache.scan_ttl_days"
        | "cache.metadata_detail_ttl_days"
        | "cache.inspection_ttl_days"
        | "logging.retention_days"
        | "tasks.history_retention_days" => FieldRule::range(Integer, 0, 3650),
        "scan.quick_hash_head_bytes"
        | "scan.quick_hash_tail_bytes"
        | "inspect.temporary_download_limit_bytes" => FieldRule::range(Integer, 0, i64::MAX),
        "inspect.concurrency" | "tasks.local_concurrency" => FieldRule::range(Integer, 1, 8),
        "tasks.retry_attempts" => FieldRule::range(Integer, 0, 10),
        "tasks.request_timeout_seconds"
        | "tasks.long_operation_timeout_seconds"
        | "tasks.plan_valid_for_hours"
        | "storage.backends[].options.request_timeout_seconds"
        | "storage.backends[].options.long_operation_timeout_seconds"
        | "cache.temporary_file_ttl_hours" => FieldRule::range(Integer, 1, 86400),
        "api.port" => FieldRule::range(Integer, 1, 65535),
        "mcp.port" => FieldRule::range(Integer, 0, 65535),
        "api.read_rate_per_minute"
        | "api.write_rate_per_minute"
        | "api.apply_rate_per_minute"
        | "mcp.read_rate_per_minute"
        | "mcp.write_rate_per_minute"
        | "mcp.apply_rate_per_minute"
        | "security.confirmation_token_minutes" => FieldRule::range(Integer, 1, 1440),
        "cache.max_size_gb" => FieldRule::range(Float, 0, i64::MAX),
        "scan.video_extensions_add"
        | "scan.video_extensions_exclude"
        | "scan.subtitle_extensions_add"
        | "scan.subtitle_extensions_exclude"
        | "scan.attachment_extensions_add"
        | "scan.attachment_extensions_exclude"
        | "scan.ignore_globs"
        | "naming.template_files"
        | "naming.regex_rule_files"
        | "naming.version_tag_order"
        | "api.trusted_proxies"
        | "api.cors_origins"
        | "security.trusted_tls_fingerprints" => FieldRule::scalar(StringArray),
        "scan.mode" | "inspect.mode" => FieldRule::enumeration(&["auto", "quick", "detailed"]),
        "scan.symlink_policy" | "scan.finder_alias_policy" => {
            FieldRule::enumeration(&["ignore", "follow"])
        }
        "scan.permission_error_policy" => FieldRule::enumeration(&["skip_warn", "fail"]),
        "scan.quick_hash_algorithm" => FieldRule::enumeration(&["blake3"]),
        "inspect.allow_temporary_download" => FieldRule::enumeration(&["never", "ask", "always"]),
        "organize.trash_strategy" => FieldRule::enumeration(&["per_root", "unified"]),
        "organize.conflict_strategy" => {
            FieldRule::enumeration(&["move_to_conflicts", "skip", "fail"])
        }
        "organize.unsorted_strategy" => FieldRule::enumeration(&["preview", "keep", "fail"]),
        "organize.empty_directory_strategy" => FieldRule::enumeration(&["move_to_trash", "keep"]),
        "organize.unknown_attachment_strategy" => FieldRule::enumeration(&["keep", "move", "skip"]),
        "naming.unicode_normalization" => FieldRule::enumeration(&["nfc"]),
        "tasks.ctrl_c" => FieldRule::enumeration(&["safe_then_force"]),
        "mcp.transport" => FieldRule::enumeration(&["stdio", "streamable-http"]),
        "cache.cleanup_policy" => FieldRule::enumeration(&["oldest_first"]),
        "logging.level" => FieldRule::enumeration(&["trace", "debug", "info", "warn", "error"]),
        "logging.format" => FieldRule::enumeration(&["text", "json"]),
        "logging.rotation" => FieldRule::enumeration(&["daily"]),
        "logging.path_redaction" => FieldRule::enumeration(&["relative", "hashed"]),
        "security.diagnostic_export" => FieldRule::enumeration(&["strict"]),
        "storage.backends[].id"
        | "storage.backends[].name"
        | "storage.backends[].base_url"
        | "storage.backends[].auth_ref"
        | "storage.backends[].options.tls_fingerprint" => FieldRule::scalar(String),
        "storage.backends[].type" => FieldRule::enumeration(&["local", "webdav"]),
        "storage.backends[].options.auth_type" => {
            FieldRule::enumeration(&["none", "basic", "bearer", "custom_header"])
        }
        "storage.backends[].options.case_sensitivity" => {
            FieldRule::enumeration(&["auto", "sensitive", "insensitive"])
        }
        _ => return None,
    };
    Some(rule)
}

fn parse_set_value(path: &str, input: &str, rule: FieldRule) -> Result<Value, ConfigError> {
    let invalid = || ConfigError::InvalidSetValue {
        path: path.into(),
        expected: rule.kind.description(),
    };
    let value = match rule.kind {
        FieldKind::String => {
            if input.starts_with('"') || input.starts_with('\'') {
                Value::from_str(input).map_err(|_| invalid())?
            } else {
                Value::from(input)
            }
        }
        FieldKind::Integer => Value::from(input.parse::<i64>().map_err(|_| invalid())?),
        FieldKind::Float => Value::from(input.parse::<f64>().map_err(|_| invalid())?),
        FieldKind::Boolean => Value::from(input.parse::<bool>().map_err(|_| invalid())?),
        FieldKind::StringArray => {
            let parsed = Value::from_str(input).map_err(|_| invalid())?;
            if !matches!(&parsed, Value::Array(values) if values.iter().all(Value::is_str)) {
                return Err(invalid());
            }
            parsed
        }
    };

    let item = Item::Value(value.clone());
    validate_field(path, &item, rule)?;
    Ok(value)
}

fn replace_value(
    document: &mut DocumentMut,
    path: &str,
    mut value: Value,
) -> Result<(), ConfigError> {
    let mut segments = path.split('.').peekable();
    let mut table = document.as_table_mut();
    let mut walked = String::new();

    while let Some(segment) = segments.next() {
        if !walked.is_empty() {
            walked.push('.');
        }
        walked.push_str(segment);
        if segments.peek().is_none() {
            if let Some(existing) = table.get(segment).and_then(Item::as_value) {
                *value.decor_mut() = existing.decor().clone();
            }
            table.insert(segment, Item::Value(value));
            return Ok(());
        }

        if !table.contains_key(segment) {
            table.insert(segment, Item::Table(Table::new()));
        }
        table = table
            .get_mut(segment)
            .and_then(Item::as_table_mut)
            .ok_or_else(|| ConfigError::NonTablePath {
                path: walked.clone(),
            })?;
    }
    Err(ConfigError::UnknownKey { path: path.into() })
}

fn get_item<'a>(document: &'a DocumentMut, path: &str) -> Option<&'a Item> {
    let mut segments = path.split('.');
    let first = segments.next()?;
    let mut item = document.get(first)?;
    for segment in segments {
        item = item.as_table()?.get(segment)?;
    }
    Some(item)
}

fn render_item(item: &Item) -> String {
    if let Some(value) = item.as_str() {
        value.to_owned()
    } else {
        item.to_string().trim().to_owned()
    }
}

fn item_type(item: &Item) -> &'static str {
    if item.is_none() {
        "none"
    } else if item.is_str() {
        "string"
    } else if item.is_integer() {
        "integer"
    } else if item.is_float() {
        "float"
    } else if item.is_bool() {
        "boolean"
    } else if item.is_array() {
        "array"
    } else if item.is_table() {
        "table"
    } else if item.is_array_of_tables() {
        "array of tables"
    } else {
        "value"
    }
}

fn numeric_value(item: &Item) -> Option<f64> {
    item.as_integer()
        .map(|value| value as f64)
        .or_else(|| item.as_float())
}

fn join_path(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn last_segment(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}

fn configured_path(config: &AppConfig, key: &str) -> Result<PathBuf, ConfigError> {
    let raw = config.get(key)?;
    if raw.is_empty() {
        return Err(ConfigError::InvalidValue {
            path: key.into(),
            reason: "path cannot be empty",
        });
    }
    if raw == "~" {
        return dirs::home_dir().ok_or(ConfigError::HomeDirectoryUnavailable);
    }
    if let Some(relative) = raw.strip_prefix("~/") {
        return dirs::home_dir()
            .map(|home| home.join(relative))
            .ok_or(ConfigError::HomeDirectoryUnavailable);
    }
    Ok(PathBuf::from(raw))
}

fn toml_string(path: &Path) -> String {
    Value::from(path.to_string_lossy().as_ref()).to_string()
}

fn line_column(text: &str, byte_offset: usize) -> (usize, usize) {
    let prefix = &text[..byte_offset.min(text.len())];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = prefix
        .rsplit_once('\n')
        .map_or(prefix.len() + 1, |(_, tail)| tail.len() + 1);
    (line, column)
}

fn create_latest_backup(path: &Path) -> Result<PathBuf, ConfigError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.toml");
    let prefix = format!("{file_name}.bak.");
    let timestamp = Utc::now().format("%Y%m%d-%H%M%S%.3f");
    let backup = parent.join(format!("{prefix}{timestamp}"));
    fs::copy(path, &backup).map_err(|source| ConfigError::Io {
        path: backup.clone(),
        source,
    })?;
    File::open(&backup)
        .and_then(|file| file.sync_all())
        .map_err(|source| ConfigError::Io {
            path: backup.clone(),
            source,
        })?;

    let entries = fs::read_dir(parent).map_err(|source| ConfigError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| ConfigError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
        if entry.path() != backup
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix))
        {
            fs::remove_file(entry.path()).map_err(|source| ConfigError::Io {
                path: entry.path(),
                source,
            })?;
        }
    }
    sync_directory(parent)?;
    Ok(backup)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), ConfigError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.toml");
    let temp_path = parent.join(format!(".{file_name}.tmp-{}-{counter}", std::process::id()));

    let result = (|| {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp_path, path)?;
        File::open(parent)?.sync_all()?;
        Ok::<_, io::Error>(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result.map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn sync_directory(path: &Path) -> Result<(), ConfigError> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })
}

impl fmt::Display for ConfigCompatibility {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V1 => formatter.write_str(CONFIG_SCHEMA),
            Self::NewerVersion(version) => write!(formatter, "newer config version {version}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn initialize_generates_loadable_v1_config_at_requested_paths() {
        let temp = tempdir().unwrap();
        let paths = PlatformPaths::under(temp.path());

        let initialized = initialize(&paths, false).unwrap();
        let loaded = ConfigFile::load(&paths.config_file).unwrap();

        assert_eq!(initialized.compatibility(), ConfigCompatibility::V1);
        assert_eq!(loaded.get("config_version").unwrap(), "1");
        assert_eq!(
            loaded.get("paths.plans_dir").unwrap(),
            paths.plans_dir.to_string_lossy()
        );
        assert!(loaded.warnings().is_empty());
    }

    #[test]
    fn unknown_fields_and_comments_survive_set_and_save() {
        let temp = tempdir().unwrap();
        let paths = PlatformPaths::under(temp.path());
        initialize(&paths, false).unwrap();
        let mut text = fs::read_to_string(&paths.config_file).unwrap();
        text.push_str("\n[future]\n# keep this comment\nfeature_flag = true\n");
        fs::write(&paths.config_file, text).unwrap();

        let mut config = ConfigFile::load(&paths.config_file).unwrap();
        assert!(
            config
                .warnings()
                .iter()
                .any(|warning| warning.path == "future")
        );
        config.set("metadata.candidate_limit", "12").unwrap();
        config.save().unwrap();

        let saved = fs::read_to_string(&paths.config_file).unwrap();
        assert!(saved.contains("# keep this comment"));
        assert!(saved.contains("feature_flag = true"));
        assert!(saved.contains("candidate_limit = 12"));
    }

    #[test]
    fn plaintext_credentials_are_blocked_without_echoing_values() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("config.toml");
        let secret = "do-not-echo-this";
        let text = format!(
            "config_version = 1\n[storage]\ndefault_backend_id = \"\"\npassword = \"{secret}\"\n"
        );

        let error = ConfigFile::parse(path, &text).unwrap_err();
        let message = error.to_string();
        assert!(matches!(
            error,
            ConfigError::PlaintextCredential { ref path }
                if path == "storage.password"
        ));
        assert!(!message.contains(secret));
    }

    #[test]
    fn wrong_known_field_type_reports_path_and_types() {
        let temp = tempdir().unwrap();
        let paths = PlatformPaths::under(temp.path());
        let text =
            default_config_text(&paths).replace("candidate_limit = 5", "candidate_limit = \"5\"");

        let error = ConfigFile::parse(paths.config_file, &text).unwrap_err();
        assert!(matches!(
            error,
            ConfigError::InvalidFieldType {
                ref path,
                expected: "integer",
                actual: "string",
            } if path == "metadata.candidate_limit"
        ));
    }

    #[test]
    fn set_uses_schema_types_and_rejects_invalid_ranges() {
        let temp = tempdir().unwrap();
        let paths = PlatformPaths::under(temp.path());
        let mut config =
            ConfigFile::parse(paths.config_file.clone(), &default_config_text(&paths)).unwrap();

        config.set("metadata.candidate_limit", "20").unwrap();
        config.set("metadata.allow_offline", "false").unwrap();
        assert_eq!(config.get("metadata.candidate_limit").unwrap(), "20");
        assert_eq!(config.get("metadata.allow_offline").unwrap(), "false");
        assert!(matches!(
            config.set("metadata.candidate_limit", "21"),
            Err(ConfigError::InvalidValue { .. })
        ));
        assert!(matches!(
            config.set("metadata.candidate_limit", "five"),
            Err(ConfigError::InvalidSetValue { .. })
        ));
    }

    #[test]
    fn newer_config_can_be_shown_but_not_changed() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("config.toml");
        let text = "config_version = 2\n[future]\nvalue = true\n";
        let mut config = ConfigFile::parse(path, text).unwrap();

        assert_eq!(config.compatibility(), ConfigCompatibility::NewerVersion(2));
        assert!(!config.report().writable);
        assert_eq!(config.get("future.value").unwrap(), "true");
        assert!(matches!(
            config.set("app.language", "en"),
            Err(ConfigError::NewerVersionReadOnly { found: 2 })
        ));
    }

    #[test]
    fn save_retains_only_one_automatic_backup() {
        let temp = tempdir().unwrap();
        let paths = PlatformPaths::under(temp.path());
        initialize(&paths, false).unwrap();
        let mut config = ConfigFile::load(&paths.config_file).unwrap();

        config.set("app.language", "en").unwrap();
        config.save().unwrap();
        config.set("app.language", "zh-CN").unwrap();
        config.save().unwrap();

        let prefix = "config.toml.bak.";
        let backups = fs::read_dir(paths.config_file.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with(prefix))
            })
            .count();
        assert_eq!(backups, 1);
    }

    #[test]
    fn sensitive_unknown_token_field_is_blocked() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("config.toml");
        let text = "config_version = 1\n[future]\napi_token = \"secret\"\n";
        assert!(matches!(
            ConfigFile::parse(path, text),
            Err(ConfigError::PlaintextCredential { ref path })
                if path == "future.api_token"
        ));
    }

    #[test]
    fn disguised_plaintext_credential_field_names_are_blocked() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("config.toml");
        let text = "config_version = 1\n[future]\ncustom_authorization_header_value = \"secret\"\n";
        assert!(matches!(
            ConfigFile::parse(path, text),
            Err(ConfigError::PlaintextCredential { ref path })
                if path == "future.custom_authorization_header_value"
        ));
    }

    #[test]
    fn app_config_and_paths_facade_support_cli_bootstrap() {
        let temp = tempdir().unwrap();
        let paths = PlatformPaths::under(temp.path());
        let default =
            ConfigFile::parse(paths.config_file.clone(), &default_config_text(&paths)).unwrap();

        let written = default.write_new(&paths.config_file).unwrap();
        let loaded = AppConfig::load(&paths.config_file).unwrap();
        let report = loaded.validate().unwrap();
        let resolved = AppPaths::from_config(&loaded).unwrap();

        assert_eq!(written.path(), paths.config_file);
        assert_eq!(report.compatibility, ConfigCompatibility::V1);
        assert_eq!(resolved.config_file, paths.config_file);
        assert_eq!(resolved.data_dir, paths.data_dir);
        assert_eq!(resolved.plans_dir, paths.plans_dir);
        assert_eq!(resolved.logs_dir, paths.logs_dir);
        assert_eq!(resolved.cache_dir, paths.cache_dir);
    }

    #[test]
    fn tmdb_token_can_be_set_but_show_and_get_are_redacted() {
        let temp = tempdir().unwrap();
        let paths = PlatformPaths::under(temp.path());
        let mut config =
            ConfigFile::parse(paths.config_file.clone(), &default_config_text(&paths)).unwrap();

        config
            .set(
                "metadata.providers.tmdb.token",
                "10a2ecc6dc9eab537f42bf47061cee56",
            )
            .unwrap();

        assert_eq!(
            config.get("metadata.providers.tmdb.token").unwrap(),
            "10a2ecc6dc9eab537f42bf47061cee56"
        );
        assert_eq!(
            config
                .get_redacted("metadata.providers.tmdb.token")
                .unwrap(),
            "[REDACTED]"
        );
        assert!(config.show().contains("10a2ecc6dc9eab537f42bf47061cee56"));
        assert!(
            !config
                .show_redacted()
                .contains("10a2ecc6dc9eab537f42bf47061cee56")
        );
        assert!(config.show_redacted().contains("token = \"[REDACTED]\""));
    }
}
