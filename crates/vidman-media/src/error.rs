use thiserror::Error;
use vidman_domain::{ErrorCode, VidmanError};

pub type StableErrorCode = ErrorCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectionErrorKind {
    Io,
    DependencyMissing,
    Timeout,
    ProbeFailed,
    OutputTooLarge,
    InvalidOutput,
    InvalidPath,
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct InspectionError {
    code: StableErrorCode,
    kind: InspectionErrorKind,
    message: String,
    retryable: bool,
    field: Option<String>,
}

impl InspectionError {
    pub fn code(&self) -> StableErrorCode {
        self.code
    }

    pub fn kind(&self) -> InspectionErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn retryable(&self) -> bool {
        self.retryable
    }

    pub fn field(&self) -> Option<&str> {
        self.field.as_deref()
    }

    pub(crate) fn dependency_missing() -> Self {
        Self::dependency_missing_with_message(
            "bundled ffprobe is not available; install the packaged runtime or set VIDMAN_FFPROBE for diagnostics"
                .to_string(),
        )
    }

    pub(crate) fn dependency_missing_with_message(message: String) -> Self {
        Self {
            code: StableErrorCode::DependencyMissing,
            kind: InspectionErrorKind::DependencyMissing,
            message,
            retryable: false,
            field: None,
        }
    }

    pub(crate) fn timeout() -> Self {
        Self {
            code: StableErrorCode::ProviderUnavailable,
            kind: InspectionErrorKind::Timeout,
            message: "ffprobe timed out".to_string(),
            retryable: true,
            field: None,
        }
    }

    pub(crate) fn probe_failed() -> Self {
        Self {
            code: StableErrorCode::InvalidInput,
            kind: InspectionErrorKind::ProbeFailed,
            message: "ffprobe could not inspect the media file".to_string(),
            retryable: false,
            field: None,
        }
    }

    pub(crate) fn output_too_large() -> Self {
        Self {
            code: StableErrorCode::PayloadTooLarge,
            kind: InspectionErrorKind::OutputTooLarge,
            message: "ffprobe output exceeds the supported limit".to_string(),
            retryable: false,
            field: None,
        }
    }

    pub(crate) fn invalid_output(field: impl Into<String>) -> Self {
        Self {
            code: StableErrorCode::DependencyMissing,
            kind: InspectionErrorKind::InvalidOutput,
            message: "ffprobe returned incompatible JSON output".to_string(),
            retryable: false,
            field: Some(field.into()),
        }
    }

    pub(crate) fn invalid_path() -> Self {
        Self {
            code: StableErrorCode::InvalidInput,
            kind: InspectionErrorKind::InvalidPath,
            message: "media path must reference a regular local file".to_string(),
            retryable: false,
            field: Some("$file".to_owned()),
        }
    }

    pub(crate) fn input_io(error: &std::io::Error) -> Self {
        let (code, message) = match error.kind() {
            std::io::ErrorKind::NotFound => (StableErrorCode::NotFound, "media file was not found"),
            std::io::ErrorKind::PermissionDenied => (
                StableErrorCode::PermissionDenied,
                "permission denied while reading media file",
            ),
            _ => (
                StableErrorCode::InternalError,
                "failed to inspect media file metadata",
            ),
        };
        Self {
            code,
            kind: InspectionErrorKind::Io,
            message: message.to_string(),
            retryable: false,
            field: Some("$file".to_owned()),
        }
    }

    pub(crate) fn process_io(error: &std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::NotFound => Self::dependency_missing(),
            std::io::ErrorKind::PermissionDenied => Self {
                code: StableErrorCode::PermissionDenied,
                kind: InspectionErrorKind::Io,
                message: "permission denied while starting ffprobe".to_string(),
                retryable: false,
                field: None,
            },
            _ => Self {
                code: StableErrorCode::InternalError,
                kind: InspectionErrorKind::Io,
                message: "failed to start ffprobe".to_string(),
                retryable: false,
                field: None,
            },
        }
    }
}

impl From<InspectionError> for VidmanError {
    fn from(error: InspectionError) -> Self {
        let details = serde_json::json!({
            "kind": format!("{:?}", error.kind),
            "field": error.field,
        });
        VidmanError::new(error.code, error.message)
            .retryable(error.retryable)
            .with_details(details)
    }
}
