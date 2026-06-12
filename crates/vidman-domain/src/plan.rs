use crate::{BackendPath, ErrorCode, MediaKind, ObjectSnapshot, VidmanError};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

pub const PLAN_SCHEMA_VERSION: &str = "vidman.plan/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkGroupStatus {
    Confirmed,
    Skipped,
    Deferred,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkGroup {
    pub id: Uuid,
    pub revision: u64,
    pub kind: MediaKind,
    pub status: WorkGroupStatus,
    pub display_title: String,
    pub metadata_id: Option<String>,
    pub member_asset_ids: Vec<String>,
    pub operation_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationType {
    Mkdir,
    Move,
    Copy,
    MoveToTrash,
    DeletePermanently,
    DownloadArtwork,
    WriteSidecar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Blocked,
    Cancelled,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectRef {
    pub backend_id: String,
    pub path: BackendPath,
    pub snapshot: Option<ObjectSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReverseOperation {
    #[serde(rename = "type")]
    pub operation_type: OperationType,
    pub source_path: Option<BackendPath>,
    pub target_path: Option<BackendPath>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationResult {
    pub source_path: Option<BackendPath>,
    pub target_path: Option<BackendPath>,
    pub target_snapshot: Option<ObjectSnapshot>,
    pub backend_request_id: Option<String>,
    pub atomic: bool,
    pub precondition_guarantee: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Operation {
    pub id: Uuid,
    pub work_group_id: Uuid,
    #[serde(rename = "type")]
    pub operation_type: OperationType,
    pub status: OperationStatus,
    pub source: Option<ObjectRef>,
    pub target: Option<ObjectRef>,
    pub depends_on: Vec<Uuid>,
    pub precondition: Value,
    pub parameters: Value,
    pub reverse: Option<ReverseOperation>,
    pub attempts: u32,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub result: Option<OperationResult>,
    pub error: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Confirmation {
    pub confirmed_at: DateTime<Utc>,
    pub plan_digest: String,
    pub warning_digest: String,
    pub confirmed_revision: u64,
    pub token_id: String,
    pub token_expires_at: DateTime<Utc>,
    pub consumed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExecutionSummary {
    pub succeeded: u64,
    pub failed: u64,
    pub blocked: u64,
    pub cancelled: u64,
    pub unknown: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub schema_version: String,
    pub id: Uuid,
    pub status: PlanStatus,
    pub revision: u64,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub backend_id: String,
    pub root_path: BackendPath,
    pub source_task_id: Uuid,
    pub config_snapshot_digest: String,
    pub content_digest: String,
    pub warning_digest: String,
    pub metadata_summary: Value,
    pub naming_summary: Value,
    pub work_groups: Vec<WorkGroup>,
    pub operations: Vec<Operation>,
    pub warnings: Vec<Value>,
    pub blocking_errors: Vec<Value>,
    pub conflicts: Vec<Value>,
    pub confirmation: Option<Confirmation>,
    pub execution: ExecutionSummary,
}

#[derive(Debug, Clone)]
pub struct PlanContent {
    pub metadata_summary: Value,
    pub naming_summary: Value,
    pub work_groups: Vec<WorkGroup>,
    pub operations: Vec<Operation>,
    pub warnings: Vec<Value>,
    pub conflicts: Vec<Value>,
}

impl Plan {
    pub fn new(
        backend_id: impl Into<String>,
        root_path: BackendPath,
        source_task_id: Uuid,
        content: PlanContent,
    ) -> Self {
        let now = Utc::now();
        let mut plan = Self {
            schema_version: PLAN_SCHEMA_VERSION.into(),
            id: Uuid::now_v7(),
            status: PlanStatus::Planned,
            revision: 1,
            created_at: now,
            expires_at: now + Duration::hours(24),
            backend_id: backend_id.into(),
            root_path,
            source_task_id,
            config_snapshot_digest: sha256_hex(b"default-config"),
            content_digest: String::new(),
            warning_digest: String::new(),
            metadata_summary: content.metadata_summary,
            naming_summary: content.naming_summary,
            work_groups: content.work_groups,
            operations: content.operations,
            warnings: content.warnings,
            blocking_errors: Vec::new(),
            conflicts: content.conflicts,
            confirmation: None,
            execution: ExecutionSummary::default(),
        };
        plan.refresh_digests();
        plan
    }

    pub fn refresh_digests(&mut self) {
        self.warning_digest = warning_digest(&self.warnings);
        self.content_digest = self.calculate_content_digest();
        self.confirmation = None;
        if self.status == PlanStatus::Confirmed {
            self.status = PlanStatus::Planned;
        }
    }

    pub fn calculate_content_digest(&self) -> String {
        let operations: Vec<Value> = self
            .operations
            .iter()
            .map(|operation| {
                json!({
                    "id": operation.id,
                    "work_group_id": operation.work_group_id,
                    "type": operation.operation_type,
                    "source": operation.source,
                    "target": operation.target,
                    "depends_on": operation.depends_on,
                    "precondition": operation.precondition,
                    "parameters": operation.parameters,
                    "reverse": operation.reverse,
                })
            })
            .collect();
        let view = json!({
            "schema_version": self.schema_version,
            "id": self.id,
            "revision": self.revision,
            "created_at": self.created_at,
            "expires_at": self.expires_at,
            "backend_id": self.backend_id,
            "root_path": self.root_path,
            "source_task_id": self.source_task_id,
            "config_snapshot_digest": self.config_snapshot_digest,
            "metadata_summary": self.metadata_summary,
            "naming_summary": self.naming_summary,
            "work_groups": self.work_groups,
            "operations": operations,
            "warnings": self.warnings,
            "blocking_errors": self.blocking_errors,
            "conflicts": self.conflicts,
        });
        sha256_hex(&serde_json::to_vec(&view).expect("JSON serialization cannot fail"))
    }

    pub fn validate(&self, now: DateTime<Utc>) -> Result<(), VidmanError> {
        if self.schema_version != PLAN_SCHEMA_VERSION {
            return Err(VidmanError::new(
                ErrorCode::PlanInvalid,
                "unsupported Plan schema_version",
            ));
        }
        if now > self.expires_at {
            return Err(VidmanError::new(ErrorCode::PlanExpired, "Plan has expired"));
        }
        if self.content_digest != self.calculate_content_digest()
            || self.warning_digest != warning_digest(&self.warnings)
        {
            return Err(VidmanError::new(
                ErrorCode::PlanDigestMismatch,
                "Plan content or warning digest does not match",
            ));
        }
        if self.work_groups.is_empty() {
            return Err(VidmanError::new(
                ErrorCode::PlanInvalid,
                "Plan must contain at least one WorkGroup",
            ));
        }
        if !self.blocking_errors.is_empty() {
            return Err(VidmanError::new(
                ErrorCode::PlanInvalid,
                "Plan contains blocking errors",
            ));
        }
        if !self.conflicts.is_empty() {
            return Err(VidmanError::new(
                ErrorCode::Conflict,
                "Plan contains unresolved conflicts",
            ));
        }

        let groups: HashMap<Uuid, &WorkGroup> = self
            .work_groups
            .iter()
            .map(|group| (group.id, group))
            .collect();
        let operations: HashMap<Uuid, &Operation> =
            self.operations.iter().map(|op| (op.id, op)).collect();
        if operations.len() != self.operations.len() {
            return Err(VidmanError::new(
                ErrorCode::PlanInvalid,
                "duplicate operation ID",
            ));
        }

        for operation in &self.operations {
            if !groups.contains_key(&operation.work_group_id) {
                return Err(VidmanError::new(
                    ErrorCode::PlanInvalid,
                    "operation references an unknown WorkGroup",
                ));
            }
            for object in [operation.source.as_ref(), operation.target.as_ref()]
                .into_iter()
                .flatten()
            {
                if object.backend_id != self.backend_id {
                    return Err(VidmanError::new(
                        ErrorCode::CrossBackendMoveUnsupported,
                        "operation references a different backend",
                    ));
                }
                if !object.path.starts_with(&self.root_path) {
                    return Err(VidmanError::new(
                        ErrorCode::PathEscape,
                        "operation path is outside the Plan root",
                    ));
                }
            }
            for dependency in &operation.depends_on {
                let dependency = operations.get(dependency).ok_or_else(|| {
                    VidmanError::new(
                        ErrorCode::PlanInvalid,
                        "operation dependency does not exist",
                    )
                })?;
                if dependency.work_group_id != operation.work_group_id {
                    return Err(VidmanError::new(
                        ErrorCode::PlanInvalid,
                        "cross-WorkGroup dependencies are not allowed",
                    ));
                }
            }
        }
        validate_acyclic(&self.operations)?;

        for group in &self.work_groups {
            let declared: BTreeSet<_> = group.operation_ids.iter().copied().collect();
            let actual: BTreeSet<_> = self
                .operations
                .iter()
                .filter(|operation| operation.work_group_id == group.id)
                .map(|operation| operation.id)
                .collect();
            if declared != actual {
                return Err(VidmanError::new(
                    ErrorCode::PlanInvalid,
                    "WorkGroup operation_ids do not match operations",
                ));
            }
        }
        Ok(())
    }

    pub fn confirm(&mut self, now: DateTime<Utc>) -> Result<String, VidmanError> {
        self.validate(now)?;
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        self.confirmation = Some(Confirmation {
            confirmed_at: now,
            plan_digest: self.content_digest.clone(),
            warning_digest: self.warning_digest.clone(),
            confirmed_revision: self.revision,
            token_id: sha256_hex(token.as_bytes()),
            token_expires_at: now + Duration::minutes(10),
            consumed_at: None,
        });
        self.status = PlanStatus::Confirmed;
        Ok(token)
    }

    pub fn validate_confirmation(
        &self,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<(), VidmanError> {
        self.validate(now)?;
        let confirmation = self.confirmation.as_ref().ok_or_else(|| {
            VidmanError::new(ErrorCode::PlanNotConfirmed, "Plan is not confirmed")
        })?;
        if confirmation.consumed_at.is_some() {
            return Err(VidmanError::new(
                ErrorCode::ConfirmationConsumed,
                "confirmation token has already been consumed",
            ));
        }
        if now > confirmation.token_expires_at {
            return Err(VidmanError::new(
                ErrorCode::ConfirmationExpired,
                "confirmation token has expired",
            ));
        }
        if confirmation.plan_digest != self.content_digest
            || confirmation.warning_digest != self.warning_digest
            || confirmation.confirmed_revision != self.revision
            || confirmation.token_id != sha256_hex(token.as_bytes())
        {
            return Err(VidmanError::new(
                ErrorCode::PlanDigestMismatch,
                "confirmation is not bound to this Plan revision",
            ));
        }
        Ok(())
    }

    pub fn consume_confirmation(&mut self, now: DateTime<Utc>) {
        if let Some(confirmation) = &mut self.confirmation {
            confirmation.consumed_at = Some(now);
        }
    }

    pub fn update_execution_summary(&mut self) {
        self.execution = ExecutionSummary::default();
        for operation in &self.operations {
            match operation.status {
                OperationStatus::Succeeded => self.execution.succeeded += 1,
                OperationStatus::Failed => self.execution.failed += 1,
                OperationStatus::Blocked => self.execution.blocked += 1,
                OperationStatus::Cancelled => self.execution.cancelled += 1,
                OperationStatus::Unknown => self.execution.unknown += 1,
                OperationStatus::Pending | OperationStatus::Running => {}
            }
        }
        self.status = if self.execution.unknown > 0 {
            PlanStatus::Unknown
        } else if self.execution.failed > 0 || self.execution.blocked > 0 {
            if self.execution.succeeded > 0 {
                PlanStatus::Partial
            } else {
                PlanStatus::Failed
            }
        } else if self.execution.cancelled > 0 {
            PlanStatus::Cancelled
        } else if self
            .operations
            .iter()
            .all(|operation| operation.status == OperationStatus::Succeeded)
        {
            PlanStatus::Succeeded
        } else {
            PlanStatus::Running
        };
    }
}

fn validate_acyclic(operations: &[Operation]) -> Result<(), VidmanError> {
    let dependencies: HashMap<Uuid, &[Uuid]> = operations
        .iter()
        .map(|operation| (operation.id, operation.depends_on.as_slice()))
        .collect();
    let mut visiting = HashSet::new();
    let mut visited = HashSet::new();

    fn visit(
        node: Uuid,
        dependencies: &HashMap<Uuid, &[Uuid]>,
        visiting: &mut HashSet<Uuid>,
        visited: &mut HashSet<Uuid>,
    ) -> bool {
        if visited.contains(&node) {
            return true;
        }
        if !visiting.insert(node) {
            return false;
        }
        for dependency in dependencies.get(&node).copied().unwrap_or_default() {
            if !visit(*dependency, dependencies, visiting, visited) {
                return false;
            }
        }
        visiting.remove(&node);
        visited.insert(node);
        true
    }

    for operation in operations {
        if !visit(operation.id, &dependencies, &mut visiting, &mut visited) {
            return Err(VidmanError::new(
                ErrorCode::PlanInvalid,
                "operation dependency graph contains a cycle",
            ));
        }
    }
    Ok(())
}

fn warning_digest(warnings: &[Value]) -> String {
    let mut stable = BTreeMap::new();
    for (index, warning) in warnings.iter().enumerate() {
        let key = warning
            .get("key")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("{index:08}"));
        stable.insert(key, warning);
    }
    sha256_hex(&serde_json::to_vec(&stable).expect("JSON serialization cannot fail"))
}

fn sha256_hex(input: &[u8]) -> String {
    hex::encode(Sha256::digest(input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ObjectType;

    fn sample_plan() -> Plan {
        let group_id = Uuid::now_v7();
        let operation_id = Uuid::now_v7();
        let operation = Operation {
            id: operation_id,
            work_group_id: group_id,
            operation_type: OperationType::Move,
            status: OperationStatus::Pending,
            source: Some(ObjectRef {
                backend_id: "local-main".into(),
                path: BackendPath::new("Incoming/raw.mkv").unwrap(),
                snapshot: Some(ObjectSnapshot {
                    object_type: ObjectType::File,
                    size: 1,
                    modified_at: Some(Utc::now()),
                    etag: None,
                    quick_hash: None,
                    backend_revision: None,
                }),
            }),
            target: Some(ObjectRef {
                backend_id: "local-main".into(),
                path: BackendPath::new("Incoming/Movie/Movie.mkv").unwrap(),
                snapshot: None,
            }),
            depends_on: vec![],
            precondition: json!({"expected_source":"snapshot","expected_target_absent":true}),
            parameters: json!({"overwrite":false}),
            reverse: Some(ReverseOperation {
                operation_type: OperationType::Move,
                source_path: Some(BackendPath::new("Incoming/Movie/Movie.mkv").unwrap()),
                target_path: Some(BackendPath::new("Incoming/raw.mkv").unwrap()),
            }),
            attempts: 0,
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        };
        Plan::new(
            "local-main",
            BackendPath::new("Incoming").unwrap(),
            Uuid::now_v7(),
            PlanContent {
                metadata_summary: json!({"title":"Movie"}),
                naming_summary: json!({"template":"detailed"}),
                work_groups: vec![WorkGroup {
                    id: group_id,
                    revision: 1,
                    kind: MediaKind::Movie,
                    status: WorkGroupStatus::Confirmed,
                    display_title: "Movie".into(),
                    metadata_id: None,
                    member_asset_ids: vec!["asset-1".into()],
                    operation_ids: vec![operation_id],
                }],
                operations: vec![operation],
                warnings: vec![],
                conflicts: vec![],
            },
        )
    }

    #[test]
    fn confirmation_is_bound_and_one_time() {
        let mut plan = sample_plan();
        let now = Utc::now();
        let token = plan.confirm(now).unwrap();
        plan.validate_confirmation(&token, now).unwrap();
        plan.consume_confirmation(now);
        assert_eq!(
            plan.validate_confirmation(&token, now).unwrap_err().code,
            ErrorCode::ConfirmationConsumed
        );
    }

    #[test]
    fn detects_manual_plan_changes() {
        let mut plan = sample_plan();
        plan.operations[0].parameters = json!({"overwrite":true});
        assert_eq!(
            plan.validate(Utc::now()).unwrap_err().code,
            ErrorCode::PlanDigestMismatch
        );
    }
}
