use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;
use vidman_domain::ErrorCode;

pub const CLI_SCHEMA_VERSION: &str = "vidman.cli/v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorDto {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub details: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliSuccess<T> {
    pub schema_version: String,
    pub command: String,
    pub request_id: Uuid,
    pub result: T,
}

impl<T> CliSuccess<T> {
    pub fn new(command: impl Into<String>, request_id: Uuid, result: T) -> Self {
        Self {
            schema_version: CLI_SCHEMA_VERSION.into(),
            command: command.into(),
            request_id,
            result,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliFailure {
    pub schema_version: String,
    pub command: String,
    pub request_id: Uuid,
    pub error: ErrorDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventDto {
    pub schema_version: String,
    pub event_id: Uuid,
    pub event_type: String,
    pub time: DateTime<Utc>,
    pub task_id: Option<Uuid>,
    pub data: Value,
}
