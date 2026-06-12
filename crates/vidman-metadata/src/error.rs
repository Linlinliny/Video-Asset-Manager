use serde::{Deserialize, Serialize};
use thiserror::Error;
use vidman_domain::{ErrorCode, VidmanError};

pub type StableErrorCode = ErrorCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataErrorKind {
    Io,
    PayloadTooLarge,
    InvalidEncoding,
    InvalidSyntax,
    UnsupportedSchema,
    UnsupportedMediaType,
    Validation,
    UnsafeXml,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldViolation {
    pub field: String,
    pub reason: String,
}

impl FieldViolation {
    pub(crate) fn new(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            reason: reason.into(),
        }
    }
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct MetadataError {
    code: StableErrorCode,
    kind: MetadataErrorKind,
    message: &'static str,
    violations: Vec<FieldViolation>,
}

impl MetadataError {
    pub fn code(&self) -> StableErrorCode {
        self.code
    }

    pub fn kind(&self) -> MetadataErrorKind {
        self.kind
    }

    pub fn message(&self) -> &'static str {
        self.message
    }

    pub fn violations(&self) -> &[FieldViolation] {
        &self.violations
    }

    pub(crate) fn invalid_syntax(format: &'static str) -> Self {
        Self {
            code: StableErrorCode::InvalidInput,
            kind: MetadataErrorKind::InvalidSyntax,
            message: "metadata file has invalid syntax",
            violations: vec![FieldViolation::new("$", format!("invalid {format} syntax"))],
        }
    }

    pub(crate) fn invalid_encoding() -> Self {
        Self {
            code: StableErrorCode::InvalidInput,
            kind: MetadataErrorKind::InvalidEncoding,
            message: "metadata file must be valid UTF-8",
            violations: vec![FieldViolation::new("$", "input is not valid UTF-8")],
        }
    }

    pub(crate) fn unsupported_schema(field: impl Into<String>) -> Self {
        Self {
            code: StableErrorCode::InvalidInput,
            kind: MetadataErrorKind::UnsupportedSchema,
            message: "metadata schema version is not supported",
            violations: vec![FieldViolation::new(field, "expected vidman.metadata/v1")],
        }
    }

    pub(crate) fn unsupported_media_type(field: impl Into<String>) -> Self {
        Self {
            code: StableErrorCode::InvalidInput,
            kind: MetadataErrorKind::UnsupportedMediaType,
            message: "metadata media type is not supported",
            violations: vec![FieldViolation::new(
                field,
                "expected movie, series, or personal",
            )],
        }
    }

    pub(crate) fn validation(violations: Vec<FieldViolation>) -> Self {
        Self {
            code: StableErrorCode::InvalidInput,
            kind: MetadataErrorKind::Validation,
            message: "metadata validation failed",
            violations,
        }
    }

    pub(crate) fn unsafe_xml(reason: &'static str) -> Self {
        Self {
            code: StableErrorCode::InvalidInput,
            kind: MetadataErrorKind::UnsafeXml,
            message: "NFO XML contains a disallowed construct",
            violations: vec![FieldViolation::new("$", reason)],
        }
    }

    pub(crate) fn too_large() -> Self {
        Self {
            code: StableErrorCode::PayloadTooLarge,
            kind: MetadataErrorKind::PayloadTooLarge,
            message: "metadata file exceeds the 10 MiB limit",
            violations: Vec::new(),
        }
    }

    pub(crate) fn from_io(error: &std::io::Error) -> Self {
        let (code, message) = match error.kind() {
            std::io::ErrorKind::NotFound => {
                (StableErrorCode::NotFound, "metadata file was not found")
            }
            std::io::ErrorKind::PermissionDenied => (
                StableErrorCode::PermissionDenied,
                "permission denied while reading metadata file",
            ),
            _ => (
                StableErrorCode::InternalError,
                "failed to read metadata file",
            ),
        };

        Self {
            code,
            kind: MetadataErrorKind::Io,
            message,
            violations: Vec::new(),
        }
    }
}

impl From<MetadataError> for VidmanError {
    fn from(error: MetadataError) -> Self {
        let details = serde_json::json!({
            "kind": format!("{:?}", error.kind),
            "violations": error.violations,
        });
        VidmanError::new(error.code, error.message).with_details(details)
    }
}
