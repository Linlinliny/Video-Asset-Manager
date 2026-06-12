mod error;
mod media;
mod naming;
mod path;
mod pattern;
mod plan;
mod rename;

pub use error::{ErrorCode, VidmanError};
pub use media::infer_season_from_dir;
pub use media::is_weak_episode_file;
pub use media::{
    EpisodeMetadata, MediaInspectionMode, MediaKind, MetadataDraft, ObjectSnapshot, ObjectType,
    ParsedName, ScanResult, ScannedAsset, VersionTags,
};
pub use naming::{NamingOptions, NamingResult, render_target_path, sanitize_component};
pub use path::BackendPath;
pub use pattern::parse_filename;
pub use plan::{
    Confirmation, ExecutionSummary, ObjectRef, Operation, OperationResult, OperationStatus,
    OperationType, Plan, PlanContent, PlanStatus, ReverseOperation, WorkGroup, WorkGroupStatus,
};
pub use rename::{RenameRule, apply_rename_rules, natural_cmp};
