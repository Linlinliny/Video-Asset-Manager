use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use vidman_domain::{BackendPath, ObjectSnapshot, ObjectType, OperationResult, VidmanError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageCapabilities {
    pub list: bool,
    pub stat: bool,
    pub mkdir: bool,
    pub move_path: bool,
    pub copy: bool,
    pub move_to_trash: bool,
    pub permanent_delete: bool,
    pub read: bool,
    pub write: bool,
    pub atomic_move: bool,
    pub case_sensitive: Option<bool>,
    pub max_component_bytes: Option<usize>,
    pub max_path_bytes: Option<usize>,
}

impl StorageCapabilities {
    pub fn local() -> Self {
        Self {
            list: true,
            stat: true,
            mkdir: true,
            move_path: true,
            copy: true,
            move_to_trash: true,
            permanent_delete: true,
            read: true,
            write: true,
            atomic_move: true,
            case_sensitive: None,
            max_component_bytes: Some(255),
            max_path_bytes: Some(1024),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectMetadata {
    pub object_type: ObjectType,
    pub path: BackendPath,
    pub size: u64,
    pub modified_at: Option<DateTime<Utc>>,
    pub etag: Option<String>,
    pub quick_hash: Option<String>,
    pub backend_revision: Option<String>,
}

impl ObjectMetadata {
    pub fn snapshot(&self) -> ObjectSnapshot {
        ObjectSnapshot {
            object_type: self.object_type,
            size: self.size,
            modified_at: self.modified_at,
            etag: self.etag.clone(),
            quick_hash: self.quick_hash.clone(),
            backend_revision: self.backend_revision.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListOptions {
    pub recursive: bool,
    pub page_size: usize,
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListPage {
    pub entries: Vec<ObjectMetadata>,
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WritePrecondition {
    pub operation_id: uuid::Uuid,
    pub idempotency_key: String,
    pub expected_source: Option<ObjectSnapshot>,
    pub expected_target_absent: bool,
    pub expected_target: Option<ObjectSnapshot>,
}

#[async_trait]
pub trait StorageBackend: Send + Sync {
    fn backend_id(&self) -> &str;

    fn capabilities(&self) -> &StorageCapabilities;

    async fn stat(&self, path: &BackendPath) -> Result<Option<ObjectMetadata>, VidmanError>;

    fn list<'a>(
        &'a self,
        path: &'a BackendPath,
        options: ListOptions,
    ) -> BoxStream<'a, Result<ListPage, VidmanError>>;

    async fn mkdir_all(
        &self,
        path: &BackendPath,
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError>;

    async fn move_path(
        &self,
        source: &BackendPath,
        target: &BackendPath,
        overwrite: bool,
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError>;

    async fn copy_path(
        &self,
        source: &BackendPath,
        target: &BackendPath,
        overwrite: bool,
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError>;

    async fn move_to_trash(
        &self,
        source: &BackendPath,
        trash_target: &BackendPath,
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError>;

    async fn delete_permanently(
        &self,
        path: &BackendPath,
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError>;

    async fn read_small(
        &self,
        path: &BackendPath,
        max_bytes: usize,
    ) -> Result<Vec<u8>, VidmanError>;

    async fn write_small(
        &self,
        path: &BackendPath,
        bytes: &[u8],
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError>;
}
