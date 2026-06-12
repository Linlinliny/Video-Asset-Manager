use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidInput,
    MissingRequiredInput,
    ConfigurationInvalid,
    CredentialMissing,
    AuthenticationFailed,
    PermissionDenied,
    NotFound,
    PartialSuccess,
    Conflict,
    RevisionConflict,
    IdempotencyConflict,
    TargetExists,
    PathEscape,
    UnsupportedCapability,
    CrossBackendMoveUnsupported,
    CrossVolumeMoveUnsupported,
    PlanInvalid,
    PlanExpired,
    PlanDigestMismatch,
    PlanNotConfirmed,
    ConfirmationExpired,
    ConfirmationConsumed,
    SourceChanged,
    OperationUnknown,
    TaskNotResumable,
    TaskCancelled,
    ProviderUnavailable,
    RateLimited,
    NetworkTimeout,
    PayloadTooLarge,
    FieldTooLong,
    DatabaseUnavailable,
    MigrationFailed,
    DependencyMissing,
    SecurityPolicyBlocked,
    InternalError,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::MissingRequiredInput => "missing_required_input",
            Self::ConfigurationInvalid => "configuration_invalid",
            Self::CredentialMissing => "credential_missing",
            Self::AuthenticationFailed => "authentication_failed",
            Self::PermissionDenied => "permission_denied",
            Self::NotFound => "not_found",
            Self::PartialSuccess => "partial_success",
            Self::Conflict => "conflict",
            Self::RevisionConflict => "revision_conflict",
            Self::IdempotencyConflict => "idempotency_conflict",
            Self::TargetExists => "target_exists",
            Self::PathEscape => "path_escape",
            Self::UnsupportedCapability => "unsupported_capability",
            Self::CrossBackendMoveUnsupported => "cross_backend_move_unsupported",
            Self::CrossVolumeMoveUnsupported => "cross_volume_move_unsupported",
            Self::PlanInvalid => "plan_invalid",
            Self::PlanExpired => "plan_expired",
            Self::PlanDigestMismatch => "plan_digest_mismatch",
            Self::PlanNotConfirmed => "plan_not_confirmed",
            Self::ConfirmationExpired => "confirmation_expired",
            Self::ConfirmationConsumed => "confirmation_consumed",
            Self::SourceChanged => "source_changed",
            Self::OperationUnknown => "operation_unknown",
            Self::TaskNotResumable => "task_not_resumable",
            Self::TaskCancelled => "task_cancelled",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::RateLimited => "rate_limited",
            Self::NetworkTimeout => "network_timeout",
            Self::PayloadTooLarge => "payload_too_large",
            Self::FieldTooLong => "field_too_long",
            Self::DatabaseUnavailable => "database_unavailable",
            Self::MigrationFailed => "migration_failed",
            Self::DependencyMissing => "dependency_missing",
            Self::SecurityPolicyBlocked => "security_policy_blocked",
            Self::InternalError => "internal_error",
        }
    }

    pub const fn exit_code(self) -> i32 {
        match self {
            Self::InternalError => 1,
            Self::InvalidInput | Self::MissingRequiredInput => 2,
            Self::ConfigurationInvalid => 3,
            Self::CredentialMissing | Self::AuthenticationFailed => 4,
            Self::PermissionDenied => 5,
            Self::NotFound => 6,
            Self::PartialSuccess => 7,
            Self::Conflict
            | Self::RevisionConflict
            | Self::IdempotencyConflict
            | Self::TargetExists => 8,
            Self::PathEscape => 9,
            Self::UnsupportedCapability
            | Self::CrossBackendMoveUnsupported
            | Self::CrossVolumeMoveUnsupported => 10,
            Self::PlanInvalid
            | Self::PlanExpired
            | Self::PlanDigestMismatch
            | Self::PlanNotConfirmed
            | Self::ConfirmationExpired
            | Self::ConfirmationConsumed => 11,
            Self::SourceChanged => 12,
            Self::OperationUnknown => 13,
            Self::TaskNotResumable => 14,
            Self::TaskCancelled => 15,
            Self::ProviderUnavailable | Self::RateLimited | Self::NetworkTimeout => 16,
            Self::PayloadTooLarge | Self::FieldTooLong => 17,
            Self::DatabaseUnavailable | Self::MigrationFailed => 18,
            Self::DependencyMissing => 19,
            Self::SecurityPolicyBlocked => 20,
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VidmanError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    #[serde(default)]
    pub details: Value,
}

impl VidmanError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: false,
            details: Value::Object(Default::default()),
        }
    }

    pub fn retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }
}

impl fmt::Display for VidmanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for VidmanError {}

impl From<std::io::Error> for VidmanError {
    fn from(value: std::io::Error) -> Self {
        let code = match value.kind() {
            std::io::ErrorKind::NotFound => ErrorCode::NotFound,
            std::io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
            std::io::ErrorKind::AlreadyExists => ErrorCode::TargetExists,
            _ => ErrorCode::InternalError,
        };
        Self::new(code, value.to_string())
    }
}
