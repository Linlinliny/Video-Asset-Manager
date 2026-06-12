use chrono::Utc;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use vidman_domain::{
    BackendPath, ErrorCode, MediaKind, MetadataDraft, NamingOptions, ObjectRef, ObjectType,
    Operation, OperationStatus, OperationType, Plan, PlanContent, PlanStatus, RenameRule,
    ReverseOperation, ScanResult, ScannedAsset, VidmanError, WorkGroup, WorkGroupStatus,
    apply_rename_rules, natural_cmp, parse_filename, render_target_path, sanitize_component,
};
use vidman_storage::{ListOptions, StorageBackend, WritePrecondition};

const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "avi", "mov", "m4v", "ts", "m2ts", "webm", "mpg", "mpeg", "flv", "wmv", "rmvb",
];
const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "idx", "sup"];
const ATTACHMENT_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "nfo", "txt", "md", "cue"];
const IGNORED_SOURCE_CLEANUP_FILES: &[&str] = &[".DS_Store"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyOutcome {
    pub plan_id: uuid::Uuid,
    pub status: PlanStatus,
    pub succeeded: u64,
    pub failed: u64,
    pub blocked: u64,
    pub unknown: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenameSort {
    Natural,
    Modified,
    Created,
    Size,
    Directory,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenamePlanOptions {
    pub recursive: bool,
    pub sort: RenameSort,
    pub filter: Option<String>,
}

pub async fn scan_backend(
    backend: &dyn StorageBackend,
    root_path: BackendPath,
) -> Result<ScanResult, VidmanError> {
    if !backend.capabilities().list || !backend.capabilities().stat {
        return Err(VidmanError::new(
            ErrorCode::UnsupportedCapability,
            "backend does not support scanning",
        ));
    }
    let mut assets = Vec::new();
    let mut warnings = Vec::new();
    let mut pages = backend.list(
        &root_path,
        ListOptions {
            recursive: true,
            page_size: 1000,
            continuation: None,
        },
    );
    while let Some(page) = pages.next().await {
        let page = page?;
        for entry in page.entries {
            if entry.object_type != ObjectType::File {
                continue;
            }
            let file_name = entry.path.file_name().unwrap_or_default().to_string();
            let extension = file_name
                .rsplit_once('.')
                .map(|(_, extension)| extension.to_ascii_lowercase())
                .unwrap_or_default();
            let parsed = parse_filename(&file_name);
            let media_kind = if VIDEO_EXTENSIONS.contains(&extension.as_str()) {
                if parsed.episode.is_some() {
                    MediaKind::Series
                } else {
                    MediaKind::Movie
                }
            } else {
                MediaKind::Unknown
            };
            let snapshot = entry.snapshot();
            assets.push(ScannedAsset {
                id: stable_asset_id(backend.backend_id(), &entry.path),
                path: entry.path,
                file_name,
                extension,
                snapshot,
                parsed,
                media_kind,
            });
        }
    }
    drop(pages);
    if !assets
        .iter()
        .any(|asset| VIDEO_EXTENSIONS.contains(&asset.extension.as_str()))
    {
        warnings.push("no supported video files were found".into());
    }
    Ok(ScanResult {
        schema_version: "vidman.scan/v1".into(),
        task_id: uuid::Uuid::now_v7(),
        backend_id: backend.backend_id().into(),
        root_path,
        complete: true,
        assets,
        warnings,
    })
}

pub async fn build_organize_plan(
    backend: &dyn StorageBackend,
    scan: &ScanResult,
    metadata: &MetadataDraft,
    naming: &NamingOptions,
) -> Result<Plan, VidmanError> {
    metadata
        .validate()
        .map_err(|error| VidmanError::new(ErrorCode::InvalidInput, error))?;
    if !scan.complete {
        return Err(VidmanError::new(
            ErrorCode::PlanInvalid,
            "partial scan results cannot generate a Plan",
        ));
    }
    if scan.backend_id != backend.backend_id() {
        return Err(VidmanError::new(
            ErrorCode::CrossBackendMoveUnsupported,
            "scan and target backend differ",
        ));
    }

    let group_id = uuid::Uuid::now_v7();
    let videos: Vec<&ScannedAsset> = scan
        .assets
        .iter()
        .filter(|asset| VIDEO_EXTENSIONS.contains(&asset.extension.as_str()))
        .collect();
    if videos.is_empty() {
        return Err(VidmanError::new(
            ErrorCode::NotFound,
            "no supported video files were found",
        ));
    }

    let mut operations = Vec::new();
    let mut mkdir_ids = BTreeMap::<BackendPath, uuid::Uuid>::new();
    let mut target_by_video = HashMap::<String, BackendPath>::new();
    let mut work_root: Option<BackendPath> = None;
    let output_root = scan.root_path.parent().unwrap_or_else(BackendPath::root);
    let mut warnings: Vec<Value> = scan
        .warnings
        .iter()
        .enumerate()
        .map(|(index, warning)| json!({"key":format!("scan-{index}"),"message":warning}))
        .collect();
    let mut conflicts = Vec::new();

    // DEC-003 / REQ-FLOW-008: Weak episode file inference for series/eps
    // Collect named episode numbers from files that already have parsed episodes,
    // so weak inference won't collide with them.
    let mut named_episodes: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for v in &videos {
        if let Some(ep) = v.parsed.episode {
            named_episodes.insert(ep);
        }
    }

    let mut weak_episode_map: std::collections::HashMap<String, u32> =
        std::collections::HashMap::new();
    let mut manual_mapping_required: HashSet<String> = HashSet::new();
    if matches!(
        metadata.media_type,
        crate::MediaKind::Series
            | crate::MediaKind::Anime
            | crate::MediaKind::Variety
            | crate::MediaKind::DocumentarySeries
    ) {
        let weak_items: Vec<_> = videos
            .iter()
            .filter(|v| v.parsed.episode.is_none() || v.parsed.needs_user_confirmation)
            .filter(|v| {
                vidman_domain::is_weak_episode_file(&v.file_name).is_some()
                    || v.parsed.needs_user_confirmation
            })
            .collect();
        if weak_items.len() >= 1 {
            let mut sorted = weak_items.clone();
            sorted.sort_by(|a, b| vidman_domain::natural_cmp(&a.file_name, &b.file_name));
            let inferred_season: u32 = scan
                .root_path
                .file_name()
                .and_then(|n| vidman_domain::infer_season_from_dir(n))
                .unwrap_or(1);

            // Use the numeric hint from the filename when available (e.g. "10.mp4" -> E10),
            // falling back to sequential assignment for non-numeric weak files.
            // Skip episode numbers already claimed by named (parsed) files.
            let mut next_fallback_ep = 1u32;
            let mut skipped = 0u32;
            for v in &sorted {
                let hint = vidman_domain::is_weak_episode_file(&v.file_name).unwrap_or(0);
                let requires_manual_confirmation = v.parsed.needs_user_confirmation
                    && vidman_domain::is_weak_episode_file(&v.file_name).is_none();
                if requires_manual_confirmation || v.parsed.parse_confidence < 45 {
                    manual_mapping_required.insert(v.id.clone());
                }
                if hint > 0 && !named_episodes.contains(&hint) {
                    // Use the filename hint directly
                    weak_episode_map.insert(v.id.clone(), hint);
                    named_episodes.insert(hint); // reserve it
                } else {
                    // Sequential fallback, skipping occupied numbers
                    while named_episodes.contains(&next_fallback_ep) {
                        next_fallback_ep += 1;
                    }
                    if hint > 0 {
                        skipped += 1;
                    }
                    weak_episode_map.insert(v.id.clone(), next_fallback_ep);
                    named_episodes.insert(next_fallback_ep);
                    next_fallback_ep += 1;
                }
            }
            let msg = if skipped > 0 {
                format!(
                    "DEC-003: inferred {} episode mappings from weak file names, season={}, {} hints skipped due to collisions",
                    sorted.len(),
                    inferred_season,
                    skipped
                )
            } else {
                format!(
                    "DEC-003: inferred {} episode mappings from weak file names, season={}",
                    sorted.len(),
                    inferred_season
                )
            };
            warnings.push(serde_json::json!({
                "key": "weak-episode-inference",
                "message": msg,
            }));
        }
    }

    for video in &videos {
        let parsed = if video.parsed.episode.is_some() {
            // Use original parsed episode (explicit)
            video.parsed.clone()
        } else if let Some(inferred_ep) = weak_episode_map.get(&video.id) {
            // Override episode with weak inference (DEC-003)
            let inferred_season: u32 = scan
                .root_path
                .file_name()
                .and_then(|n| vidman_domain::infer_season_from_dir(n))
                .unwrap_or(1);
            vidman_domain::ParsedName {
                episode: Some(*inferred_ep),
                season: Some(inferred_season),
                ..video.parsed.clone()
            }
        } else {
            video.parsed.clone()
        };
        if parsed.episode.is_none() {
            warnings.push(json!({
                "key": format!("episode-unresolved-{}", video.id),
                "message": format!(
                    "episode could not be uniquely determined for {} (reason={}, confidence={})",
                    video.file_name,
                    parsed.parse_reason.clone().unwrap_or_else(|| "unknown".into()),
                    parsed.parse_confidence
                ),
            }));
            conflicts.push(json!({
                "source": video.path,
                "reason": "episode_mapping_required",
                "detail": format!(
                    "episode is unresolved for {} and cannot default to S01E01",
                    video.file_name
                ),
            }));
            continue;
        }
        if manual_mapping_required.contains(&video.id) {
            warnings.push(json!({
                "key": format!("episode-confirmation-{}", video.id),
                "message": format!(
                    "episode mapping for {} is low-confidence (reason={}, confidence={}) and requires confirmation",
                    video.file_name,
                    parsed.parse_reason.clone().unwrap_or_else(|| "unknown".into()),
                    parsed.parse_confidence
                ),
            }));
            conflicts.push(json!({
                "source": video.path,
                "target_hint": format!("S{:02}E{:02}", parsed.season.unwrap_or(1), parsed.episode.unwrap_or(0)),
                "reason": "episode_mapping_required",
                "detail": "low-confidence episode inference requires confirmation before Plan can execute",
            }));
            continue;
        }
        let mut target = render_target_path(metadata, &parsed, &video.extension, naming)?;
        target.path = output_root.join(target.path.as_str())?;
        if work_root.is_none() {
            work_root = work_root_from_target(&target.path, &output_root, metadata.media_type);
        }
        for warning in target.warnings {
            warnings.push(json!({
                "key": format!("naming-{}-{}", video.id, warnings.len()),
                "message": warning,
            }));
        }
        add_parent_mkdirs(
            &mut operations,
            &mut mkdir_ids,
            group_id,
            &scan.backend_id,
            &target.path,
        );
        if backend.stat(&target.path).await?.is_some() {
            conflicts.push(json!({
                "source": video.path,
                "target": target.path,
                "reason": "target_exists",
            }));
            continue;
        }
        let dependency = {
            let parent_dep = target
                .path
                .parent()
                .and_then(|parent| mkdir_ids.get(&parent).copied());
            let mut deps: Vec<uuid::Uuid> = Vec::new();
            if let Some(pd) = parent_dep {
                deps.push(pd);
            }
            deps
        };
        let operation_id = uuid::Uuid::now_v7();
        operations.push(Operation {
            id: operation_id,
            work_group_id: group_id,
            operation_type: OperationType::Move,
            status: OperationStatus::Pending,
            source: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: video.path.clone(),
                snapshot: Some(video.snapshot.clone()),
            }),
            target: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: target.path.clone(),
                snapshot: None,
            }),
            depends_on: dependency,
            precondition: json!({"expected_source":"snapshot","expected_target_absent":true}),
            parameters: json!({"overwrite":false}),
            reverse: Some(ReverseOperation {
                operation_type: OperationType::Move,
                source_path: Some(target.path.clone()),
                target_path: Some(video.path.clone()),
            }),
            attempts: 0,
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        });
        target_by_video.insert(video.id.clone(), target.path.clone());
    }

    // DEC-004 / REQ-FILE-012: Duplicate target detection
    let mut seen_target_count: HashMap<String, u32> = HashMap::new();
    for op in &operations {
        if op.operation_type != OperationType::Move {
            continue;
        }
        if let Some(ref tgt) = op.target {
            let key = format!("{}", tgt.path);
            let count = seen_target_count.entry(key.clone()).or_insert(0);
            *count += 1;
            if *count > 1
                && !conflicts.iter().any(|c| {
                    c.get("reason").and_then(|v| v.as_str()) == Some("duplicate_target")
                        && c.get("target").and_then(|v| v.as_str()) == Some(&key)
                })
            {
                conflicts.push(json!({
                    "target": key,
                    "reason": "duplicate_target",
                    "detail": "DEC-004: target path is not unique within this Plan",
                }));
            }
        }
    }

    for subtitle in scan
        .assets
        .iter()
        .filter(|asset| SUBTITLE_EXTENSIONS.contains(&asset.extension.as_str()))
    {
        let Some(video) = bind_subtitle(subtitle, &videos) else {
            warnings.push(json!({
                "key": format!("subtitle-unbound-{}", subtitle.id),
                "message": format!("subtitle {} could not be bound and will remain in place", subtitle.file_name),
            }));
            continue;
        };
        let Some(video_target) = target_by_video.get(&video.id) else {
            continue;
        };
        let subtitle_target = subtitle_target(video_target, subtitle)?;
        if backend.stat(&subtitle_target).await?.is_some() {
            conflicts.push(json!({
                "source": subtitle.path,
                "target": subtitle_target,
                "reason": "target_exists",
            }));
            continue;
        }
        let dependency = operations
            .iter()
            .find(|operation| {
                operation
                    .source
                    .as_ref()
                    .is_some_and(|source| source.path == video.path)
            })
            .map(|operation| operation.id);
        operations.push(Operation {
            id: uuid::Uuid::now_v7(),
            work_group_id: group_id,
            operation_type: OperationType::Move,
            status: OperationStatus::Pending,
            source: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: subtitle.path.clone(),
                snapshot: Some(subtitle.snapshot.clone()),
            }),
            target: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: subtitle_target.clone(),
                snapshot: None,
            }),
            depends_on: dependency.into_iter().collect(),
            precondition: json!({"expected_source":"snapshot","expected_target_absent":true}),
            parameters: json!({"overwrite":false,"asset_type":"subtitle"}),
            reverse: Some(ReverseOperation {
                operation_type: OperationType::Move,
                source_path: Some(subtitle_target),
                target_path: Some(subtitle.path.clone()),
            }),
            attempts: 0,
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        });
    }

    if let Some(work_root) = &work_root {
        add_generated_metadata_operations(
            backend,
            scan,
            metadata,
            group_id,
            &mut operations,
            &mkdir_ids,
            work_root,
        )
        .await?;
    }

    let mut attachment_plan = AttachmentPlan {
        operations: &mut operations,
        conflicts: &mut conflicts,
        warnings: &mut warnings,
    };
    let nfo_mode = metadata
        .custom_fields
        .get("nfo_mode")
        .and_then(Value::as_str)
        .unwrap_or(if metadata.nfo_xml.is_some() {
            "generate"
        } else {
            "none"
        });
    let poster_mode = metadata
        .custom_fields
        .get("poster_mode")
        .and_then(Value::as_str)
        .unwrap_or_else(|| {
            if metadata
                .custom_fields
                .get("poster_download")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                "generate"
            } else {
                "none"
            }
        });
    let _handled_attachment_ids = move_known_attachments(
        backend,
        scan,
        group_id,
        &mkdir_ids,
        work_root.clone().or_else(|| {
            target_by_video
                .values()
                .next()
                .and_then(BackendPath::parent)
        }),
        nfo_mode,
        poster_mode,
        &mut attachment_plan,
    )
    .await?;

    let moved_source_paths: HashSet<_> = operations
        .iter()
        .filter_map(|operation| operation.source.as_ref().map(|source| source.path.clone()))
        .collect();
    let has_leftover_source_assets = scan.assets.iter().any(|asset| {
        asset.path.starts_with(&scan.root_path) && !moved_source_paths.contains(&asset.path)
    });

    if has_leftover_source_assets {
        add_pending_source_archive_operation(
            backend,
            scan,
            group_id,
            &mut operations,
            &mut mkdir_ids,
            &output_root,
            work_root.as_ref(),
            &mut conflicts,
        )
        .await?;
    } else {
        add_empty_source_cleanup_operations(backend, scan, group_id, &mut operations).await?;
    }

    let operation_ids = operations.iter().map(|operation| operation.id).collect();
    let metadata_id = metadata
        .tmdb_id
        .map(|id| format!("tmdb:{:?}:{id}", metadata.media_type).to_ascii_lowercase());
    let group = WorkGroup {
        id: group_id,
        revision: 1,
        kind: metadata.media_type,
        status: WorkGroupStatus::Confirmed,
        display_title: metadata.title.clone(),
        metadata_id,
        member_asset_ids: scan.assets.iter().map(|asset| asset.id.clone()).collect(),
        operation_ids,
    };
    let mut plan = Plan::new(
        scan.backend_id.clone(),
        output_root,
        scan.task_id,
        PlanContent {
            metadata_summary: serde_json::to_value(metadata)
                .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))?,
            naming_summary: serde_json::to_value(naming)
                .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))?,
            work_groups: vec![group],
            operations,
            warnings,
            conflicts,
        },
    );
    plan.validate(Utc::now()).or_else(|error| {
        if error.code == ErrorCode::Conflict {
            Ok(())
        } else {
            Err(error)
        }
    })?;
    plan.refresh_digests();
    Ok(plan)
}

pub async fn build_rename_plan(
    backend: &dyn StorageBackend,
    scan: &ScanResult,
    rules: &[RenameRule],
    options: &RenamePlanOptions,
) -> Result<Plan, VidmanError> {
    if rules.is_empty() {
        return Err(VidmanError::new(
            ErrorCode::MissingRequiredInput,
            "at least one rename rule is required",
        ));
    }
    let mut assets: Vec<&ScannedAsset> = scan
        .assets
        .iter()
        .filter(|asset| options.recursive || asset.path.parent().is_some_and(|path| path.is_root()))
        .filter(|asset| {
            options
                .filter
                .as_deref()
                .is_none_or(|pattern| glob_matches(pattern, &asset.file_name))
        })
        .collect();
    assets.sort_by(|left, right| match options.sort {
        RenameSort::Natural => natural_cmp(&left.file_name, &right.file_name),
        RenameSort::Modified | RenameSort::Created => left
            .snapshot
            .modified_at
            .cmp(&right.snapshot.modified_at)
            .then_with(|| natural_cmp(&left.file_name, &right.file_name)),
        RenameSort::Size => left
            .snapshot
            .size
            .cmp(&right.snapshot.size)
            .then_with(|| natural_cmp(&left.file_name, &right.file_name)),
        RenameSort::Directory => left
            .path
            .parent()
            .cmp(&right.path.parent())
            .then_with(|| natural_cmp(&left.file_name, &right.file_name)),
    });
    if assets.is_empty() {
        return Err(VidmanError::new(
            ErrorCode::NotFound,
            "no files matched the rename scope",
        ));
    }

    let group_id = uuid::Uuid::now_v7();
    let mut operations = Vec::new();
    let mut conflicts = Vec::new();
    let mut temporary = Vec::new();

    for (index, asset) in assets.iter().enumerate() {
        let renamed = apply_rename_rules(&asset.file_name, rules, index)?;
        let (stem, extension) = renamed
            .rsplit_once('.')
            .map(|(stem, extension)| (sanitize_component(stem), Some(extension)))
            .unwrap_or_else(|| (sanitize_component(&renamed), None));
        let renamed = extension
            .map(|extension| format!("{stem}.{extension}"))
            .unwrap_or(stem);
        if renamed == asset.file_name {
            continue;
        }
        let parent = asset.path.parent().unwrap_or_else(BackendPath::root);
        let final_target = parent.join(&renamed)?;
        if backend.stat(&final_target).await?.is_some()
            && !scan.assets.iter().any(|item| item.path == final_target)
        {
            conflicts.push(json!({
                "source": asset.path,
                "target": final_target,
                "reason": "target_exists",
            }));
            continue;
        }
        let temporary_target = parent.join(format!(
            ".vidman-tmp-{}-{}",
            uuid::Uuid::now_v7().simple(),
            asset.file_name
        ))?;
        temporary.push((*asset, temporary_target, final_target));
    }

    for (asset, temporary_target, _) in &temporary {
        operations.push(Operation {
            id: uuid::Uuid::now_v7(),
            work_group_id: group_id,
            operation_type: OperationType::Move,
            status: OperationStatus::Pending,
            source: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: asset.path.clone(),
                snapshot: Some(asset.snapshot.clone()),
            }),
            target: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: temporary_target.clone(),
                snapshot: None,
            }),
            depends_on: vec![],
            precondition: json!({"expected_source":"snapshot","expected_target_absent":true}),
            parameters: json!({"overwrite":false,"phase":"temporary"}),
            reverse: Some(ReverseOperation {
                operation_type: OperationType::Move,
                source_path: Some(temporary_target.clone()),
                target_path: Some(asset.path.clone()),
            }),
            attempts: 0,
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        });
    }
    let first_phase_ids: Vec<_> = operations.iter().map(|operation| operation.id).collect();
    for (index, (asset, temporary_target, final_target)) in temporary.iter().enumerate() {
        operations.push(Operation {
            id: uuid::Uuid::now_v7(),
            work_group_id: group_id,
            operation_type: OperationType::Move,
            status: OperationStatus::Pending,
            source: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: temporary_target.clone(),
                snapshot: None,
            }),
            target: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: final_target.clone(),
                snapshot: None,
            }),
            depends_on: first_phase_ids.clone(),
            precondition: json!({"expected_source":"runtime","expected_target_absent":false}),
            parameters: json!({"overwrite":false,"phase":"final"}),
            reverse: Some(ReverseOperation {
                operation_type: OperationType::Move,
                source_path: Some(final_target.clone()),
                target_path: Some(asset.path.clone()),
            }),
            attempts: 0,
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        });
        let _ = index;
    }

    if operations.is_empty() && conflicts.is_empty() {
        return Err(VidmanError::new(
            ErrorCode::InvalidInput,
            "rename rules did not change any file names",
        ));
    }
    let operation_ids = operations.iter().map(|operation| operation.id).collect();
    let group = WorkGroup {
        id: group_id,
        revision: 1,
        kind: MediaKind::Personal,
        status: WorkGroupStatus::Confirmed,
        display_title: "Batch rename".into(),
        metadata_id: None,
        member_asset_ids: assets.iter().map(|asset| asset.id.clone()).collect(),
        operation_ids,
    };
    Ok(Plan::new(
        scan.backend_id.clone(),
        scan.root_path.clone(),
        scan.task_id,
        PlanContent {
            metadata_summary: json!({"type":"batch_rename"}),
            naming_summary: serde_json::to_value(rules)
                .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))?,
            work_groups: vec![group],
            operations,
            warnings: vec![],
            conflicts,
        },
    ))
}

pub async fn apply_plan(
    backend: &dyn StorageBackend,
    plan: &mut Plan,
    confirmation_token: &str,
    idempotency_key: &str,
) -> Result<ApplyOutcome, VidmanError> {
    let now = Utc::now();
    plan.validate_confirmation(confirmation_token, now)?;
    if idempotency_key.trim().is_empty() {
        return Err(VidmanError::new(
            ErrorCode::MissingRequiredInput,
            "Idempotency-Key is required",
        ));
    }
    if plan.backend_id != backend.backend_id() {
        return Err(VidmanError::new(
            ErrorCode::CrossBackendMoveUnsupported,
            "Plan backend does not match the active backend",
        ));
    }
    if let Err(error) = validate_all_preconditions(backend, plan).await {
        if matches!(
            error.code,
            ErrorCode::SourceChanged | ErrorCode::TargetExists | ErrorCode::PathEscape
        ) {
            plan.revision = plan.revision.saturating_add(1);
            plan.status = PlanStatus::Planned;
            plan.refresh_digests();
        }
        return Err(error);
    }

    plan.consume_confirmation(now);
    plan.status = PlanStatus::Running;
    let mut failed_groups = HashSet::new();
    let mut completed = HashSet::new();

    for operation in &mut plan.operations {
        if failed_groups.contains(&operation.work_group_id)
            || operation
                .depends_on
                .iter()
                .any(|dependency| !completed.contains(dependency))
        {
            operation.status = OperationStatus::Blocked;
            continue;
        }
        if operation.status == OperationStatus::Succeeded {
            completed.insert(operation.id);
            continue;
        }
        operation.status = OperationStatus::Running;
        operation.started_at = Some(Utc::now());
        operation.attempts += 1;

        let precondition = WritePrecondition {
            operation_id: operation.id,
            idempotency_key: idempotency_key.into(),
            expected_source: operation
                .source
                .as_ref()
                .and_then(|source| source.snapshot.clone()),
            expected_target_absent: operation
                .precondition
                .get("expected_target_absent")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            expected_target: operation
                .target
                .as_ref()
                .and_then(|target| target.snapshot.clone()),
        };
        let execution = execute_operation(backend, operation, precondition).await;
        operation.finished_at = Some(Utc::now());
        match execution {
            Ok(result) => {
                operation.status = OperationStatus::Succeeded;
                operation.result = Some(result);
                completed.insert(operation.id);
            }
            Err(error) => {
                let is_source_cleanup = operation.operation_type
                    == OperationType::DeletePermanently
                    && operation.parameters.get("scope").and_then(Value::as_str)
                        == Some("empty_source_directory");
                let cleanup_not_empty = is_source_cleanup
                    && (error.code == ErrorCode::PartialSuccess
                        || error.details.get("reason").and_then(Value::as_str)
                            == Some("directory_not_empty"));
                operation.status = if cleanup_not_empty {
                    OperationStatus::Failed
                } else {
                    OperationStatus::Failed
                };
                operation.error = Some(json!({
                    "code": error.code,
                    "message": error.message,
                    "retryable": error.retryable,
                    "details": error.details,
                }));
                if cleanup_not_empty {
                    continue;
                }
                if operation.operation_type != OperationType::DownloadArtwork {
                    failed_groups.insert(operation.work_group_id);
                }
            }
        }
    }
    plan.update_execution_summary();
    Ok(ApplyOutcome {
        plan_id: plan.id,
        status: plan.status,
        succeeded: plan.execution.succeeded,
        failed: plan.execution.failed,
        blocked: plan.execution.blocked,
        unknown: plan.execution.unknown,
    })
}

async fn validate_all_preconditions(
    backend: &dyn StorageBackend,
    plan: &Plan,
) -> Result<(), VidmanError> {
    plan.validate(Utc::now())?;
    for operation in &plan.operations {
        if operation.status == OperationStatus::Succeeded {
            continue;
        }
        if let Some(source) = &operation.source {
            if source.snapshot.is_none()
                && operation
                    .precondition
                    .get("expected_source")
                    .and_then(Value::as_str)
                    == Some("runtime")
            {
                continue;
            }
            let actual = backend.stat(&source.path).await?.ok_or_else(|| {
                VidmanError::new(ErrorCode::SourceChanged, "planned source is missing")
            })?;
            let expected = source.snapshot.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "source snapshot is missing")
            })?;
            if actual.snapshot() != *expected {
                return Err(VidmanError::new(
                    ErrorCode::SourceChanged,
                    format!("source changed: {}", source.path),
                ));
            }
        }
        if operation
            .precondition
            .get("expected_target_absent")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && let Some(target) = &operation.target
            && backend.stat(&target.path).await?.is_some()
        {
            return Err(VidmanError::new(
                ErrorCode::TargetExists,
                format!("target already exists: {}", target.path),
            ));
        }
    }
    Ok(())
}

async fn execute_operation(
    backend: &dyn StorageBackend,
    operation: &Operation,
    precondition: WritePrecondition,
) -> Result<vidman_domain::OperationResult, VidmanError> {
    match operation.operation_type {
        OperationType::Mkdir => {
            let target = operation.target.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "mkdir target is missing")
            })?;
            backend.mkdir_all(&target.path, precondition).await
        }
        OperationType::Move => {
            let source = operation.source.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "move source is missing")
            })?;
            let target = operation.target.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "move target is missing")
            })?;
            backend
                .move_path(&source.path, &target.path, false, precondition)
                .await
        }
        OperationType::Copy => {
            let source = operation.source.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "copy source is missing")
            })?;
            let target = operation.target.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "copy target is missing")
            })?;
            backend
                .copy_path(&source.path, &target.path, false, precondition)
                .await
        }
        OperationType::MoveToTrash => {
            let source = operation.source.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "trash source is missing")
            })?;
            let target = operation.target.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "trash target is missing")
            })?;
            backend
                .move_to_trash(&source.path, &target.path, precondition)
                .await
        }
        OperationType::DeletePermanently => {
            let source = operation.source.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "delete source is missing")
            })?;
            backend.delete_permanently(&source.path, precondition).await
        }
        OperationType::WriteSidecar => {
            let target = operation.target.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "sidecar target is missing")
            })?;
            let content = operation
                .parameters
                .get("content")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    VidmanError::new(ErrorCode::PlanInvalid, "sidecar content is missing")
                })?;
            backend
                .write_small(&target.path, content.as_bytes(), precondition)
                .await
        }
        OperationType::DownloadArtwork => {
            let target = operation.target.as_ref().ok_or_else(|| {
                VidmanError::new(ErrorCode::PlanInvalid, "artwork target is missing")
            })?;
            let url = operation
                .parameters
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    VidmanError::new(ErrorCode::PlanInvalid, "artwork url is missing")
                })?;
            let response = reqwest::get(url)
                .await
                .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))?;
            if !response.status().is_success() {
                return Err(VidmanError::new(
                    ErrorCode::InternalError,
                    format!("artwork download failed with HTTP {}", response.status()),
                ));
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))?;
            if bytes.len() > 25 * 1024 * 1024 {
                return Err(VidmanError::new(
                    ErrorCode::PayloadTooLarge,
                    "artwork exceeds the configured download limit",
                ));
            }
            backend
                .write_small(&target.path, &bytes, precondition)
                .await
        }
    }
}

fn work_root_from_target(
    target: &BackendPath,
    output_root: &BackendPath,
    media_type: MediaKind,
) -> Option<BackendPath> {
    let mut path = target.parent()?;
    if matches!(
        media_type,
        MediaKind::Series | MediaKind::Anime | MediaKind::Variety | MediaKind::DocumentarySeries
    ) && path.file_name().is_some_and(|name| {
        let lower = name.to_ascii_lowercase();
        lower.starts_with("season ") || lower.starts_with("special") || lower == "extras"
    }) {
        path = path.parent()?;
    }
    if path.starts_with(output_root) {
        Some(path)
    } else {
        None
    }
}

async fn add_generated_metadata_operations(
    backend: &dyn StorageBackend,
    scan: &ScanResult,
    metadata: &MetadataDraft,
    group_id: uuid::Uuid,
    operations: &mut Vec<Operation>,
    mkdir_ids: &BTreeMap<BackendPath, uuid::Uuid>,
    work_root: &BackendPath,
) -> Result<(), VidmanError> {
    let nfo_mode = metadata
        .custom_fields
        .get("nfo_mode")
        .and_then(Value::as_str)
        .unwrap_or(if metadata.nfo_xml.is_some() {
            "generate"
        } else {
            "none"
        });
    if nfo_mode == "generate"
        && let Some(content) = metadata
            .nfo_xml
            .as_ref()
            .filter(|content| !content.is_empty())
    {
        let file_name = if matches!(
            metadata.media_type,
            MediaKind::Series
                | MediaKind::Anime
                | MediaKind::Variety
                | MediaKind::DocumentarySeries
        ) {
            "tvshow.nfo"
        } else {
            "movie.nfo"
        };
        let target = work_root.join(file_name)?;
        let depends_on = generated_target_dependencies(
            backend, scan, group_id, operations, mkdir_ids, work_root, &target,
        )
        .await?;
        operations.push(generated_file_operation(
            group_id,
            &scan.backend_id,
            OperationType::WriteSidecar,
            target,
            depends_on,
            json!({"asset_type":"nfo","content":content}),
        ));
    }
    let poster_mode = metadata
        .custom_fields
        .get("poster_mode")
        .and_then(Value::as_str)
        .unwrap_or_else(|| {
            if metadata
                .custom_fields
                .get("poster_download")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                "generate"
            } else {
                "none"
            }
        });
    if poster_mode == "generate"
        && let Some(url) = metadata
            .poster
            .as_ref()
            .filter(|url| !url.trim().is_empty())
    {
        let target = work_root.join(format!("poster.{}", poster_extension(url)))?;
        let depends_on = generated_target_dependencies(
            backend, scan, group_id, operations, mkdir_ids, work_root, &target,
        )
        .await?;
        operations.push(generated_file_operation(
            group_id,
            &scan.backend_id,
            OperationType::DownloadArtwork,
            target,
            depends_on,
            json!({"asset_type":"poster","url":url}),
        ));
    }
    Ok(())
}

fn generated_file_operation(
    group_id: uuid::Uuid,
    backend_id: &str,
    operation_type: OperationType,
    target: BackendPath,
    depends_on: Vec<uuid::Uuid>,
    parameters: Value,
) -> Operation {
    Operation {
        id: uuid::Uuid::now_v7(),
        work_group_id: group_id,
        operation_type,
        status: OperationStatus::Pending,
        source: None,
        target: Some(ObjectRef {
            backend_id: backend_id.into(),
            path: target.clone(),
            snapshot: None,
        }),
        depends_on,
        precondition: json!({"expected_target_absent":true}),
        parameters,
        reverse: Some(ReverseOperation {
            operation_type: OperationType::DeletePermanently,
            source_path: Some(target),
            target_path: None,
        }),
        attempts: 0,
        started_at: None,
        finished_at: None,
        result: None,
        error: None,
    }
}

async fn generated_target_dependencies(
    backend: &dyn StorageBackend,
    scan: &ScanResult,
    group_id: uuid::Uuid,
    operations: &mut Vec<Operation>,
    mkdir_ids: &BTreeMap<BackendPath, uuid::Uuid>,
    work_root: &BackendPath,
    target: &BackendPath,
) -> Result<Vec<uuid::Uuid>, VidmanError> {
    let mut depends_on: Vec<_> = mkdir_ids.get(work_root).copied().into_iter().collect();
    if let Some(existing) = backend.stat(target).await? {
        let delete_id = uuid::Uuid::now_v7();
        operations.push(Operation {
            id: delete_id,
            work_group_id: group_id,
            operation_type: OperationType::DeletePermanently,
            status: OperationStatus::Pending,
            source: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: target.clone(),
                snapshot: Some(existing.snapshot()),
            }),
            target: None,
            depends_on: depends_on.clone(),
            precondition: json!({"expected_source":"snapshot"}),
            parameters: json!({"scope":"replace_generated_metadata_asset"}),
            reverse: None,
            attempts: 0,
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        });
        depends_on.push(delete_id);
    }
    Ok(depends_on)
}

fn poster_extension(url: &str) -> &'static str {
    let lower = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    if lower.ends_with(".png") {
        "png"
    } else if lower.ends_with(".webp") {
        "webp"
    } else {
        "jpg"
    }
}

fn add_parent_mkdirs(
    operations: &mut Vec<Operation>,
    mkdir_ids: &mut BTreeMap<BackendPath, uuid::Uuid>,
    group_id: uuid::Uuid,
    backend_id: &str,
    target: &BackendPath,
) {
    let mut parents = Vec::new();
    let mut parent = target.parent();
    while let Some(path) = parent {
        if path.is_root() {
            break;
        }
        parents.push(path.clone());
        parent = path.parent();
    }
    parents.reverse();
    let mut previous = None;
    for parent in parents {
        if mkdir_ids.contains_key(&parent) {
            previous = mkdir_ids.get(&parent).copied();
            continue;
        }
        let id = uuid::Uuid::now_v7();
        operations.push(Operation {
            id,
            work_group_id: group_id,
            operation_type: OperationType::Mkdir,
            status: OperationStatus::Pending,
            source: None,
            target: Some(ObjectRef {
                backend_id: backend_id.into(),
                path: parent.clone(),
                snapshot: None,
            }),
            depends_on: previous.into_iter().collect(),
            precondition: json!({"expected_target_absent":false}),
            parameters: json!({"recursive":true}),
            reverse: None,
            attempts: 0,
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        });
        mkdir_ids.insert(parent, id);
        previous = Some(id);
    }
}

fn bind_subtitle<'a>(
    subtitle: &ScannedAsset,
    videos: &[&'a ScannedAsset],
) -> Option<&'a ScannedAsset> {
    let subtitle_parent = subtitle.path.parent();
    let exact = videos.iter().copied().find(|video| {
        subtitle.path.parent() == video.path.parent()
            && subtitle
                .file_name
                .strip_suffix(&format!(".{}", subtitle.extension))
                .is_some_and(|stem| video.file_name.starts_with(stem))
    });
    exact
        .or_else(|| {
            videos.iter().copied().find(|video| {
                subtitle_parent == video.path.parent()
                    && subtitle.parsed.season == video.parsed.season
                    && subtitle.parsed.episode == video.parsed.episode
                    && subtitle.parsed.episode.is_some()
            })
        })
        .or_else(|| (videos.len() == 1).then_some(videos[0]))
}

fn subtitle_target(
    video_target: &BackendPath,
    subtitle: &ScannedAsset,
) -> Result<BackendPath, VidmanError> {
    let video_name = video_target.file_name().unwrap_or_default();
    let video_stem = video_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(video_name);
    let suffix = subtitle_markers(&subtitle.file_name);
    let target_name = if suffix.is_empty() {
        format!("{video_stem}.{}", subtitle.extension)
    } else {
        format!("{video_stem}.{suffix}.{}", subtitle.extension)
    };
    video_target
        .parent()
        .unwrap_or_else(BackendPath::root)
        .join(target_name)
}

fn subtitle_markers(file_name: &str) -> String {
    let lower = file_name.to_ascii_lowercase();
    let mut output = Vec::new();
    for (needle, label) in [
        ("zh-cn", "zh-CN"),
        ("zh_cn", "zh-CN"),
        ("chs", "zh-CN"),
        ("zh-tw", "zh-TW"),
        ("cht", "zh-TW"),
        (".en.", "en"),
        (".eng.", "en"),
        ("forced", "forced"),
        ("sdh", "sdh"),
        ("commentary", "commentary"),
        ("default", "default"),
    ] {
        if lower.contains(needle) && !output.contains(&label) {
            output.push(label);
        }
    }
    output.join(".")
}

struct AttachmentPlan<'a> {
    operations: &'a mut Vec<Operation>,
    conflicts: &'a mut Vec<Value>,
    warnings: &'a mut Vec<Value>,
}

async fn move_known_attachments(
    backend: &dyn StorageBackend,
    scan: &ScanResult,
    group_id: uuid::Uuid,
    mkdir_ids: &BTreeMap<BackendPath, uuid::Uuid>,
    work_root: Option<BackendPath>,
    nfo_mode: &str,
    poster_mode: &str,
    plan: &mut AttachmentPlan<'_>,
) -> Result<HashSet<String>, VidmanError> {
    let mut handled = HashSet::new();
    let Some(work_root) = work_root else {
        return Ok(handled);
    };
    for attachment in scan
        .assets
        .iter()
        .filter(|asset| ATTACHMENT_EXTENSIONS.contains(&asset.extension.as_str()))
    {
        let lower = attachment.file_name.to_ascii_lowercase();
        let attachment_kind = if lower.starts_with("poster.") {
            Some("poster")
        } else if lower.starts_with("fanart.") {
            Some("fanart")
        } else if lower == "movie.nfo" || lower == "tvshow.nfo" {
            Some("nfo")
        } else {
            None
        };
        let Some(attachment_kind) = attachment_kind else {
            plan.warnings.push(json!({
                "key": format!("attachment-unbound-{}", attachment.id),
                "message": format!("attachment {} will remain in place", attachment.file_name),
            }));
            continue;
        };
        let mode = match attachment_kind {
            "poster" => poster_mode,
            "nfo" => nfo_mode,
            _ => "use_existing",
        };
        if matches!(mode, "generate" | "none") {
            continue;
        }
        let standard_name = if lower.starts_with("poster.") {
            Some(format!("poster.{}", attachment.extension))
        } else if lower.starts_with("fanart.") {
            Some(format!("fanart.{}", attachment.extension))
        } else if lower == "movie.nfo" || lower == "tvshow.nfo" {
            Some(lower)
        } else {
            None
        };
        let Some(standard_name) = standard_name else {
            continue;
        };
        handled.insert(attachment.id.clone());
        let target = work_root.join(standard_name)?;
        if backend.stat(&target).await?.is_some() {
            plan.conflicts.push(json!({
                "source": attachment.path,
                "target": target,
                "reason": "target_exists",
            }));
            continue;
        }
        plan.operations.push(Operation {
            id: uuid::Uuid::now_v7(),
            work_group_id: group_id,
            operation_type: OperationType::Move,
            status: OperationStatus::Pending,
            source: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: attachment.path.clone(),
                snapshot: Some(attachment.snapshot.clone()),
            }),
            target: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: target.clone(),
                snapshot: None,
            }),
            depends_on: mkdir_ids.get(&work_root).copied().into_iter().collect(),
            precondition: json!({"expected_source":"snapshot","expected_target_absent":true}),
            parameters: json!({"overwrite":false,"asset_type":"attachment"}),
            reverse: Some(ReverseOperation {
                operation_type: OperationType::Move,
                source_path: Some(target),
                target_path: Some(attachment.path.clone()),
            }),
            attempts: 0,
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        });
    }
    Ok(handled)
}

async fn add_pending_source_archive_operation(
    backend: &dyn StorageBackend,
    scan: &ScanResult,
    group_id: uuid::Uuid,
    operations: &mut Vec<Operation>,
    mkdir_ids: &mut BTreeMap<BackendPath, uuid::Uuid>,
    output_root: &BackendPath,
    work_root: Option<&BackendPath>,
    conflicts: &mut Vec<Value>,
) -> Result<(), VidmanError> {
    if scan.root_path.is_root() {
        return Ok(());
    }
    let Some(source_name) = scan.root_path.file_name() else {
        return Ok(());
    };
    let Some(work_name) = work_root.and_then(BackendPath::file_name) else {
        return Ok(());
    };
    match backend.stat(&scan.root_path).await? {
        Some(metadata) if metadata.object_type == ObjectType::Directory => {}
        _ => return Ok(()),
    };

    let source_dependencies: Vec<_> = operations
        .iter()
        .filter(|operation| operation.operation_type == OperationType::Move)
        .filter(|operation| {
            operation
                .source
                .as_ref()
                .is_some_and(|source| source.path.starts_with(&scan.root_path))
        })
        .map(|operation| operation.id)
        .collect();
    if source_dependencies.is_empty() {
        return Ok(());
    }

    let target = output_root
        .join("Pending")?
        .join(work_name)?
        .join(source_name)?;
    if backend.stat(&target).await?.is_some() {
        conflicts.push(json!({
            "source": scan.root_path,
            "target": target,
            "reason": "pending_target_exists",
            "detail": "Pending source archive target already exists",
        }));
        return Ok(());
    }
    add_parent_mkdirs(operations, mkdir_ids, group_id, &scan.backend_id, &target);
    let mut depends_on = source_dependencies;
    if let Some(parent_dep) = target
        .parent()
        .and_then(|parent| mkdir_ids.get(&parent).copied())
    {
        depends_on.push(parent_dep);
    }
    operations.push(Operation {
        id: uuid::Uuid::now_v7(),
        work_group_id: group_id,
        operation_type: OperationType::Move,
        status: OperationStatus::Pending,
        source: Some(ObjectRef {
            backend_id: scan.backend_id.clone(),
            path: scan.root_path.clone(),
            snapshot: None,
        }),
        target: Some(ObjectRef {
            backend_id: scan.backend_id.clone(),
            path: target.clone(),
            snapshot: None,
        }),
        depends_on,
        precondition: json!({"expected_source":"runtime","expected_target_absent":true}),
        parameters: json!({
            "scope": "pending_source_archive",
            "pending_reason": "remaining_source_content",
            "original_source_root": scan.root_path,
            "pending_work_root": work_name,
        }),
        reverse: Some(ReverseOperation {
            operation_type: OperationType::Move,
            source_path: Some(target),
            target_path: Some(scan.root_path.clone()),
        }),
        attempts: 0,
        started_at: None,
        finished_at: None,
        result: None,
        error: None,
    });
    Ok(())
}

async fn add_empty_source_cleanup_operations(
    backend: &dyn StorageBackend,
    scan: &ScanResult,
    group_id: uuid::Uuid,
    operations: &mut Vec<Operation>,
) -> Result<(), VidmanError> {
    if scan.root_path.is_root() {
        return Ok(());
    }

    let source_move_ids: Vec<_> = operations
        .iter()
        .filter(|operation| operation.operation_type == OperationType::Move)
        .filter(|operation| {
            operation
                .source
                .as_ref()
                .is_some_and(|source| source.path.starts_with(&scan.root_path))
        })
        .map(|operation| operation.id)
        .collect();
    if source_move_ids.is_empty() {
        return Ok(());
    }

    let mut directories = BTreeMap::<usize, BackendPath>::new();
    for asset in &scan.assets {
        if !asset.path.starts_with(&scan.root_path) {
            continue;
        }
        let mut parent = asset.path.parent();
        while let Some(path) = parent {
            if !path.starts_with(&scan.root_path) {
                break;
            }
            let depth = path
                .as_str()
                .split('/')
                .filter(|segment| !segment.is_empty())
                .count();
            directories.entry(depth).or_insert_with(|| path.clone());
            parent = path.parent();
        }
    }

    let mut ordered_dirs: Vec<_> = directories.into_iter().collect();
    ordered_dirs.sort_by(|(left_depth, left), (right_depth, right)| {
        right_depth.cmp(left_depth).then_with(|| left.cmp(right))
    });

    let mut cleanup_ids = BTreeMap::<BackendPath, uuid::Uuid>::new();
    for (_, directory) in ordered_dirs {
        let mut depends_on = source_move_ids.clone();
        for ignored_file in ignored_cleanup_files_for_directory(backend, &directory).await? {
            let id = uuid::Uuid::now_v7();
            operations.push(Operation {
                id,
                work_group_id: group_id,
                operation_type: OperationType::DeletePermanently,
                status: OperationStatus::Pending,
                source: Some(ObjectRef {
                    backend_id: scan.backend_id.clone(),
                    path: ignored_file.path.clone(),
                    snapshot: Some(ignored_file.snapshot()),
                }),
                target: None,
                depends_on: source_move_ids.clone(),
                precondition: json!({"expected_source":"snapshot"}),
                parameters: json!({
                    "scope": "ignored_source_file_cleanup",
                    "original_source_root": scan.root_path,
                }),
                reverse: None,
                attempts: 0,
                started_at: None,
                finished_at: None,
                result: None,
                error: None,
            });
            depends_on.push(id);
        }
        if let Some(child_dep) = cleanup_ids
            .iter()
            .filter(|(child, _)| child.parent().as_ref() == Some(&directory))
            .map(|(_, id)| *id)
            .next()
        {
            depends_on.push(child_dep);
        }
        let id = uuid::Uuid::now_v7();
        operations.push(Operation {
            id,
            work_group_id: group_id,
            operation_type: OperationType::DeletePermanently,
            status: OperationStatus::Pending,
            source: Some(ObjectRef {
                backend_id: scan.backend_id.clone(),
                path: directory.clone(),
                snapshot: None,
            }),
            target: None,
            depends_on,
            precondition: json!({"expected_source":"runtime"}),
            parameters: json!({
                "scope": "empty_source_directory",
                "original_source_root": scan.root_path,
            }),
            reverse: None,
            attempts: 0,
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        });
        cleanup_ids.insert(directory, id);
    }
    Ok(())
}

async fn ignored_cleanup_files_for_directory(
    backend: &dyn StorageBackend,
    directory: &BackendPath,
) -> Result<Vec<vidman_storage::ObjectMetadata>, VidmanError> {
    let mut files = Vec::new();
    for file_name in IGNORED_SOURCE_CLEANUP_FILES {
        let path = directory.join(file_name)?;
        if let Some(metadata) = backend.stat(&path).await?
            && metadata.object_type == ObjectType::File
        {
            files.push(metadata);
        }
    }
    Ok(files)
}

fn stable_asset_id(backend_id: &str, path: &BackendPath) -> String {
    let value = format!("{backend_id}:{}", path.as_str());
    let digest = blake3::hash(value.as_bytes()).to_hex();
    format!("asset-{}", &digest[..16])
}

fn glob_matches(pattern: &str, value: &str) -> bool {
    let pattern = pattern.as_bytes();
    let value = value.as_bytes();
    let mut previous = vec![false; value.len() + 1];
    previous[0] = true;

    for &token in pattern {
        let mut current = vec![false; value.len() + 1];
        match token {
            b'*' => {
                current[0] = previous[0];
                for index in 1..=value.len() {
                    current[index] = previous[index] || current[index - 1];
                }
            }
            b'?' => {
                current[1..=value.len()].copy_from_slice(&previous[..value.len()]);
            }
            literal => {
                for index in 1..=value.len() {
                    current[index] =
                        previous[index - 1] && literal.eq_ignore_ascii_case(&value[index - 1]);
                }
            }
        }
        previous = current;
    }
    previous[value.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use chrono::Utc;
    use futures::{StreamExt, stream, stream::BoxStream};
    use std::collections::BTreeMap;
    use vidman_storage::{ListOptions, ListPage, ObjectMetadata, StorageCapabilities};

    #[test]
    fn glob_filter_supports_star_and_question_mark() {
        assert!(glob_matches("*.txt", "README.TXT"));
        assert!(glob_matches("Episode_???.mkv", "Episode_001.mkv"));
        assert!(!glob_matches("*.txt", "movie.mkv"));
    }

    #[test]
    fn organize_parent_folder_creates_sibling_work_root_and_cleans_source() {
        futures::executor::block_on(async {
            let backend = MockBackend::new([
                dir("tt/cs"),
                dir("tt/cs/第1季"),
                file("tt/cs/第1季/01.mp4"),
                file("tt/cs/多余文件.txt"),
            ]);
            let scan = ScanResult {
                schema_version: "vidman.scan/v1".into(),
                task_id: uuid::Uuid::now_v7(),
                backend_id: "mock".into(),
                root_path: BackendPath::new("tt/cs").unwrap(),
                complete: true,
                assets: vec![
                    asset("mock", "tt/cs/第1季/01.mp4", "mp4", MediaKind::Series),
                    asset("mock", "tt/cs/多余文件.txt", "txt", MediaKind::Unknown),
                ],
                warnings: vec![],
            };
            let metadata = MetadataDraft {
                schema_version: "vidman.metadata/v1".into(),
                media_type: MediaKind::Series,
                title: "海绵宝宝".into(),
                original_title: None,
                year: Some(1999),
                release_date: None,
                overview: None,
                genres: vec![],
                tmdb_id: Some(387),
                imdb_id: None,
                language: None,
                poster: None,
                episodes: vec![],
                custom_fields: BTreeMap::new(),
                nfo_xml: None,
            };

            let plan = build_organize_plan(&backend, &scan, &metadata, &NamingOptions::default())
                .await
                .unwrap();

            let operations: Vec<_> = plan
                .operations
                .iter()
                .map(|operation| {
                    (
                        operation.operation_type,
                        operation
                            .source
                            .as_ref()
                            .map(|value| value.path.to_string()),
                        operation
                            .target
                            .as_ref()
                            .map(|value| value.path.to_string()),
                    )
                })
                .collect();
            assert!(operations.contains(&(
                OperationType::Mkdir,
                None,
                Some("tt/海绵宝宝 (1999) {tmdb-387}".into())
            )));
            assert!(operations.contains(&(
                OperationType::Mkdir,
                None,
                Some("tt/海绵宝宝 (1999) {tmdb-387}/Season 01".into())
            )));
            assert!(operations.contains(&(
                OperationType::Move,
                Some("tt/cs/第1季/01.mp4".into()),
                Some("tt/海绵宝宝 (1999) {tmdb-387}/Season 01/海绵宝宝 - S01E01.mp4".into())
            )));
            assert!(operations.contains(&(
                OperationType::Move,
                Some("tt/cs".into()),
                Some("tt/Pending/海绵宝宝 (1999) {tmdb-387}/cs".into())
            )));
            assert!(!operations.iter().any(|(op, source, _)| {
                *op == OperationType::DeletePermanently && source.as_deref() == Some("tt/cs")
            }));
            assert!(!operations.iter().any(|(_, _, target)| {
                target
                    .as_deref()
                    .is_some_and(|path| path.starts_with("tt/cs/海绵宝宝"))
            }));
        });
    }

    #[test]
    fn low_confidence_episode_requires_manual_mapping_conflict() {
        futures::executor::block_on(async {
            let backend = MockBackend::new([
                dir("tt/cs"),
                dir("tt/cs/第1季"),
                file("tt/cs/第1季/海绵07.mp4"),
            ]);
            let scan = ScanResult {
                schema_version: "vidman.scan/v1".into(),
                task_id: uuid::Uuid::now_v7(),
                backend_id: "mock".into(),
                root_path: BackendPath::new("tt/cs").unwrap(),
                complete: true,
                assets: vec![asset(
                    "mock",
                    "tt/cs/第1季/海绵07.mp4",
                    "mp4",
                    MediaKind::Series,
                )],
                warnings: vec![],
            };
            let metadata = MetadataDraft {
                schema_version: "vidman.metadata/v1".into(),
                media_type: MediaKind::Series,
                title: "海绵宝宝".into(),
                original_title: None,
                year: Some(1999),
                release_date: None,
                overview: None,
                genres: vec![],
                tmdb_id: Some(387),
                imdb_id: None,
                language: None,
                poster: None,
                episodes: vec![],
                custom_fields: BTreeMap::new(),
                nfo_xml: None,
            };

            let plan = build_organize_plan(&backend, &scan, &metadata, &NamingOptions::default())
                .await
                .unwrap();

            assert!(
                plan.conflicts
                    .iter()
                    .any(|conflict| conflict.get("reason").and_then(|v| v.as_str())
                        == Some("episode_mapping_required"))
            );
            assert!(
                !plan
                    .operations
                    .iter()
                    .any(|operation| operation.operation_type == OperationType::Move)
            );
        });
    }

    #[test]
    fn unsupported_leftovers_are_moved_to_pending_so_root_can_be_deleted() {
        futures::executor::block_on(async {
            let backend = MockBackend::new([
                dir("tt/cs"),
                dir("tt/cs/第1季"),
                file("tt/cs/第1季/01.mp4"),
                file("tt/cs/manual-leftover.bin"),
            ]);
            let scan = ScanResult {
                schema_version: "vidman.scan/v1".into(),
                task_id: uuid::Uuid::now_v7(),
                backend_id: "mock".into(),
                root_path: BackendPath::new("tt/cs").unwrap(),
                complete: true,
                assets: vec![
                    asset("mock", "tt/cs/第1季/01.mp4", "mp4", MediaKind::Series),
                    asset(
                        "mock",
                        "tt/cs/manual-leftover.bin",
                        "bin",
                        MediaKind::Unknown,
                    ),
                ],
                warnings: vec![],
            };
            let metadata = MetadataDraft {
                schema_version: "vidman.metadata/v1".into(),
                media_type: MediaKind::Series,
                title: "海绵宝宝".into(),
                original_title: None,
                year: Some(1999),
                release_date: None,
                overview: None,
                genres: vec![],
                tmdb_id: Some(387),
                imdb_id: None,
                language: None,
                poster: None,
                episodes: vec![],
                custom_fields: BTreeMap::new(),
                nfo_xml: None,
            };

            let plan = build_organize_plan(&backend, &scan, &metadata, &NamingOptions::default())
                .await
                .unwrap();

            assert!(plan.operations.iter().any(|operation| {
                operation.operation_type == OperationType::Move
                    && operation
                        .source
                        .as_ref()
                        .is_some_and(|source| source.path.as_str() == "tt/cs")
                    && operation.target.as_ref().is_some_and(|target| {
                        target.path.as_str() == "tt/Pending/海绵宝宝 (1999) {tmdb-387}/cs"
                    })
            }));
            assert!(!plan.operations.iter().any(|operation| {
                operation.operation_type == OperationType::DeletePermanently
                    && operation
                        .source
                        .as_ref()
                        .is_some_and(|source| source.path.as_str() == "tt/cs")
            }));
        });
    }

    #[test]
    fn empty_source_tree_gets_runtime_cleanup_instead_of_pending_archive() {
        futures::executor::block_on(async {
            let backend =
                MockBackend::new([dir("tt/cs"), dir("tt/cs/第1季"), file("tt/cs/第1季/01.mp4")]);
            let scan = ScanResult {
                schema_version: "vidman.scan/v1".into(),
                task_id: uuid::Uuid::now_v7(),
                backend_id: "mock".into(),
                root_path: BackendPath::new("tt/cs").unwrap(),
                complete: true,
                assets: vec![asset(
                    "mock",
                    "tt/cs/第1季/01.mp4",
                    "mp4",
                    MediaKind::Series,
                )],
                warnings: vec![],
            };
            let metadata = MetadataDraft {
                schema_version: "vidman.metadata/v1".into(),
                media_type: MediaKind::Series,
                title: "海绵宝宝".into(),
                original_title: None,
                year: Some(1999),
                release_date: None,
                overview: None,
                genres: vec![],
                tmdb_id: Some(387),
                imdb_id: None,
                language: None,
                poster: None,
                episodes: vec![],
                custom_fields: BTreeMap::new(),
                nfo_xml: None,
            };

            let plan = build_organize_plan(&backend, &scan, &metadata, &NamingOptions::default())
                .await
                .unwrap();

            assert!(plan.operations.iter().any(|operation| {
                operation.operation_type == OperationType::DeletePermanently
                    && operation.parameters.get("scope").and_then(Value::as_str)
                        == Some("empty_source_directory")
                    && operation
                        .source
                        .as_ref()
                        .is_some_and(|source| source.path.as_str() == "tt/cs")
            }));
            assert!(!plan.operations.iter().any(|operation| {
                operation.operation_type == OperationType::Move
                    && operation.parameters.get("scope").and_then(Value::as_str)
                        == Some("pending_source_archive")
            }));
        });
    }

    #[test]
    fn ignored_source_files_are_deleted_before_empty_directory_cleanup() {
        futures::executor::block_on(async {
            let backend = MockBackend::new([
                dir("tt/cs"),
                file("tt/cs/.DS_Store"),
                dir("tt/cs/海绵宝宝"),
                file("tt/cs/海绵宝宝/.DS_Store"),
                dir("tt/cs/海绵宝宝/Season 01"),
                file("tt/cs/海绵宝宝/Season 01/01.mp4"),
            ]);
            let scan = ScanResult {
                schema_version: "vidman.scan/v1".into(),
                task_id: uuid::Uuid::now_v7(),
                backend_id: "mock".into(),
                root_path: BackendPath::new("tt/cs").unwrap(),
                complete: true,
                assets: vec![asset(
                    "mock",
                    "tt/cs/海绵宝宝/Season 01/01.mp4",
                    "mp4",
                    MediaKind::Series,
                )],
                warnings: vec![],
            };
            let metadata = MetadataDraft {
                schema_version: "vidman.metadata/v1".into(),
                media_type: MediaKind::Series,
                title: "海绵宝宝".into(),
                original_title: None,
                year: Some(1999),
                release_date: None,
                overview: None,
                genres: vec![],
                tmdb_id: Some(387),
                imdb_id: None,
                language: None,
                poster: None,
                episodes: vec![],
                custom_fields: BTreeMap::new(),
                nfo_xml: None,
            };

            let plan = build_organize_plan(&backend, &scan, &metadata, &NamingOptions::default())
                .await
                .unwrap();

            let ignored_cleanup_ids: BTreeMap<_, _> = plan
                .operations
                .iter()
                .filter(|operation| {
                    operation.operation_type == OperationType::DeletePermanently
                        && operation.parameters.get("scope").and_then(Value::as_str)
                            == Some("ignored_source_file_cleanup")
                })
                .filter_map(|operation| {
                    operation
                        .source
                        .as_ref()
                        .map(|source| (source.path.to_string(), operation.id))
                })
                .collect();
            assert!(ignored_cleanup_ids.contains_key("tt/cs/.DS_Store"));
            assert!(ignored_cleanup_ids.contains_key("tt/cs/海绵宝宝/.DS_Store"));

            let source_root_cleanup = plan.operations.iter().find(|operation| {
                operation.operation_type == OperationType::DeletePermanently
                    && operation.parameters.get("scope").and_then(Value::as_str)
                        == Some("empty_source_directory")
                    && operation
                        .source
                        .as_ref()
                        .is_some_and(|source| source.path.as_str() == "tt/cs")
            });
            let source_root_cleanup = source_root_cleanup.expect("source root cleanup");
            assert!(
                source_root_cleanup
                    .depends_on
                    .contains(ignored_cleanup_ids.get("tt/cs/.DS_Store").unwrap())
            );

            let nested_cleanup = plan.operations.iter().find(|operation| {
                operation.operation_type == OperationType::DeletePermanently
                    && operation.parameters.get("scope").and_then(Value::as_str)
                        == Some("empty_source_directory")
                    && operation
                        .source
                        .as_ref()
                        .is_some_and(|source| source.path.as_str() == "tt/cs/海绵宝宝")
            });
            let nested_cleanup = nested_cleanup.expect("nested source cleanup");
            assert!(
                nested_cleanup
                    .depends_on
                    .contains(ignored_cleanup_ids.get("tt/cs/海绵宝宝/.DS_Store").unwrap())
            );
        });
    }

    #[test]
    fn generated_nfo_and_poster_replace_existing_targets_without_target_exists_conflict() {
        futures::executor::block_on(async {
            let backend = MockBackend::new([
                dir("tt/hh"),
                dir("tt/hh/Season 01"),
                file("tt/hh/Season 01/01.mp4"),
                dir("tt/海绵宝宝 (1999) {tmdb-387}"),
                file("tt/海绵宝宝 (1999) {tmdb-387}/tvshow.nfo"),
                file("tt/海绵宝宝 (1999) {tmdb-387}/poster.jpg"),
            ]);
            let scan = ScanResult {
                schema_version: "vidman.scan/v1".into(),
                task_id: uuid::Uuid::now_v7(),
                backend_id: "mock".into(),
                root_path: BackendPath::new("tt/hh").unwrap(),
                complete: true,
                assets: vec![asset(
                    "mock",
                    "tt/hh/Season 01/01.mp4",
                    "mp4",
                    MediaKind::Series,
                )],
                warnings: vec![],
            };
            let mut custom_fields = BTreeMap::new();
            custom_fields.insert("nfo_mode".into(), json!("generate"));
            custom_fields.insert("poster_mode".into(), json!("generate"));
            let metadata = MetadataDraft {
                schema_version: "vidman.metadata/v1".into(),
                media_type: MediaKind::Series,
                title: "海绵宝宝".into(),
                original_title: None,
                year: Some(1999),
                release_date: None,
                overview: None,
                genres: vec![],
                tmdb_id: Some(387),
                imdb_id: None,
                language: None,
                poster: Some("https://image.tmdb.org/t/p/original/poster.jpg".into()),
                episodes: vec![],
                custom_fields,
                nfo_xml: Some("<tvshow/>".into()),
            };

            let plan = build_organize_plan(&backend, &scan, &metadata, &NamingOptions::default())
                .await
                .unwrap();

            assert!(!plan.conflicts.iter().any(|conflict| {
                conflict.get("reason").and_then(Value::as_str) == Some("target_exists")
            }));
            assert!(plan.operations.iter().any(|operation| {
                operation.operation_type == OperationType::DeletePermanently
                    && operation.parameters.get("scope").and_then(Value::as_str)
                        == Some("replace_generated_metadata_asset")
                    && operation
                        .source
                        .as_ref()
                        .is_some_and(|source| source.path.as_str().ends_with("/tvshow.nfo"))
            }));
            assert!(plan.operations.iter().any(|operation| {
                operation.operation_type == OperationType::DeletePermanently
                    && operation.parameters.get("scope").and_then(Value::as_str)
                        == Some("replace_generated_metadata_asset")
                    && operation
                        .source
                        .as_ref()
                        .is_some_and(|source| source.path.as_str().ends_with("/poster.jpg"))
            }));
        });
    }

    struct MockBackend {
        entries: BTreeMap<BackendPath, ObjectMetadata>,
        capabilities: StorageCapabilities,
    }

    impl MockBackend {
        fn new(entries: impl IntoIterator<Item = ObjectMetadata>) -> Self {
            Self {
                entries: entries
                    .into_iter()
                    .map(|entry| (entry.path.clone(), entry))
                    .collect(),
                capabilities: StorageCapabilities::local(),
            }
        }
    }

    #[async_trait]
    impl StorageBackend for MockBackend {
        fn backend_id(&self) -> &str {
            "mock"
        }

        fn capabilities(&self) -> &StorageCapabilities {
            &self.capabilities
        }

        async fn stat(&self, path: &BackendPath) -> Result<Option<ObjectMetadata>, VidmanError> {
            Ok(self.entries.get(path).cloned())
        }

        fn list<'a>(
            &'a self,
            _path: &'a BackendPath,
            _options: ListOptions,
        ) -> BoxStream<'a, Result<ListPage, VidmanError>> {
            stream::empty().boxed()
        }

        async fn mkdir_all(
            &self,
            _path: &BackendPath,
            _precondition: vidman_storage::WritePrecondition,
        ) -> Result<vidman_domain::OperationResult, VidmanError> {
            unimplemented!()
        }

        async fn move_path(
            &self,
            _source: &BackendPath,
            _target: &BackendPath,
            _overwrite: bool,
            _precondition: vidman_storage::WritePrecondition,
        ) -> Result<vidman_domain::OperationResult, VidmanError> {
            unimplemented!()
        }

        async fn copy_path(
            &self,
            _source: &BackendPath,
            _target: &BackendPath,
            _overwrite: bool,
            _precondition: vidman_storage::WritePrecondition,
        ) -> Result<vidman_domain::OperationResult, VidmanError> {
            unimplemented!()
        }

        async fn move_to_trash(
            &self,
            _source: &BackendPath,
            _trash_target: &BackendPath,
            _precondition: vidman_storage::WritePrecondition,
        ) -> Result<vidman_domain::OperationResult, VidmanError> {
            unimplemented!()
        }

        async fn delete_permanently(
            &self,
            _path: &BackendPath,
            _precondition: vidman_storage::WritePrecondition,
        ) -> Result<vidman_domain::OperationResult, VidmanError> {
            unimplemented!()
        }

        async fn read_small(
            &self,
            _path: &BackendPath,
            _max_bytes: usize,
        ) -> Result<Vec<u8>, VidmanError> {
            unimplemented!()
        }

        async fn write_small(
            &self,
            _path: &BackendPath,
            _bytes: &[u8],
            _precondition: vidman_storage::WritePrecondition,
        ) -> Result<vidman_domain::OperationResult, VidmanError> {
            unimplemented!()
        }
    }

    fn file(path: &str) -> ObjectMetadata {
        metadata(path, ObjectType::File)
    }

    fn dir(path: &str) -> ObjectMetadata {
        metadata(path, ObjectType::Directory)
    }

    fn metadata(path: &str, object_type: ObjectType) -> ObjectMetadata {
        ObjectMetadata {
            object_type,
            path: BackendPath::new(path).unwrap(),
            size: if object_type == ObjectType::Directory {
                0
            } else {
                10
            },
            modified_at: Some(Utc::now()),
            etag: None,
            quick_hash: None,
            backend_revision: None,
        }
    }

    fn asset(backend_id: &str, path: &str, extension: &str, media_kind: MediaKind) -> ScannedAsset {
        let path = BackendPath::new(path).unwrap();
        let file_name = path.file_name().unwrap().to_owned();
        ScannedAsset {
            id: stable_asset_id(backend_id, &path),
            path,
            file_name: file_name.clone(),
            extension: extension.into(),
            snapshot: metadata(&file_name, ObjectType::File).snapshot(),
            parsed: parse_filename(&file_name),
            media_kind,
        }
    }
}
