use async_trait::async_trait;
use futures::{StreamExt, stream};
use vidman_domain::{BackendPath, ErrorCode, OperationResult, VidmanError};
use vidman_storage::{
    ListOptions, ListPage, ObjectMetadata, StorageBackend, StorageCapabilities, WritePrecondition,
};

pub struct WebDavBackendUnavailable {
    id: String,
    capabilities: StorageCapabilities,
}

impl WebDavBackendUnavailable {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            capabilities: StorageCapabilities {
                list: false,
                stat: false,
                mkdir: false,
                move_path: false,
                copy: false,
                move_to_trash: false,
                permanent_delete: false,
                read: false,
                write: false,
                atomic_move: false,
                case_sensitive: None,
                max_component_bytes: None,
                max_path_bytes: None,
            },
        }
    }

    fn unavailable() -> VidmanError {
        VidmanError::new(
            ErrorCode::UnsupportedCapability,
            "WebDAV is not included in the current local CLI milestone",
        )
    }
}

#[async_trait]
impl StorageBackend for WebDavBackendUnavailable {
    fn backend_id(&self) -> &str {
        &self.id
    }
    fn capabilities(&self) -> &StorageCapabilities {
        &self.capabilities
    }
    async fn stat(&self, _: &BackendPath) -> Result<Option<ObjectMetadata>, VidmanError> {
        Err(Self::unavailable())
    }
    fn list<'a>(
        &'a self,
        _: &'a BackendPath,
        _: ListOptions,
    ) -> futures::stream::BoxStream<'a, Result<ListPage, VidmanError>> {
        stream::once(async { Err(Self::unavailable()) }).boxed()
    }
    async fn mkdir_all(
        &self,
        _: &BackendPath,
        _: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        Err(Self::unavailable())
    }
    async fn move_path(
        &self,
        _: &BackendPath,
        _: &BackendPath,
        _: bool,
        _: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        Err(Self::unavailable())
    }
    async fn copy_path(
        &self,
        _: &BackendPath,
        _: &BackendPath,
        _: bool,
        _: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        Err(Self::unavailable())
    }
    async fn move_to_trash(
        &self,
        _: &BackendPath,
        _: &BackendPath,
        _: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        Err(Self::unavailable())
    }
    async fn delete_permanently(
        &self,
        _: &BackendPath,
        _: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        Err(Self::unavailable())
    }
    async fn read_small(&self, _: &BackendPath, _: usize) -> Result<Vec<u8>, VidmanError> {
        Err(Self::unavailable())
    }
    async fn write_small(
        &self,
        _: &BackendPath,
        _: &[u8],
        _: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        Err(Self::unavailable())
    }
}
