use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::{StreamExt, stream, stream::BoxStream};
use std::path::{Path, PathBuf};
use tokio::fs;
use vidman_domain::{
    BackendPath, ErrorCode, ObjectSnapshot, ObjectType, OperationResult, VidmanError,
};
use vidman_storage::{
    ListOptions, ListPage, ObjectMetadata, StorageBackend, StorageCapabilities, WritePrecondition,
};
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct LocalBackend {
    id: String,
    root: PathBuf,
    capabilities: StorageCapabilities,
}

impl LocalBackend {
    pub async fn new(id: impl Into<String>, root: impl AsRef<Path>) -> Result<Self, VidmanError> {
        let root = fs::canonicalize(root.as_ref()).await.map_err(map_io)?;
        if !fs::metadata(&root).await.map_err(map_io)?.is_dir() {
            return Err(VidmanError::new(
                ErrorCode::InvalidInput,
                "local backend root must be a directory",
            ));
        }
        Ok(Self {
            id: id.into(),
            root,
            capabilities: StorageCapabilities::local(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn lexical_path(&self, path: &BackendPath) -> PathBuf {
        let mut output = self.root.clone();
        for segment in path
            .as_str()
            .split('/')
            .filter(|segment| !segment.is_empty())
        {
            output.push(segment);
        }
        output
    }

    async fn checked_existing_path(&self, path: &BackendPath) -> Result<PathBuf, VidmanError> {
        let lexical = self.lexical_path(path);
        let symlink = fs::symlink_metadata(&lexical).await.map_err(map_io)?;
        if symlink.file_type().is_symlink() {
            return Err(VidmanError::new(
                ErrorCode::SecurityPolicyBlocked,
                "symbolic links are not followed",
            ));
        }
        let canonical = fs::canonicalize(&lexical).await.map_err(map_io)?;
        if !canonical.starts_with(&self.root) {
            return Err(VidmanError::new(
                ErrorCode::PathEscape,
                "resolved local path is outside the authorized root",
            ));
        }
        Ok(canonical)
    }

    async fn checked_target_path(&self, path: &BackendPath) -> Result<PathBuf, VidmanError> {
        let lexical = self.lexical_path(path);
        let mut ancestor = lexical.as_path();
        while !ancestor.exists() {
            ancestor = ancestor.parent().ok_or_else(|| {
                VidmanError::new(ErrorCode::PathEscape, "target has no safe parent")
            })?;
        }
        let canonical = fs::canonicalize(ancestor).await.map_err(map_io)?;
        if !canonical.starts_with(&self.root) {
            return Err(VidmanError::new(
                ErrorCode::PathEscape,
                "target parent is outside the authorized root",
            ));
        }
        Ok(lexical)
    }

    async fn metadata_for(
        &self,
        path: &BackendPath,
        os_path: &Path,
    ) -> Result<ObjectMetadata, VidmanError> {
        let metadata = fs::metadata(os_path).await.map_err(map_io)?;
        let modified_at = metadata.modified().ok().map(DateTime::<Utc>::from);
        Ok(ObjectMetadata {
            object_type: if metadata.is_dir() {
                ObjectType::Directory
            } else {
                ObjectType::File
            },
            path: path.clone(),
            size: metadata.len(),
            modified_at,
            etag: None,
            quick_hash: None,
            backend_revision: None,
        })
    }

    async fn verify_precondition(
        &self,
        source: Option<&BackendPath>,
        target: Option<&BackendPath>,
        precondition: &WritePrecondition,
    ) -> Result<(), VidmanError> {
        if let Some(source) = source {
            let actual = self.stat(source).await?.ok_or_else(|| {
                VidmanError::new(ErrorCode::SourceChanged, "source no longer exists")
            })?;
            if let Some(expected) = &precondition.expected_source
                && !snapshot_matches(expected, &actual.snapshot())
            {
                return Err(VidmanError::new(
                    ErrorCode::SourceChanged,
                    "source snapshot changed after planning",
                ));
            }
        }
        if let Some(target) = target {
            let actual = self.stat(target).await?;
            if precondition.expected_target_absent && actual.is_some() {
                return Err(VidmanError::new(
                    ErrorCode::TargetExists,
                    "target exists and overwrite is disabled",
                ));
            }
            if let (Some(expected), Some(actual)) = (&precondition.expected_target, actual)
                && !snapshot_matches(expected, &actual.snapshot())
            {
                return Err(VidmanError::new(
                    ErrorCode::Conflict,
                    "target snapshot changed after planning",
                ));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl StorageBackend for LocalBackend {
    fn backend_id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> &StorageCapabilities {
        &self.capabilities
    }

    async fn stat(&self, path: &BackendPath) -> Result<Option<ObjectMetadata>, VidmanError> {
        let lexical = self.lexical_path(path);
        match fs::symlink_metadata(&lexical).await {
            Ok(metadata) if metadata.file_type().is_symlink() => Ok(None),
            Ok(_) => {
                let checked = self.checked_existing_path(path).await?;
                self.metadata_for(path, &checked).await.map(Some)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(map_io(error)),
        }
    }

    fn list<'a>(
        &'a self,
        path: &'a BackendPath,
        options: ListOptions,
    ) -> BoxStream<'a, Result<ListPage, VidmanError>> {
        let base = self.lexical_path(path);
        let root = self.root.clone();
        let max_depth = if options.recursive { usize::MAX } else { 1 };
        let page_size = options.page_size.clamp(1, 10_000);
        let result = (|| {
            let mut entries = Vec::new();
            for entry in WalkDir::new(&base)
                .min_depth(1)
                .max_depth(max_depth)
                .follow_links(false)
                .into_iter()
            {
                let entry = entry.map_err(|error| {
                    VidmanError::new(ErrorCode::PermissionDenied, error.to_string())
                })?;
                if entry.file_type().is_symlink() || should_ignore(entry.path(), &root) {
                    continue;
                }
                let relative = entry.path().strip_prefix(&root).map_err(|_| {
                    VidmanError::new(ErrorCode::PathEscape, "listed path escaped root")
                })?;
                let relative = relative
                    .iter()
                    .map(|segment| segment.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                let backend_path = BackendPath::new(relative)?;
                let metadata = entry.metadata().map_err(|error| {
                    VidmanError::new(ErrorCode::PermissionDenied, error.to_string())
                })?;
                entries.push(ObjectMetadata {
                    object_type: if metadata.is_dir() {
                        ObjectType::Directory
                    } else {
                        ObjectType::File
                    },
                    path: backend_path,
                    size: metadata.len(),
                    modified_at: metadata.modified().ok().map(DateTime::<Utc>::from),
                    etag: None,
                    quick_hash: None,
                    backend_revision: None,
                });
            }
            let pages = entries
                .chunks(page_size)
                .map(|chunk| {
                    Ok(ListPage {
                        entries: chunk.to_vec(),
                        continuation: None,
                    })
                })
                .collect::<Vec<Result<ListPage, VidmanError>>>();
            Ok::<_, VidmanError>(pages)
        })();

        match result {
            Ok(pages) => stream::iter(pages).boxed(),
            Err(error) => stream::once(async move { Err(error) }).boxed(),
        }
    }

    async fn mkdir_all(
        &self,
        path: &BackendPath,
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        self.verify_precondition(None, Some(path), &precondition)
            .await
            .or_else(|error| {
                if error.code == ErrorCode::TargetExists {
                    Ok(())
                } else {
                    Err(error)
                }
            })?;
        let target = self.checked_target_path(path).await?;
        fs::create_dir_all(&target).await.map_err(map_io)?;
        let metadata = self.metadata_for(path, &target).await?;
        Ok(result(
            None,
            Some(path.clone()),
            Some(metadata.snapshot()),
            true,
        ))
    }

    async fn move_path(
        &self,
        source: &BackendPath,
        target: &BackendPath,
        overwrite: bool,
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        if overwrite {
            return Err(VidmanError::new(
                ErrorCode::InvalidInput,
                "overwrite is forbidden by the first-version contract",
            ));
        }
        self.verify_precondition(Some(source), Some(target), &precondition)
            .await?;
        if self.stat(target).await?.is_some() {
            return Err(VidmanError::new(
                ErrorCode::TargetExists,
                "target exists and overwrite is disabled",
            ));
        }
        let source_os = self.checked_existing_path(source).await?;
        let target_os = self.checked_target_path(target).await?;
        ensure_same_volume(&source_os, target_os.parent().unwrap_or(&self.root))?;
        if let Some(parent) = target_os.parent() {
            fs::create_dir_all(parent).await.map_err(map_io)?;
        }
        fs::rename(&source_os, &target_os).await.map_err(|error| {
            if error.raw_os_error() == Some(18) {
                VidmanError::new(
                    ErrorCode::CrossVolumeMoveUnsupported,
                    "local move crosses filesystem volumes",
                )
            } else {
                map_io(error)
            }
        })?;
        let metadata = self.metadata_for(target, &target_os).await?;
        Ok(result(
            Some(source.clone()),
            Some(target.clone()),
            Some(metadata.snapshot()),
            true,
        ))
    }

    async fn copy_path(
        &self,
        source: &BackendPath,
        target: &BackendPath,
        overwrite: bool,
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        if overwrite {
            return Err(VidmanError::new(
                ErrorCode::InvalidInput,
                "overwrite is forbidden",
            ));
        }
        self.verify_precondition(Some(source), Some(target), &precondition)
            .await?;
        let source_os = self.checked_existing_path(source).await?;
        let target_os = self.checked_target_path(target).await?;
        if let Some(parent) = target_os.parent() {
            fs::create_dir_all(parent).await.map_err(map_io)?;
        }
        let temporary = target_os.with_extension(format!(
            "{}.partial",
            target_os
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
        ));
        fs::copy(&source_os, &temporary).await.map_err(map_io)?;
        let source_size = fs::metadata(&source_os).await.map_err(map_io)?.len();
        let target_size = fs::metadata(&temporary).await.map_err(map_io)?.len();
        if source_size != target_size {
            let _ = fs::remove_file(&temporary).await;
            return Err(VidmanError::new(
                ErrorCode::InternalError,
                "copied file size did not match source",
            ));
        }
        fs::rename(&temporary, &target_os).await.map_err(map_io)?;
        let metadata = self.metadata_for(target, &target_os).await?;
        Ok(result(
            Some(source.clone()),
            Some(target.clone()),
            Some(metadata.snapshot()),
            true,
        ))
    }

    async fn move_to_trash(
        &self,
        source: &BackendPath,
        trash_target: &BackendPath,
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        self.move_path(source, trash_target, false, precondition)
            .await
    }

    async fn delete_permanently(
        &self,
        path: &BackendPath,
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        self.verify_precondition(Some(path), None, &precondition)
            .await?;
        let os_path = self.checked_existing_path(path).await?;
        let metadata = fs::metadata(&os_path).await.map_err(map_io)?;
        if metadata.is_dir() {
            fs::remove_dir(&os_path).await.map_err(map_io)?;
        } else {
            fs::remove_file(&os_path).await.map_err(map_io)?;
        }
        Ok(result(Some(path.clone()), None, None, true))
    }

    async fn read_small(
        &self,
        path: &BackendPath,
        max_bytes: usize,
    ) -> Result<Vec<u8>, VidmanError> {
        let os_path = self.checked_existing_path(path).await?;
        let metadata = fs::metadata(&os_path).await.map_err(map_io)?;
        if metadata.len() > max_bytes as u64 {
            return Err(VidmanError::new(
                ErrorCode::PayloadTooLarge,
                "file exceeds the configured read limit",
            ));
        }
        fs::read(os_path).await.map_err(map_io)
    }

    async fn write_small(
        &self,
        path: &BackendPath,
        bytes: &[u8],
        precondition: WritePrecondition,
    ) -> Result<OperationResult, VidmanError> {
        self.verify_precondition(None, Some(path), &precondition)
            .await?;
        let target_os = self.checked_target_path(path).await?;
        if let Some(parent) = target_os.parent() {
            fs::create_dir_all(parent).await.map_err(map_io)?;
        }
        let temporary = target_os.with_extension(format!(
            "{}.partial",
            target_os
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
        ));
        fs::write(&temporary, bytes).await.map_err(map_io)?;
        fs::rename(&temporary, &target_os).await.map_err(map_io)?;
        let metadata = self.metadata_for(path, &target_os).await?;
        Ok(result(
            None,
            Some(path.clone()),
            Some(metadata.snapshot()),
            true,
        ))
    }
}

fn result(
    source_path: Option<BackendPath>,
    target_path: Option<BackendPath>,
    target_snapshot: Option<ObjectSnapshot>,
    atomic: bool,
) -> OperationResult {
    OperationResult {
        source_path,
        target_path,
        target_snapshot,
        backend_request_id: None,
        atomic,
        precondition_guarantee: "checked_immediately_before_write".into(),
    }
}

fn snapshot_matches(expected: &ObjectSnapshot, actual: &ObjectSnapshot) -> bool {
    expected.object_type == actual.object_type
        && expected.size == actual.size
        && expected.modified_at == actual.modified_at
        && expected
            .quick_hash
            .as_ref()
            .is_none_or(|hash| actual.quick_hash.as_ref() == Some(hash))
        && expected
            .etag
            .as_ref()
            .is_none_or(|etag| actual.etag.as_ref() == Some(etag))
}

fn should_ignore(path: &Path, root: &Path) -> bool {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative.components().any(|component| {
        let value = component.as_os_str().to_string_lossy();
        value.starts_with('.')
            || matches!(
                value.as_ref(),
                "trash" | "Conflicts" | "Unsorted" | "冲突" | "待处理"
            )
    })
}

fn map_io(error: std::io::Error) -> VidmanError {
    let code = match error.kind() {
        std::io::ErrorKind::NotFound => ErrorCode::NotFound,
        std::io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        std::io::ErrorKind::AlreadyExists => ErrorCode::TargetExists,
        _ => ErrorCode::InternalError,
    };
    let mut mapped = VidmanError::new(code, error.to_string());
    if matches!(error.kind(), std::io::ErrorKind::DirectoryNotEmpty) {
        mapped = VidmanError::new(
            ErrorCode::PartialSuccess,
            "directory is not empty; manual cleanup is required",
        )
        .with_details(serde_json::json!({
            "reason": "directory_not_empty",
            "manual_action_required": true
        }));
    }
    mapped
}

#[cfg(unix)]
fn ensure_same_volume(source: &Path, target_parent: &Path) -> Result<(), VidmanError> {
    use std::os::unix::fs::MetadataExt;
    let source_device = std::fs::metadata(source).map_err(map_io)?.dev();
    let mut ancestor = target_parent;
    while !ancestor.exists() {
        ancestor = ancestor
            .parent()
            .ok_or_else(|| VidmanError::new(ErrorCode::PathEscape, "target parent is invalid"))?;
    }
    let target_device = std::fs::metadata(ancestor).map_err(map_io)?.dev();
    if source_device != target_device {
        return Err(VidmanError::new(
            ErrorCode::CrossVolumeMoveUnsupported,
            "local move crosses filesystem volumes",
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_same_volume(_source: &Path, _target_parent: &Path) -> Result<(), VidmanError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use uuid::Uuid;

    fn precondition(snapshot: ObjectSnapshot) -> WritePrecondition {
        WritePrecondition {
            operation_id: Uuid::now_v7(),
            idempotency_key: "test".into(),
            expected_source: Some(snapshot),
            expected_target_absent: true,
            expected_target: None,
        }
    }

    #[tokio::test]
    async fn moves_file_with_snapshot_check() {
        let temp = tempdir().unwrap();
        std::fs::write(temp.path().join("a.mkv"), b"test").unwrap();
        let backend = LocalBackend::new("local", temp.path()).await.unwrap();
        let source = BackendPath::new("a.mkv").unwrap();
        let target = BackendPath::new("Movie/a.mkv").unwrap();
        let snapshot = backend.stat(&source).await.unwrap().unwrap().snapshot();
        backend
            .move_path(&source, &target, false, precondition(snapshot))
            .await
            .unwrap();
        assert!(temp.path().join("Movie/a.mkv").exists());
    }

    #[tokio::test]
    async fn rejects_changed_source() {
        let temp = tempdir().unwrap();
        std::fs::write(temp.path().join("a.mkv"), b"test").unwrap();
        let backend = LocalBackend::new("local", temp.path()).await.unwrap();
        let source = BackendPath::new("a.mkv").unwrap();
        let target = BackendPath::new("b.mkv").unwrap();
        let snapshot = backend.stat(&source).await.unwrap().unwrap().snapshot();
        std::fs::write(temp.path().join("a.mkv"), b"changed").unwrap();
        let error = backend
            .move_path(&source, &target, false, precondition(snapshot))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::SourceChanged);
    }
}
