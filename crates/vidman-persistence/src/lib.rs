//! Transitional local persistence for the CLI vertical slice.
//!
//! The first release requires SQLx + SQLite WAL. That adapter is intentionally
//! not impersonated here: [`PersistenceCapabilities`] reports SQLite,
//! migrations, transactions, and multi-process writes as unavailable. The
//! implementation in this module provides real, versioned JSON task,
//! idempotency, and Plan lookup indexes with atomic same-directory replacement.

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;
use uuid::Uuid;

pub const TASK_INDEX_SCHEMA: &str = "vidman.local-task-index/v1";
pub const IDEMPOTENCY_INDEX_SCHEMA: &str = "vidman.local-idempotency-index/v1";
pub const PLAN_INDEX_SCHEMA: &str = "vidman.local-plan-index/v1";
pub const PERSISTENCE_CAPABILITIES_SCHEMA: &str = "vidman.persistence-capabilities/v1";

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDataLayout {
    pub data_dir: PathBuf,
    pub plans_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub temp_dir: PathBuf,
    pub state_dir: PathBuf,
    pub task_index_file: PathBuf,
    pub idempotency_index_file: PathBuf,
    pub plan_index_file: PathBuf,
}

impl AppDataLayout {
    pub fn new(data_dir: impl Into<PathBuf>, cache_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        let cache_dir = cache_dir.into();
        let state_dir = data_dir.join("state");
        Self {
            plans_dir: data_dir.join("plans"),
            logs_dir: data_dir.join("logs"),
            temp_dir: cache_dir.join("tmp"),
            task_index_file: state_dir.join("tasks.json"),
            idempotency_index_file: state_dir.join("idempotency.json"),
            plan_index_file: state_dir.join("plans.json"),
            data_dir,
            cache_dir,
            state_dir,
        }
    }

    pub fn with_directories(
        data_dir: impl Into<PathBuf>,
        plans_dir: impl Into<PathBuf>,
        logs_dir: impl Into<PathBuf>,
        cache_dir: impl Into<PathBuf>,
        temp_dir: impl Into<PathBuf>,
    ) -> Self {
        let data_dir = data_dir.into();
        let state_dir = data_dir.join("state");
        Self {
            plans_dir: plans_dir.into(),
            logs_dir: logs_dir.into(),
            cache_dir: cache_dir.into(),
            temp_dir: temp_dir.into(),
            task_index_file: state_dir.join("tasks.json"),
            idempotency_index_file: state_dir.join("idempotency.json"),
            plan_index_file: state_dir.join("plans.json"),
            data_dir,
            state_dir,
        }
    }

    pub fn ensure_exists(&self) -> Result<(), PersistenceError> {
        for directory in [
            &self.data_dir,
            &self.plans_dir,
            &self.logs_dir,
            &self.cache_dir,
            &self.temp_dir,
            &self.state_dir,
        ] {
            fs::create_dir_all(directory).map_err(|source| PersistenceError::Io {
                path: directory.clone(),
                source,
            })?;
        }
        Ok(())
    }

    pub fn plan_path(&self, relative_path: &str) -> Result<PathBuf, PersistenceError> {
        validate_relative_plan_path(relative_path)?;
        Ok(self.plans_dir.join(relative_path))
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityAvailability {
    Supported,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CapabilityStatus {
    pub availability: CapabilityAvailability,
    pub detail: &'static str,
}

impl CapabilityStatus {
    const fn supported(detail: &'static str) -> Self {
        Self {
            availability: CapabilityAvailability::Supported,
            detail,
        }
    }

    const fn unavailable(detail: &'static str) -> Self {
        Self {
            availability: CapabilityAvailability::Unavailable,
            detail,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PersistenceCapabilities {
    pub schema_version: &'static str,
    pub backend: &'static str,
    pub task_index: CapabilityStatus,
    pub idempotency_index: CapabilityStatus,
    pub plan_lookup_index: CapabilityStatus,
    pub atomic_file_replace: CapabilityStatus,
    pub sqlite: CapabilityStatus,
    pub wal: CapabilityStatus,
    pub migrations: CapabilityStatus,
    pub database_backups: CapabilityStatus,
    pub unit_of_work_transactions: CapabilityStatus,
    pub multi_process_writes: CapabilityStatus,
    pub satisfies_req_data_001: bool,
}

impl PersistenceCapabilities {
    pub fn local_json_indexes() -> Self {
        Self {
            schema_version: PERSISTENCE_CAPABILITIES_SCHEMA,
            backend: "json_file_indexes",
            task_index: CapabilityStatus::supported("versioned local JSON task summaries"),
            idempotency_index: CapabilityStatus::supported(
                "hashed idempotency keys with request conflict detection",
            ),
            plan_lookup_index: CapabilityStatus::supported(
                "Plan ID to local Plan JSON path and digest lookup",
            ),
            atomic_file_replace: CapabilityStatus::supported(
                "same-directory temporary file, fsync, and rename",
            ),
            sqlite: CapabilityStatus::unavailable(
                "SQLx SQLite adapter is not implemented in this local vertical slice",
            ),
            wal: CapabilityStatus::unavailable("requires the future SQLite adapter"),
            migrations: CapabilityStatus::unavailable("requires the future SQLite adapter"),
            database_backups: CapabilityStatus::unavailable("requires the future SQLite adapter"),
            unit_of_work_transactions: CapabilityStatus::unavailable(
                "JSON files do not provide cross-index transactions",
            ),
            multi_process_writes: CapabilityStatus::unavailable(
                "writes are serialized only within one LocalStateStore instance",
            ),
            satisfies_req_data_001: false,
        }
    }
}

#[derive(Debug, Error)]
pub enum PersistenceError {
    #[error("persistence I/O failed for {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid JSON in {path} at line {line}, column {column}")]
    InvalidJson {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    #[error("unsupported index schema in {path}: expected {expected}, found {found}")]
    UnsupportedSchema {
        path: PathBuf,
        expected: &'static str,
        found: String,
    },
    #[error("invalid persistence record field `{field}`: {reason}")]
    InvalidRecord {
        field: &'static str,
        reason: &'static str,
    },
    #[error("idempotency key is already bound to a different request")]
    IdempotencyConflict { existing_task_id: Uuid },
    #[error("Plan path must remain relative to the configured plans directory")]
    PlanPathEscape,
    #[error("Plan is not indexed: {plan_id}")]
    PlanNotIndexed { plan_id: Uuid },
    #[error("Plan file not found: {path}")]
    PlanFileNotFound { path: PathBuf },
    #[error("local persistence lock is unavailable")]
    LockUnavailable,
}

#[derive(Debug)]
pub struct PlanIndex {
    layout: AppDataLayout,
    write_gate: Mutex<()>,
}

impl PlanIndex {
    pub fn open(data_dir: impl Into<PathBuf>) -> Result<Self, PersistenceError> {
        let data_dir = data_dir.into();
        Self::open_with_plans_dir(data_dir.clone(), data_dir.join("plans"))
    }

    pub fn open_with_plans_dir(
        data_dir: impl Into<PathBuf>,
        plans_dir: impl Into<PathBuf>,
    ) -> Result<Self, PersistenceError> {
        let data_dir = data_dir.into();
        let mut layout = AppDataLayout::new(data_dir.clone(), data_dir.join("cache"));
        layout.plans_dir = plans_dir.into();
        fs::create_dir_all(&layout.plans_dir).map_err(|source| PersistenceError::Io {
            path: layout.plans_dir.clone(),
            source,
        })?;
        fs::create_dir_all(&layout.state_dir).map_err(|source| PersistenceError::Io {
            path: layout.state_dir.clone(),
            source,
        })?;
        initialize_index::<PlanIndexEntry>(&layout.plan_index_file, PLAN_INDEX_SCHEMA)?;
        Ok(Self {
            layout,
            write_gate: Mutex::new(()),
        })
    }

    pub fn register(
        &self,
        plan_id: Uuid,
        path: impl AsRef<Path>,
        digest: impl Into<String>,
    ) -> Result<PlanIndexEntry, PersistenceError> {
        let path = path.as_ref();
        let relative_path = if path.is_absolute() {
            path.strip_prefix(&self.layout.plans_dir)
                .map_err(|_| PersistenceError::PlanPathEscape)?
                .to_path_buf()
        } else {
            path.to_path_buf()
        };
        let relative_path = relative_path
            .to_str()
            .ok_or(PersistenceError::PlanPathEscape)?
            .to_owned();
        validate_relative_plan_path(&relative_path)?;

        let now = Utc::now();
        let mut entry = PlanIndexEntry {
            plan_id,
            source_task_id: None,
            relative_path,
            content_digest: digest.into(),
            status: PlanStatus::Planned,
            revision: 0,
            created_at: now,
            updated_at: now,
        };
        entry.validate()?;

        let _guard = self
            .write_gate
            .lock()
            .map_err(|_| PersistenceError::LockUnavailable)?;
        update_index(
            &self.layout.plan_index_file,
            PLAN_INDEX_SCHEMA,
            |entries: &mut Vec<PlanIndexEntry>| {
                if let Some(existing) = entries
                    .iter_mut()
                    .find(|candidate| candidate.plan_id == plan_id)
                {
                    entry.revision = existing.revision.saturating_add(1);
                    entry.created_at = existing.created_at;
                    entry.updated_at = Utc::now();
                    *existing = entry.clone();
                } else {
                    entry.revision = 1;
                    entries.push(entry.clone());
                }
                Ok(entry.clone())
            },
        )
    }

    pub fn resolve(&self, id_or_path: impl AsRef<Path>) -> Result<PathBuf, PersistenceError> {
        let input = id_or_path.as_ref();
        if let Some(raw) = input.to_str()
            && let Ok(plan_id) = Uuid::parse_str(raw)
        {
            let index: IndexFile<PlanIndexEntry> =
                read_index(&self.layout.plan_index_file, PLAN_INDEX_SCHEMA)?;
            let entry = index
                .entries
                .into_iter()
                .find(|entry| entry.plan_id == plan_id)
                .ok_or(PersistenceError::PlanNotIndexed { plan_id })?;
            let path = self.layout.plan_path(&entry.relative_path)?;
            if !path.is_file() {
                return Err(PersistenceError::PlanFileNotFound { path });
            }
            return Ok(path);
        }

        if input.is_file() {
            return Ok(input.to_path_buf());
        }
        Err(PersistenceError::PlanFileNotFound {
            path: input.to_path_buf(),
        })
    }

    pub fn plans_dir(&self) -> &Path {
        &self.layout.plans_dir
    }
}

#[derive(Debug)]
pub struct LocalStateStore {
    layout: AppDataLayout,
    write_gate: Mutex<()>,
}

impl LocalStateStore {
    pub fn open(layout: AppDataLayout) -> Result<Self, PersistenceError> {
        layout.ensure_exists()?;
        initialize_index::<TaskSummary>(&layout.task_index_file, TASK_INDEX_SCHEMA)?;
        initialize_index::<IdempotencyRecord>(
            &layout.idempotency_index_file,
            IDEMPOTENCY_INDEX_SCHEMA,
        )?;
        initialize_index::<PlanIndexEntry>(&layout.plan_index_file, PLAN_INDEX_SCHEMA)?;
        Ok(Self {
            layout,
            write_gate: Mutex::new(()),
        })
    }

    pub fn layout(&self) -> &AppDataLayout {
        &self.layout
    }

    pub fn capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::local_json_indexes()
    }

    pub fn upsert_task(&self, mut task: TaskSummary) -> Result<TaskSummary, PersistenceError> {
        task.validate()?;
        let _guard = self
            .write_gate
            .lock()
            .map_err(|_| PersistenceError::LockUnavailable)?;
        update_index(
            &self.layout.task_index_file,
            TASK_INDEX_SCHEMA,
            |entries: &mut Vec<TaskSummary>| {
                if let Some(existing) = entries.iter_mut().find(|entry| entry.id == task.id) {
                    task.revision = existing.revision.saturating_add(1);
                    task.created_at = existing.created_at;
                    task.updated_at = Utc::now();
                    *existing = task.clone();
                } else {
                    task.revision = 1;
                    task.updated_at = Utc::now();
                    entries.push(task.clone());
                }
                Ok(task.clone())
            },
        )
    }

    pub fn task(&self, task_id: Uuid) -> Result<Option<TaskSummary>, PersistenceError> {
        let index: IndexFile<TaskSummary> =
            read_index(&self.layout.task_index_file, TASK_INDEX_SCHEMA)?;
        Ok(index.entries.into_iter().find(|entry| entry.id == task_id))
    }

    pub fn tasks(&self) -> Result<Vec<TaskSummary>, PersistenceError> {
        let mut entries =
            read_index::<TaskSummary>(&self.layout.task_index_file, TASK_INDEX_SCHEMA)?.entries;
        entries.sort_by_key(|entry| entry.created_at);
        Ok(entries)
    }

    pub fn reserve_idempotency(
        &self,
        scope: &str,
        key: &str,
        request_digest: &str,
        task_id: Uuid,
    ) -> Result<IdempotencyReservation, PersistenceError> {
        if scope.trim().is_empty() {
            return Err(PersistenceError::InvalidRecord {
                field: "scope",
                reason: "scope cannot be empty",
            });
        }
        if key.is_empty() {
            return Err(PersistenceError::InvalidRecord {
                field: "idempotency_key",
                reason: "key cannot be empty",
            });
        }
        validate_sha256(request_digest, "request_digest")?;
        let key_digest = sha256_hex(key.as_bytes());

        let _guard = self
            .write_gate
            .lock()
            .map_err(|_| PersistenceError::LockUnavailable)?;
        update_index(
            &self.layout.idempotency_index_file,
            IDEMPOTENCY_INDEX_SCHEMA,
            |entries: &mut Vec<IdempotencyRecord>| {
                if let Some(existing) = entries
                    .iter()
                    .find(|entry| entry.scope == scope && entry.key_digest == key_digest)
                {
                    if existing.request_digest == request_digest {
                        return Ok(IdempotencyReservation::Existing {
                            task_id: existing.task_id,
                        });
                    }
                    return Err(PersistenceError::IdempotencyConflict {
                        existing_task_id: existing.task_id,
                    });
                }

                entries.push(IdempotencyRecord {
                    scope: scope.to_owned(),
                    key_digest,
                    request_digest: request_digest.to_owned(),
                    task_id,
                    created_at: Utc::now(),
                });
                Ok(IdempotencyReservation::Created { task_id })
            },
        )
    }

    pub fn lookup_idempotency(
        &self,
        scope: &str,
        key: &str,
    ) -> Result<Option<IdempotencyRecord>, PersistenceError> {
        let key_digest = sha256_hex(key.as_bytes());
        let index: IndexFile<IdempotencyRecord> = read_index(
            &self.layout.idempotency_index_file,
            IDEMPOTENCY_INDEX_SCHEMA,
        )?;
        Ok(index
            .entries
            .into_iter()
            .find(|entry| entry.scope == scope && entry.key_digest == key_digest))
    }

    pub fn write_plan<T: Serialize>(
        &self,
        plan_id: Uuid,
        plan: &T,
    ) -> Result<PathBuf, PersistenceError> {
        let relative_path = format!("{plan_id}.json");
        let path = self.layout.plan_path(&relative_path)?;
        let mut bytes =
            serde_json::to_vec_pretty(plan).map_err(|_| PersistenceError::InvalidRecord {
                field: "plan",
                reason: "Plan could not be serialized as JSON",
            })?;
        bytes.push(b'\n');
        atomic_write(&path, &bytes)?;
        Ok(path)
    }

    pub fn read_plan<T: DeserializeOwned>(&self, plan_id: Uuid) -> Result<T, PersistenceError> {
        let lookup = self
            .lookup_plan(plan_id)?
            .ok_or(PersistenceError::PlanNotIndexed { plan_id })?;
        read_json(&lookup.absolute_path)
    }

    pub fn upsert_plan(
        &self,
        mut entry: PlanIndexEntry,
    ) -> Result<PlanIndexEntry, PersistenceError> {
        entry.validate()?;
        self.layout.plan_path(&entry.relative_path)?;
        let _guard = self
            .write_gate
            .lock()
            .map_err(|_| PersistenceError::LockUnavailable)?;
        update_index(
            &self.layout.plan_index_file,
            PLAN_INDEX_SCHEMA,
            |entries: &mut Vec<PlanIndexEntry>| {
                if let Some(existing) = entries
                    .iter_mut()
                    .find(|candidate| candidate.plan_id == entry.plan_id)
                {
                    entry.revision = existing.revision.saturating_add(1);
                    entry.created_at = existing.created_at;
                    entry.updated_at = Utc::now();
                    *existing = entry.clone();
                } else {
                    entry.revision = 1;
                    entry.updated_at = Utc::now();
                    entries.push(entry.clone());
                }
                Ok(entry.clone())
            },
        )
    }

    pub fn lookup_plan(&self, plan_id: Uuid) -> Result<Option<PlanLookup>, PersistenceError> {
        let index: IndexFile<PlanIndexEntry> =
            read_index(&self.layout.plan_index_file, PLAN_INDEX_SCHEMA)?;
        let Some(entry) = index
            .entries
            .into_iter()
            .find(|entry| entry.plan_id == plan_id)
        else {
            return Ok(None);
        };
        let absolute_path = self.layout.plan_path(&entry.relative_path)?;
        let file_exists = absolute_path.is_file();
        Ok(Some(PlanLookup {
            entry,
            absolute_path,
            file_exists,
        }))
    }

    pub fn plans(&self) -> Result<Vec<PlanLookup>, PersistenceError> {
        let mut entries =
            read_index::<PlanIndexEntry>(&self.layout.plan_index_file, PLAN_INDEX_SCHEMA)?.entries;
        entries.sort_by_key(|entry| entry.created_at);
        entries
            .into_iter()
            .map(|entry| {
                let absolute_path = self.layout.plan_path(&entry.relative_path)?;
                let file_exists = absolute_path.is_file();
                Ok(PlanLookup {
                    entry,
                    absolute_path,
                    file_exists,
                })
            })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskType {
    Scan,
    Search,
    Organize,
    Rename,
    Inspect,
    Apply,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Draft,
    Planned,
    Confirmed,
    Running,
    Paused,
    Succeeded,
    Partial,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct TaskProgress {
    pub total: u64,
    pub completed: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub blocked: u64,
    pub cancelled: u64,
    pub unknown: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskSummary {
    pub id: Uuid,
    pub task_type: TaskType,
    pub status: TaskStatus,
    pub revision: u64,
    pub plan_id: Option<Uuid>,
    pub progress: TaskProgress,
    pub error_code: Option<String>,
    pub error_summary: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub paused_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl TaskSummary {
    pub fn new(id: Uuid, task_type: TaskType, status: TaskStatus) -> Self {
        let now = Utc::now();
        Self {
            id,
            task_type,
            status,
            revision: 0,
            plan_id: None,
            progress: TaskProgress::default(),
            error_code: None,
            error_summary: None,
            created_at: now,
            updated_at: now,
            started_at: None,
            paused_at: None,
            finished_at: None,
        }
    }

    fn validate(&self) -> Result<(), PersistenceError> {
        if self.progress.completed > self.progress.total {
            return Err(PersistenceError::InvalidRecord {
                field: "progress.completed",
                reason: "completed cannot exceed total",
            });
        }
        let outcomes = self
            .progress
            .succeeded
            .saturating_add(self.progress.failed)
            .saturating_add(self.progress.blocked)
            .saturating_add(self.progress.cancelled)
            .saturating_add(self.progress.unknown);
        if outcomes > self.progress.completed {
            return Err(PersistenceError::InvalidRecord {
                field: "progress",
                reason: "outcome counts cannot exceed completed",
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IdempotencyRecord {
    pub scope: String,
    pub key_digest: String,
    pub request_digest: String,
    pub task_id: Uuid,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotencyReservation {
    Created { task_id: Uuid },
    Existing { task_id: Uuid },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Draft,
    Planned,
    Confirmed,
    Running,
    Succeeded,
    Partial,
    Failed,
    Cancelled,
    Unknown,
    Expired,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanIndexEntry {
    pub plan_id: Uuid,
    pub source_task_id: Option<Uuid>,
    pub relative_path: String,
    pub content_digest: String,
    pub status: PlanStatus,
    pub revision: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl PlanIndexEntry {
    pub fn new(
        plan_id: Uuid,
        source_task_id: Uuid,
        content_digest: impl Into<String>,
        status: PlanStatus,
    ) -> Self {
        let now = Utc::now();
        Self {
            plan_id,
            source_task_id: Some(source_task_id),
            relative_path: format!("{plan_id}.json"),
            content_digest: content_digest.into(),
            status,
            revision: 0,
            created_at: now,
            updated_at: now,
        }
    }

    fn validate(&self) -> Result<(), PersistenceError> {
        validate_sha256(&self.content_digest, "content_digest")?;
        validate_relative_plan_path(&self.relative_path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanLookup {
    pub entry: PlanIndexEntry,
    pub absolute_path: PathBuf,
    pub file_exists: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct IndexFile<T> {
    schema_version: String,
    revision: u64,
    entries: Vec<T>,
}

impl<T> IndexFile<T> {
    fn empty(schema_version: &'static str) -> Self {
        Self {
            schema_version: schema_version.into(),
            revision: 0,
            entries: Vec::new(),
        }
    }
}

fn initialize_index<T: Serialize>(
    path: &Path,
    schema: &'static str,
) -> Result<(), PersistenceError> {
    if path.exists() {
        return Ok(());
    }
    let index = IndexFile::<T>::empty(schema);
    atomic_write_json(path, &index)
}

fn update_index<T, R>(
    path: &Path,
    schema: &'static str,
    mutate: impl FnOnce(&mut Vec<T>) -> Result<R, PersistenceError>,
) -> Result<R, PersistenceError>
where
    T: Serialize + DeserializeOwned,
{
    let mut index: IndexFile<T> = read_index(path, schema)?;
    let result = mutate(&mut index.entries)?;
    index.revision = index.revision.saturating_add(1);
    atomic_write_json(path, &index)?;
    Ok(result)
}

fn read_index<T: DeserializeOwned>(
    path: &Path,
    schema: &'static str,
) -> Result<IndexFile<T>, PersistenceError> {
    let index: IndexFile<T> = read_json(path)?;
    if index.schema_version != schema {
        return Err(PersistenceError::UnsupportedSchema {
            path: path.to_path_buf(),
            expected: schema,
            found: index.schema_version,
        });
    }
    Ok(index)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, PersistenceError> {
    let bytes = fs::read(path).map_err(|source| PersistenceError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_slice(&bytes).map_err(|error| PersistenceError::InvalidJson {
        path: path.to_path_buf(),
        line: error.line(),
        column: error.column(),
    })
}

pub fn atomic_write_json<T: Serialize>(
    path: impl AsRef<Path>,
    value: &T,
) -> Result<(), PersistenceError> {
    let path = path.as_ref();
    let mut bytes =
        serde_json::to_vec_pretty(value).map_err(|_| PersistenceError::InvalidRecord {
            field: "index",
            reason: "index could not be serialized as JSON",
        })?;
    bytes.push(b'\n');
    atomic_write(path, &bytes)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), PersistenceError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| PersistenceError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state.json");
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
    result.map_err(|source| PersistenceError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn validate_relative_plan_path(path: &str) -> Result<(), PersistenceError> {
    if path.is_empty() {
        return Err(PersistenceError::PlanPathEscape);
    }
    let path = Path::new(path);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(PersistenceError::PlanPathEscape);
    }
    Ok(())
}

fn validate_sha256(value: &str, field: &'static str) -> Result<(), PersistenceError> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(PersistenceError::InvalidRecord {
            field,
            reason: "expected a 64-character hexadecimal SHA-256 digest",
        });
    }
    Ok(())
}

fn sha256_hex(value: &[u8]) -> String {
    hex::encode(Sha256::digest(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    fn store() -> (tempfile::TempDir, LocalStateStore) {
        let temp = tempdir().unwrap();
        let layout = AppDataLayout::new(temp.path().join("data"), temp.path().join("cache"));
        let store = LocalStateStore::open(layout).unwrap();
        (temp, store)
    }

    #[test]
    fn open_creates_layout_and_versioned_indexes() {
        let (_temp, store) = store();
        let layout = store.layout();

        for directory in [
            &layout.data_dir,
            &layout.plans_dir,
            &layout.logs_dir,
            &layout.cache_dir,
            &layout.temp_dir,
            &layout.state_dir,
        ] {
            assert!(directory.is_dir(), "missing {}", directory.display());
        }
        let task_index: serde_json::Value =
            serde_json::from_slice(&fs::read(&layout.task_index_file).unwrap()).unwrap();
        assert_eq!(task_index["schema_version"], TASK_INDEX_SCHEMA);
        assert_eq!(task_index["revision"], 0);
    }

    #[test]
    fn capabilities_do_not_claim_sqlite_or_req_data_001() {
        let capabilities = PersistenceCapabilities::local_json_indexes();
        assert_eq!(
            capabilities.sqlite.availability,
            CapabilityAvailability::Unavailable
        );
        assert_eq!(
            capabilities.wal.availability,
            CapabilityAvailability::Unavailable
        );
        assert!(!capabilities.satisfies_req_data_001);
        assert_eq!(capabilities.backend, "json_file_indexes");
    }

    #[test]
    fn task_upsert_persists_typed_summary_and_revision() {
        let (_temp, store) = store();
        let task_id = Uuid::now_v7();
        let mut task = TaskSummary::new(task_id, TaskType::Scan, TaskStatus::Running);
        task.progress.total = 4;

        let created = store.upsert_task(task).unwrap();
        assert_eq!(created.revision, 1);
        let mut updated = created;
        updated.status = TaskStatus::Succeeded;
        updated.progress.completed = 4;
        updated.progress.succeeded = 4;
        let updated = store.upsert_task(updated).unwrap();

        assert_eq!(updated.revision, 2);
        assert_eq!(store.task(task_id).unwrap().unwrap(), updated);
        assert_eq!(store.tasks().unwrap().len(), 1);
    }

    #[test]
    fn idempotency_reuses_same_request_and_rejects_changed_request() {
        let (_temp, store) = store();
        let task_id = Uuid::now_v7();
        let request_a = sha256_hex(b"request-a");
        let request_b = sha256_hex(b"request-b");

        assert_eq!(
            store
                .reserve_idempotency("apply:plan-1", "private-key", &request_a, task_id)
                .unwrap(),
            IdempotencyReservation::Created { task_id }
        );
        assert_eq!(
            store
                .reserve_idempotency("apply:plan-1", "private-key", &request_a, Uuid::now_v7())
                .unwrap(),
            IdempotencyReservation::Existing { task_id }
        );
        assert!(matches!(
            store.reserve_idempotency(
                "apply:plan-1",
                "private-key",
                &request_b,
                Uuid::now_v7()
            ),
            Err(PersistenceError::IdempotencyConflict {
                existing_task_id
            }) if existing_task_id == task_id
        ));

        let persisted = fs::read_to_string(&store.layout().idempotency_index_file).unwrap();
        assert!(!persisted.contains("private-key"));
        assert!(persisted.contains(&sha256_hex(b"private-key")));
    }

    #[test]
    fn plan_json_is_the_file_truth_and_index_only_locates_it() {
        let (_temp, store) = store();
        let plan_id = Uuid::now_v7();
        let source_task_id = Uuid::now_v7();
        let digest = sha256_hex(b"plan-content");
        let plan = json!({
            "schema_version": "vidman.plan/v1",
            "id": plan_id,
            "operations": [{"id": "op-1", "status": "pending"}]
        });

        let path = store.write_plan(plan_id, &plan).unwrap();
        store
            .upsert_plan(PlanIndexEntry::new(
                plan_id,
                source_task_id,
                digest.clone(),
                PlanStatus::Planned,
            ))
            .unwrap();

        let lookup = store.lookup_plan(plan_id).unwrap().unwrap();
        assert_eq!(lookup.absolute_path, path);
        assert!(lookup.file_exists);
        assert_eq!(lookup.entry.content_digest, digest);
        let loaded: serde_json::Value = store.read_plan(plan_id).unwrap();
        assert_eq!(loaded["operations"][0]["id"], "op-1");

        let index_text = fs::read_to_string(&store.layout().plan_index_file).unwrap();
        assert!(!index_text.contains("operations"));
        assert!(!index_text.contains("op-1"));
    }

    #[test]
    fn plan_index_rejects_paths_outside_plans_directory() {
        let (_temp, store) = store();
        let mut entry = PlanIndexEntry::new(
            Uuid::now_v7(),
            Uuid::now_v7(),
            sha256_hex(b"plan"),
            PlanStatus::Planned,
        );
        entry.relative_path = "../escape.json".into();

        assert!(matches!(
            store.upsert_plan(entry),
            Err(PersistenceError::PlanPathEscape)
        ));
    }

    #[test]
    fn atomic_writes_leave_no_temporary_files() {
        let (_temp, store) = store();
        store
            .upsert_task(TaskSummary::new(
                Uuid::now_v7(),
                TaskType::Inspect,
                TaskStatus::Draft,
            ))
            .unwrap();

        let leftovers = fs::read_dir(&store.layout().state_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn malformed_index_is_reported_and_not_replaced() {
        let (_temp, store) = store();
        let path = store.layout().task_index_file.clone();
        fs::write(&path, b"{not-json").unwrap();

        assert!(matches!(
            store.tasks(),
            Err(PersistenceError::InvalidJson { .. })
        ));
        assert_eq!(fs::read(&path).unwrap(), b"{not-json");
    }

    #[test]
    fn public_atomic_json_and_plan_index_facade_support_cli_lookup() {
        let temp = tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let plans_dir = temp.path().join("configured-plans");
        let index = PlanIndex::open_with_plans_dir(&data_dir, &plans_dir).unwrap();
        let plan_id = Uuid::now_v7();
        let plan_path = index.plans_dir().join(format!("{plan_id}.json"));
        atomic_write_json(
            &plan_path,
            &json!({"schema_version": "vidman.plan/v1", "id": plan_id}),
        )
        .unwrap();
        let digest = sha256_hex(b"plan");

        let entry = index.register(plan_id, &plan_path, digest).unwrap();

        assert_eq!(entry.revision, 1);
        assert_eq!(index.plans_dir(), plans_dir);
        assert_eq!(index.resolve(plan_id.to_string()).unwrap(), plan_path);
        assert_eq!(index.resolve(&plan_path).unwrap(), plan_path);
    }
}
