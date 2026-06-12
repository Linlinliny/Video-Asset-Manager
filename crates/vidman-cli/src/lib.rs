use chrono::Utc;
use clap::{Args, Parser, Subcommand, ValueEnum, error::ErrorKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub mod tmdb;
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use uuid::Uuid;
use vidman_application::{apply_plan, build_organize_plan, build_rename_plan, scan_backend};
use vidman_config::{AppConfig, AppPaths};
use vidman_contracts::{CliFailure, CliSuccess, ErrorDto, EventDto};
use vidman_domain::{
    BackendPath, ErrorCode, MediaInspectionMode, MediaKind, MetadataDraft, NamingOptions,
    OperationStatus, OperationType, Plan, PlanStatus, RenameRule, VidmanError, WorkGroupStatus,
};
use vidman_local::LocalBackend;
use vidman_media::Ffprobe;
use vidman_metadata::{load_metadata_file, load_nfo};
use vidman_persistence::{PersistenceCapabilities, PlanIndex};

static LANGUAGE_PREFERENCE: Mutex<Option<String>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputMode {
    Human,
    Json,
    Ndjson,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum RenameSortArg {
    Natural,
    Modified,
    Created,
    Size,
    Directory,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum MediaInspectionModeArg {
    Quick,
    Detailed,
    Auto,
}

impl From<MediaInspectionModeArg> for MediaInspectionMode {
    fn from(value: MediaInspectionModeArg) -> Self {
        match value {
            MediaInspectionModeArg::Quick => MediaInspectionMode::Quick,
            MediaInspectionModeArg::Detailed => MediaInspectionMode::Detailed,
            MediaInspectionModeArg::Auto => MediaInspectionMode::Auto,
        }
    }
}

/// Parse a media type string (canonical or Chinese alias) into MediaKind.
/// Returns None for "auto".
fn parse_media_kind_arg(value: &str) -> Option<MediaKind> {
    if value.eq_ignore_ascii_case("auto") {
        return None;
    }
    parse_media_kind(value).ok()
}

#[derive(Debug, Parser)]
#[command(
    name = "vidman",
    version,
    about = "Plan-first video asset manager",
    long_about = "A plan-first video asset manager. Metadata from TMDB is subject to TMDB terms; this local milestone supports offline/manual metadata."
)]
struct Cli {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[arg(long, global = true, value_enum, default_value = "human")]
    output: OutputMode,
    #[arg(long, global = true)]
    non_interactive: bool,
    #[arg(long, global = true)]
    request_id: Option<Uuid>,
    #[arg(long, global = true, default_value = "system")]
    language: String,
    #[arg(long, global = true, default_value = "auto")]
    color: String,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    Init(InitArgs),
    Scan(PathArgs),
    Search(SearchArgs),
    Organize(OrganizeArgs),
    Rename(RenameArgs),
    Inspect(InspectArgs),
    Plan {
        #[command(subcommand)]
        command: PlanCommand,
    },
    Apply(ApplyArgs),
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
    Logs {
        #[command(subcommand)]
        command: LogsCommand,
    },
    Database {
        #[command(subcommand)]
        command: DatabaseCommand,
    },
    Server,
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },
}

#[derive(Debug, Args)]
struct InitArgs {
    #[arg(long)]
    offline: bool,
    #[arg(long)]
    skip_webdav: bool,
}

#[derive(Debug, Args)]
struct PathArgs {
    path: Option<PathBuf>,
    #[arg(long = "path")]
    path_option: Option<PathBuf>,
    #[arg(long)]
    full_scan: bool,
    #[arg(long, default_value = "auto")]
    media_type: String,
}

#[derive(Debug, Args)]
struct SearchArgs {
    query: Option<String>,
    #[arg(long)]
    tmdb_id: Option<u64>,
    #[arg(long)]
    imdb_id: Option<String>,
    #[arg(long, default_value_t = 5)]
    limit: usize,
}

#[derive(Debug, Args)]
struct OrganizeArgs {
    path: Option<PathBuf>,
    #[arg(long = "path")]
    path_option: Option<PathBuf>,
    #[arg(long)]
    offline: bool,
    #[arg(long)]
    plan_only: bool,
    #[arg(long)]
    metadata_file: Option<PathBuf>,
    #[arg(long)]
    nfo: Option<PathBuf>,
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    year: Option<u16>,
    #[arg(long, default_value = "auto")]
    media_type: String,
    #[arg(long)]
    tmdb_id: Option<u64>,
    #[arg(long)]
    simple_naming: bool,
    #[arg(long, conflicts_with = "no_inspect_media")]
    inspect_media: bool,
    #[arg(long, conflicts_with = "inspect_media")]
    no_inspect_media: bool,
    #[arg(long, value_enum)]
    media_inspection: Option<MediaInspectionModeArg>,
}

#[derive(Debug, Args)]
struct RenameArgs {
    path: Option<PathBuf>,
    #[arg(long = "path")]
    path_option: Option<PathBuf>,
    #[arg(long)]
    find: Option<String>,
    #[arg(long)]
    replace: Option<String>,
    #[arg(long)]
    regex: Option<String>,
    #[arg(long)]
    replacement: Option<String>,
    #[arg(long)]
    prefix: Option<String>,
    #[arg(long)]
    suffix: Option<String>,
    #[arg(long)]
    sequence: Option<String>,
    #[arg(long, default_value_t = 1)]
    start: i64,
    #[arg(long, default_value_t = 1)]
    step: i64,
    #[arg(long, default_value_t = 2)]
    padding: usize,
    #[arg(long, value_enum, default_value = "natural")]
    sort: RenameSortArg,
    #[arg(long)]
    filter: Option<String>,
    #[arg(long)]
    recursive: bool,
    #[arg(long)]
    case_sensitive: bool,
    #[arg(long)]
    plan_only: bool,
}

#[derive(Debug, Args)]
struct InspectArgs {
    path: Option<PathBuf>,
    #[arg(long)]
    recursive: bool,
    #[arg(long)]
    refresh: bool,
}

#[derive(Debug, Subcommand)]
enum PlanCommand {
    Show {
        plan: String,
    },
    Validate {
        plan: String,
    },
    Export {
        plan: String,
        #[arg(long)]
        to: PathBuf,
    },
    Import {
        path: PathBuf,
    },
    Confirm {
        plan: String,
    },
    Cleanup,
}

#[derive(Debug, Args)]
struct ApplyArgs {
    plan: String,
    #[arg(long)]
    confirmation_token: Option<String>,
    #[arg(long)]
    idempotency_key: Option<String>,
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    Show,
    Validate { path: Option<PathBuf> },
    Get { key: String },
    Set { key: String, value: String },
    Backups,
}

#[derive(Debug, Subcommand)]
enum CacheCommand {
    Status,
    Clear { target: Option<String> },
    Prune { target: Option<String> },
}

#[derive(Debug, Subcommand)]
enum LogsCommand {
    Show,
    Tail,
    Export { path: PathBuf },
    Clear,
}

#[derive(Debug, Subcommand)]
enum DatabaseCommand {
    Status,
    Check,
    Backup,
    Backups,
    Prune,
}

#[derive(Debug, Subcommand)]
enum McpCommand {
    Serve,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct LocalState {
    schema_version: String,
    plans: BTreeMap<String, PlanRecord>,
    backends: BTreeMap<String, BackendRecord>,
    idempotency: BTreeMap<String, IdempotencyRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlanRecord {
    path: PathBuf,
    backend_id: String,
    content_digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackendRecord {
    backend_type: String,
    root: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IdempotencyRecord {
    plan_id: Uuid,
    request_digest: String,
    result: Value,
}

pub fn run_main() -> i32 {
    let args = normalize_args(env::args_os().collect());
    let fallback_output = output_mode_from_args(&args);
    let fallback_request_id = request_id_from_args(&args).unwrap_or_else(Uuid::now_v7);
    let fallback_command = command_name_from_args(&args);
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => {
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                let _ = error.print();
                return 0;
            }
            let message = error
                .to_string()
                .lines()
                .next()
                .unwrap_or("invalid command line")
                .to_string();
            let error = VidmanError::new(ErrorCode::InvalidInput, message);
            emit_failure(
                fallback_output,
                &fallback_command,
                fallback_request_id,
                &error,
            );
            return error.code.exit_code();
        }
    };
    set_language_preference(&cli.language);
    let request_id = cli.request_id.unwrap_or_else(Uuid::now_v7);
    let command_name = command_name(cli.command.as_ref());
    let output = cli.output;
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(VidmanError::from)
        .and_then(|runtime| runtime.block_on(run(cli, request_id)))
    {
        Ok(result) => {
            emit_success(output, command_name, request_id, result);
            0
        }
        Err(error) => {
            emit_failure(output, command_name, request_id, &error);
            error.code.exit_code()
        }
    }
}

async fn run(cli: Cli, _request_id: Uuid) -> Result<Value, VidmanError> {
    let layout = AppLayout::discover(cli.config.as_deref())?;
    match cli.command {
        None => {
            organize(
                &layout,
                OrganizeArgs {
                    path: None,
                    path_option: None,
                    offline: true,
                    plan_only: false,
                    metadata_file: None,
                    nfo: None,
                    title: None,
                    year: None,
                    media_type: "auto".to_string(),
                    tmdb_id: None,
                    simple_naming: false,
                    inspect_media: false,
                    no_inspect_media: false,
                    media_inspection: Some(MediaInspectionModeArg::Auto),
                },
                cli.non_interactive,
            )
            .await
        }
        Some(Command::Init(args)) => init(&layout, args),
        Some(Command::Scan(args)) => scan(&layout, args).await,
        Some(Command::Search(args)) => search(&layout, args),
        Some(Command::Organize(args)) => organize(&layout, args, cli.non_interactive).await,
        Some(Command::Rename(args)) => rename(&layout, args, cli.non_interactive).await,
        Some(Command::Inspect(args)) => inspect(args).await,
        Some(Command::Plan { command }) => {
            plan_command(&layout, command, cli.non_interactive).await
        }
        Some(Command::Apply(args)) => apply(&layout, args, cli.non_interactive).await,
        Some(Command::Config { command }) => config_command(&layout, command),
        Some(Command::Cache { command }) => cache_command(&layout, command),
        Some(Command::Logs { command }) => logs_command(&layout, command),
        Some(Command::Database { command }) => database_command(&layout, command),
        Some(Command::Server) | Some(Command::Mcp { .. }) => Err(VidmanError::new(
            ErrorCode::UnsupportedCapability,
            "server and MCP are scheduled after the local CLI vertical slice",
        )),
    }
}

fn init(layout: &AppLayout, args: InitArgs) -> Result<Value, VidmanError> {
    layout.ensure()?;
    if !layout.config_file.exists() {
        let paths = layout.config_paths();
        let mut config = vidman_config::initialize(&paths, false).map_err(map_config_error)?;
        if args.offline {
            config
                .set("metadata.allow_offline", "true")
                .map_err(map_config_error)?;
            config.save().map_err(map_config_error)?;
        }
    }
    Ok(json!({
        "initialized": true,
        "config": layout.config_file,
        "offline": args.offline,
        "webdav_skipped": args.skip_webdav,
        "ffprobe": "bundled",
    }))
}

async fn scan(_layout: &AppLayout, args: PathArgs) -> Result<Value, VidmanError> {
    let root = resolve_path(args.path.clone(), args.path_option.clone())?;
    // Path escape validation (SCN-006): ensure resolved path is not above intended root
    if !root.starts_with("/") || root.components().any(|c| c.as_os_str() == "..") {
        return Err(VidmanError::new(
            ErrorCode::PathEscape,
            format!("resolved path {} is outside allowed root", root.display()),
        ));
    }
    let backend = local_backend(&root).await?;
    let result = scan_backend(&backend, BackendPath::root()).await?;
    serde_json::to_value(result)
        .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))
}

fn search(_layout: &AppLayout, args: SearchArgs) -> Result<Value, VidmanError> {
    if args.query.is_none() && args.tmdb_id.is_none() && args.imdb_id.is_none() {
        return Err(VidmanError::new(
            ErrorCode::MissingRequiredInput,
            "query, --tmdb-id, or --imdb-id is required",
        ));
    }
    if args.limit == 0 || args.limit > 20 {
        return Err(VidmanError::new(
            ErrorCode::InvalidInput,
            "search limit must be between 1 and 20",
        ));
    }

    let token = tmdb_token_from_sources(_layout);
    let token = match token {
        Some(t) => t,
        None => {
            return Err(VidmanError::new(
                ErrorCode::CredentialMissing,
                "TMDB search requires VIDMAN_TMDB_TOKEN in the environment",
            ));
        }
    };

    let config = tmdb_config_from_token(token);

    if let Some(query) = &args.query {
        let results = block_on(crate::tmdb::search_multi(query, &config))?;
        let limited: Vec<_> = results.into_iter().take(args.limit).collect();
        return Ok(json!({"provider":"tmdb","results":limited}));
    }
    if let Some(tmdb_id) = args.tmdb_id {
        return Ok(json!({
            "provider":"tmdb",
            "results":[{"media_type":"movie","tmdb_id":tmdb_id,"match_score":1.0}],
            "note":"direct TMDB ID lookup; use organize for full metadata"
        }));
    }
    if let Some(imdb_id) = &args.imdb_id {
        let results = block_on(crate::tmdb::find_by_imdb_id(imdb_id, &config))?;
        let limited: Vec<_> = results.into_iter().take(args.limit).collect();
        return Ok(json!({"provider":"tmdb","source":"imdb_find","results":limited}));
    }
    unreachable!()
}

async fn organize(
    layout: &AppLayout,
    args: OrganizeArgs,
    non_interactive: bool,
) -> Result<Value, VidmanError> {
    layout.ensure()?;
    let root = resolve_path(args.path.clone(), args.path_option.clone())?;
    let backend_root = root.parent().ok_or_else(|| {
        VidmanError::new(
            ErrorCode::InvalidInput,
            "organize path must have a parent directory",
        )
    })?;
    let scan_root = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            VidmanError::new(
                ErrorCode::InvalidInput,
                "organize path must be representable as UTF-8",
            )
        })?;
    let scan_root = BackendPath::new(scan_root)?;
    let backend = local_backend(backend_root).await?;
    let scan = scan_backend(&backend, scan_root).await?;
    if args.metadata_file.is_some() && args.nfo.is_some() {
        return Err(VidmanError::new(
            ErrorCode::InvalidInput,
            "--metadata-file and --nfo are mutually exclusive",
        ));
    }
    let mut metadata = if let Some(path) = args.metadata_file.clone() {
        load_metadata_file(&path)?
    } else if let Some(path) = args.nfo.clone() {
        let media_kind = parse_media_kind_arg(&args.media_type).unwrap_or_else(|| {
            scan.assets
                .iter()
                .find(|asset| is_video_extension(&asset.extension))
                .map(|asset| asset.media_kind)
                .filter(|kind| *kind != MediaKind::Unknown)
                .unwrap_or(MediaKind::Movie)
        });
        load_nfo(&path, media_kind)?
    } else {
        metadata_from_args(&scan, &args, non_interactive, layout, &root)?
    };
    // TASK 4: Detail confirmation page after TMDB/metadata selection
    if !non_interactive && metadata.tmdb_id.is_some() {
        if is_language_zh() {
            eprintln!("----- 元数据确认 -----");
        } else {
            eprintln!("----- Metadata Confirmation -----");
        }
        eprintln!("  作品名: {}", metadata.title);
        if let Some(id) = metadata.tmdb_id {
            eprintln!("  TMDB ID: {}", id);
        }
        if let Some(y) = metadata.year {
            eprintln!("  年份: {}", y);
        }
        eprintln!("  类型: {:?}", metadata.media_type);
        if !metadata.genres.is_empty() {
            eprintln!("  类型标签: {}", metadata.genres.join(", "));
        }
        // NFO generation + editable confirmation (poster is downloaded after Plan apply)
        if is_language_zh() {
            // Poster: 3-option choice
            let poster_url = metadata.poster.as_deref().unwrap_or("");
            let has_existing = scan_has_existing_poster(&scan);
            let poster_decision: u8 = if poster_url.is_empty() {
                if has_existing {
                    eprintln!("  海报: 无 TMDB 海报 URL");
                    eprintln!("  1. 使用已有海报");
                    eprintln!("  2. 不需要海报");
                    let choice = prompt_text("选择", "1")?;
                    match choice.trim() {
                        "1" => 2,
                        "2" => 3,
                        _ => 2,
                    }
                } else {
                    eprintln!("  海报: 无 TMDB 海报 URL，且未检测到已有海报");
                    3
                }
            } else {
                if has_existing {
                    eprintln!("  检测到已有海报文件 poster.jpg");
                    eprintln!("  1. 下载 TMDB 海报（覆盖）");
                    eprintln!("  2. 使用已有海报");
                    eprintln!("  3. 不需要海报");
                    let choice = prompt_text("选择", "2")?;
                    choice.trim().parse::<u8>().unwrap_or(2)
                } else {
                    eprintln!("  1. 下载 TMDB 海报");
                    eprintln!("  2. 不需要海报");
                    let choice = prompt_text("选择", "1")?;
                    choice.trim().parse::<u8>().unwrap_or(1)
                }
            };
            // Store poster decision in custom_fields for post-apply download
            if poster_decision == 1 && !poster_url.is_empty() {
                eprintln!("  海报: 将在整理后从 TMDB 下载");
                metadata
                    .custom_fields
                    .insert("poster_download".into(), serde_json::json!(true));
                metadata
                    .custom_fields
                    .insert("poster_mode".into(), serde_json::json!("generate"));
            } else if poster_decision == 2 {
                eprintln!("  海报: 使用已有文件（如有）");
                metadata
                    .custom_fields
                    .insert("poster_download".into(), serde_json::json!(false));
                metadata
                    .custom_fields
                    .insert("poster_mode".into(), serde_json::json!("use_existing"));
            } else {
                eprintln!("  海报: 不下载");
                metadata
                    .custom_fields
                    .insert("poster_download".into(), serde_json::json!(false));
                metadata
                    .custom_fields
                    .insert("poster_mode".into(), serde_json::json!("none"));
            }

            // NFO: 3-option choice (same logic)
            let nfo_file = if matches!(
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
            let has_existing_nfo = scan_has_existing_nfo(&scan, nfo_file);
            let nfo_decision: u8 = if has_existing_nfo {
                eprintln!("  检测到已有 NFO 文件 {}", nfo_file);
                eprintln!("  1. 生成新的 .nfo 文件（覆盖）");
                eprintln!("  2. 使用已有 .nfo 文件");
                eprintln!("  3. 不需要 .nfo 文件");
                let choice = prompt_text("选择", "2")?;
                choice.trim().parse::<u8>().unwrap_or(2)
            } else {
                eprintln!("  1. 生成 .nfo 文件（Kodi 兼容 XML）");
                eprintln!("  2. 不需要 .nfo 文件");
                let choice = prompt_text("选择", "1")?;
                choice.trim().parse::<u8>().unwrap_or(1)
            };
            let gen_nfo = nfo_decision == 1;
            if gen_nfo {
                let nfo_xml = if matches!(
                    metadata.media_type,
                    MediaKind::Series
                        | MediaKind::Anime
                        | MediaKind::Variety
                        | MediaKind::DocumentarySeries
                ) {
                    format!(
                        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<tvshow>
  <title>{}</title>
  <year>{}</year>
  <plot>{}</plot>
  <tmdbid>{}</tmdbid>
  <genre>{}</genre>
</tvshow>"#,
                        metadata.title,
                        metadata.year.map_or(String::new(), |y| y.to_string()),
                        metadata.overview.as_deref().unwrap_or(""),
                        metadata.tmdb_id.map_or(String::new(), |id| id.to_string()),
                        metadata.genres.join(", ")
                    )
                } else {
                    format!(
                        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<movie>
  <title>{}</title>
  <year>{}</year>
  <plot>{}</plot>
  <tmdbid>{}</tmdbid>
  <genre>{}</genre>
</movie>"#,
                        metadata.title,
                        metadata.year.map_or(String::new(), |y| y.to_string()),
                        metadata.overview.as_deref().unwrap_or(""),
                        metadata.tmdb_id.map_or(String::new(), |id| id.to_string()),
                        metadata.genres.join(", ")
                    )
                };
                metadata.nfo_xml = Some(nfo_xml);
                metadata
                    .custom_fields
                    .insert("nfo_mode".into(), serde_json::json!("generate"));
                eprintln!("  NFO: 将生成 .nfo 文件");
            } else if nfo_decision == 2 {
                metadata
                    .custom_fields
                    .insert("nfo_mode".into(), serde_json::json!("use_existing"));
            } else {
                metadata
                    .custom_fields
                    .insert("nfo_mode".into(), serde_json::json!("none"));
                eprintln!("  NFO: 不生成");
            }
            // TASK 6: Editable confirmation — allow modifying fields
            eprintln!("\n----- 可编辑确认 -----");
            eprintln!("选择要修改的字段（输入字段名）或按回车确认：");
            eprintln!("  t = 作品名 (当前: {})", metadata.title);
            eprintln!("  y = 年份 (当前: {:?})", metadata.year);
            eprintln!("  i = TMDB ID (当前: {:?})", metadata.tmdb_id);
            eprintln!("  d = 描述 (当前: {:?})", metadata.overview);
            eprintln!("  g = 类型标签 (当前: {:?})", metadata.genres);
            eprintln!("  回车 = 确认并继续");
            loop {
                let edit_choice = prompt_text("修改字段", "")?;
                if edit_choice.is_empty() {
                    break;
                }
                match edit_choice.trim() {
                    "t" => {
                        metadata.title = prompt_text("新作品名", &metadata.title)?;
                    }
                    "y" => {
                        let y = prompt_text(
                            "新年份",
                            &metadata.year.map_or(String::new(), |v| v.to_string()),
                        )?;
                        metadata.year = y.parse::<u16>().ok();
                    }
                    "i" => {
                        let id_str = prompt_text(
                            "新 TMDB ID",
                            &metadata.tmdb_id.map_or(String::new(), |v| v.to_string()),
                        )?;
                        metadata.tmdb_id = id_str.parse::<u64>().ok();
                    }
                    "d" => {
                        metadata.overview = Some(prompt_text(
                            "新描述",
                            metadata.overview.as_deref().unwrap_or(""),
                        )?);
                    }
                    "g" => {
                        let g = prompt_text("新类型标签（逗号分隔）", &metadata.genres.join(", "))?;
                        metadata.genres = g
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                    _ => {
                        eprintln!("  未知字段: {}", edit_choice);
                        eprintln!(
                            "  可用: t(作品名) y(年份) i(TMDB ID) d(描述) g(类型) 回车(确认)"
                        );
                    }
                }
                // Re-show current values
                eprintln!("  作品名: {}", metadata.title);
                eprintln!("  年份: {:?}", metadata.year);
                eprintln!("  TMDB ID: {:?}", metadata.tmdb_id);
            }
        } else {
            // Poster: 3-option choice
            let poster_url = metadata.poster.as_deref().unwrap_or("");
            let has_existing = scan_has_existing_poster(&scan);
            let poster_decision: u8 = if poster_url.is_empty() {
                if has_existing {
                    eprintln!("  Poster: no TMDB URL");
                    eprintln!("  1. Use existing poster");
                    eprintln!("  2. No poster");
                    let choice = prompt_text("Choose", "1")?;
                    match choice.trim() {
                        "1" => 2,
                        "2" => 3,
                        _ => 2,
                    }
                } else {
                    eprintln!("  Poster: no TMDB URL and no existing poster was found");
                    3
                }
            } else {
                if has_existing {
                    eprintln!("  Found existing poster.jpg");
                    eprintln!("  1. Download TMDB poster (overwrite)");
                    eprintln!("  2. Use existing poster");
                    eprintln!("  3. No poster");
                    let choice = prompt_text("Choose", "2")?;
                    choice.trim().parse::<u8>().unwrap_or(2)
                } else {
                    eprintln!("  1. Download TMDB poster");
                    eprintln!("  2. No poster");
                    let choice = prompt_text("Choose", "1")?;
                    choice.trim().parse::<u8>().unwrap_or(1)
                }
            };
            if poster_decision == 1 && !poster_url.is_empty() {
                eprintln!("  Poster: will download from TMDB after organize");
                metadata
                    .custom_fields
                    .insert("poster_download".into(), serde_json::json!(true));
                metadata
                    .custom_fields
                    .insert("poster_mode".into(), serde_json::json!("generate"));
            } else if poster_decision == 2 {
                eprintln!("  Poster: using existing file (if present)");
                metadata
                    .custom_fields
                    .insert("poster_download".into(), serde_json::json!(false));
                metadata
                    .custom_fields
                    .insert("poster_mode".into(), serde_json::json!("use_existing"));
            } else {
                eprintln!("  Poster: skipped");
                metadata
                    .custom_fields
                    .insert("poster_download".into(), serde_json::json!(false));
                metadata
                    .custom_fields
                    .insert("poster_mode".into(), serde_json::json!("none"));
            }

            // NFO: 3-option choice
            let nfo_file = if matches!(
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
            let has_existing_nfo = scan_has_existing_nfo(&scan, nfo_file);
            let nfo_decision: u8 = if has_existing_nfo {
                eprintln!("  Found existing NFO file: {}", nfo_file);
                eprintln!("  1. Generate new .nfo (overwrite)");
                eprintln!("  2. Use existing .nfo");
                eprintln!("  3. No .nfo");
                let choice = prompt_text("Choose", "2")?;
                choice.trim().parse::<u8>().unwrap_or(2)
            } else {
                eprintln!("  1. Generate .nfo file (Kodi-compatible XML)");
                eprintln!("  2. No .nfo");
                let choice = prompt_text("Choose", "1")?;
                choice.trim().parse::<u8>().unwrap_or(1)
            };
            let gen_nfo = nfo_decision == 1;
            if gen_nfo {
                let nfo_xml = if matches!(
                    metadata.media_type,
                    MediaKind::Series
                        | MediaKind::Anime
                        | MediaKind::Variety
                        | MediaKind::DocumentarySeries
                ) {
                    format!(
                        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<tvshow>
  <title>{}</title>
  <year>{}</year>
  <plot>{}</plot>
  <tmdbid>{}</tmdbid>
  <genre>{}</genre>
</tvshow>"#,
                        metadata.title,
                        metadata.year.map_or(String::new(), |y| y.to_string()),
                        metadata.overview.as_deref().unwrap_or(""),
                        metadata.tmdb_id.map_or(String::new(), |id| id.to_string()),
                        metadata.genres.join(", ")
                    )
                } else {
                    format!(
                        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<movie>
  <title>{}</title>
  <year>{}</year>
  <plot>{}</plot>
  <tmdbid>{}</tmdbid>
  <genre>{}</genre>
</movie>"#,
                        metadata.title,
                        metadata.year.map_or(String::new(), |y| y.to_string()),
                        metadata.overview.as_deref().unwrap_or(""),
                        metadata.tmdb_id.map_or(String::new(), |id| id.to_string()),
                        metadata.genres.join(", ")
                    )
                };
                metadata.nfo_xml = Some(nfo_xml);
                metadata
                    .custom_fields
                    .insert("nfo_mode".into(), serde_json::json!("generate"));
                eprintln!("  NFO: will be generated");
            } else if nfo_decision == 2 {
                metadata
                    .custom_fields
                    .insert("nfo_mode".into(), serde_json::json!("use_existing"));
            } else {
                metadata
                    .custom_fields
                    .insert("nfo_mode".into(), serde_json::json!("none"));
            }
            // Editable confirmation
            eprintln!("\n----- Editable Confirmation -----");
            eprintln!("Select field to edit (enter field code) or press Enter to confirm:");
            eprintln!("  t = Title (current: {})", metadata.title);
            eprintln!("  y = Year (current: {:?})", metadata.year);
            eprintln!("  i = TMDB ID (current: {:?})", metadata.tmdb_id);
            eprintln!("  d = Description (current: {:?})", metadata.overview);
            eprintln!("  g = Genres (current: {:?})", metadata.genres);
            eprintln!("  Enter = confirm and continue");
            loop {
                let edit_choice = prompt_text("Edit field", "")?;
                if edit_choice.is_empty() {
                    break;
                }
                match edit_choice.trim() {
                    "t" => {
                        metadata.title = prompt_text("New title", &metadata.title)?;
                    }
                    "y" => {
                        let y = prompt_text(
                            "New year",
                            &metadata.year.map_or(String::new(), |v| v.to_string()),
                        )?;
                        metadata.year = y.parse::<u16>().ok();
                    }
                    "i" => {
                        let id_str = prompt_text(
                            "New TMDB ID",
                            &metadata.tmdb_id.map_or(String::new(), |v| v.to_string()),
                        )?;
                        metadata.tmdb_id = id_str.parse::<u64>().ok();
                    }
                    "d" => {
                        metadata.overview = Some(prompt_text(
                            "New description",
                            metadata.overview.as_deref().unwrap_or(""),
                        )?);
                    }
                    "g" => {
                        let g = prompt_text(
                            "New genres (comma separated)",
                            &metadata.genres.join(", "),
                        )?;
                        metadata.genres = g
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                    _ => eprintln!("  Unknown field: {}", edit_choice),
                }
                eprintln!("  Title: {}", metadata.title);
                eprintln!("  Year: {:?}", metadata.year);
                eprintln!("  TMDB ID: {:?}", metadata.tmdb_id);
            }
        }
        if is_language_zh() {
            eprintln!("------------------------");
        } else {
            eprintln!("------------------------");
        }
    }

    apply_manual_metadata_overrides(&mut metadata, &args);
    if metadata.title.trim().is_empty() {
        return Err(VidmanError::new(
            ErrorCode::MissingRequiredInput,
            "metadata title is required",
        ));
    }
    metadata.validate().map_err(|message| {
        VidmanError::new(
            ErrorCode::InvalidInput,
            format!("invalid metadata: {message}"),
        )
    })?;
    let inspect_media = resolve_media_inspection_choice(&args, non_interactive)?;
    let scan = if inspect_media.enabled {
        inspect_scan_with_ffprobe(backend_root, &scan, inspect_media.mode, !args.simple_naming)
            .await?
    } else {
        scan
    };
    let naming = NamingOptions {
        detailed: !args.simple_naming,
        ..NamingOptions::default()
    };
    let mut plan = build_organize_plan(&backend, &scan, &metadata, &naming).await?;
    preview_plan(&plan);
    if !plan.conflicts.is_empty() {
        let path = save_plan(layout, backend_root, &plan)?;
        return Err(VidmanError::new(
            ErrorCode::Conflict,
            format!(
                "Plan contains unresolved conflicts; saved to {}",
                path.display()
            ),
        ));
    }
    if non_interactive && !args.plan_only {
        return Err(VidmanError::new(
            ErrorCode::MissingRequiredInput,
            "non-interactive organize cannot confirm execution; use --plan-only, then plan confirm and apply",
        ));
    }
    if !non_interactive && !prompt_yes_no("Confirm metadata, naming, and target paths?", false)? {
        return Err(VidmanError::new(
            ErrorCode::TaskCancelled,
            "organization was cancelled before Plan confirmation",
        ));
    }
    let plan_path = save_plan(layout, backend_root, &plan)?;
    if args.plan_only {
        return Ok(json!({
            "plan_id": plan.id,
            "plan_path": plan_path,
            "status": plan.status,
            "operations": plan.operations.len(),
        }));
    }
    if !prompt_yes_no(
        "Apply this Plan now? Files will be moved without overwrite.",
        false,
    )? {
        return Ok(json!({
            "plan_id": plan.id,
            "plan_path": plan_path,
            "status": plan.status,
            "applied": false,
        }));
    }
    let token = plan.confirm(Utc::now())?;
    write_plan(&plan_path, &plan)?;
    let idempotency_key = Uuid::now_v7().to_string();
    let outcome = match apply_plan(&backend, &mut plan, &token, &idempotency_key).await {
        Ok(outcome) => outcome,
        Err(error) => {
            write_plan(&plan_path, &plan)?;
            return Err(error);
        }
    };
    write_plan(&plan_path, &plan)?;
    record_idempotency(layout, &idempotency_key, plan.id, &outcome)?;

    // REQ-CLI-007: Show per-operation failure reasons on partial/failed
    if plan.status == PlanStatus::Partial || plan.status == PlanStatus::Failed {
        let is_zh = is_language_zh();
        if is_zh {
            eprintln!("执行结果：{:?}  -- 部分操作未能完成：", plan.status);
        } else {
            eprintln!(
                "Execution result: {:?} -- some operations could not complete:",
                plan.status
            );
        }
        for op in &plan.operations {
            if op.status == OperationStatus::Failed || op.status == OperationStatus::Blocked {
                let src = op
                    .source
                    .as_ref()
                    .map(|r| r.path.to_string())
                    .unwrap_or_else(|| "?".into());
                let tgt = op
                    .target
                    .as_ref()
                    .map(|r| r.path.to_string())
                    .unwrap_or_else(|| "?".into());
                let err_msg = op
                    .error
                    .as_ref()
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unknown error".to_string());
                if is_zh {
                    eprintln!("  [{:?}] {} → {}", op.status, src, tgt);
                    eprintln!("    原因: {}", err_msg);
                } else {
                    eprintln!("  [{:?}] {} → {}: {}", op.status, src, tgt, err_msg);
                }
            }
        }
        if is_zh {
            let succeeded = plan.execution.succeeded;
            let failed = plan.execution.failed;
            let blocked = plan.execution.blocked;
            eprintln!("  成功: {}, 失败: {}, 阻塞: {}", succeeded, failed, blocked);
        }
    }

    serde_json::to_value(outcome)
        .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))
}

async fn rename(
    layout: &AppLayout,
    args: RenameArgs,
    non_interactive: bool,
) -> Result<Value, VidmanError> {
    layout.ensure()?;
    let rules = rename_rules(&args)?;
    let root = resolve_path(args.path.clone(), args.path_option.clone())?;
    let backend = local_backend(&root).await?;
    let scan = scan_backend(&backend, BackendPath::root()).await?;
    let options = vidman_application::RenamePlanOptions {
        recursive: args.recursive,
        sort: match args.sort {
            RenameSortArg::Natural => vidman_application::RenameSort::Natural,
            RenameSortArg::Modified => vidman_application::RenameSort::Modified,
            RenameSortArg::Created => vidman_application::RenameSort::Created,
            RenameSortArg::Size => vidman_application::RenameSort::Size,
            RenameSortArg::Directory => vidman_application::RenameSort::Directory,
        },
        filter: args.filter.clone(),
    };
    let mut plan = build_rename_plan(&backend, &scan, &rules, &options).await?;
    preview_plan(&plan);
    if !plan.conflicts.is_empty() {
        let path = save_plan(layout, &root, &plan)?;
        return Err(VidmanError::new(
            ErrorCode::Conflict,
            format!(
                "rename conflicts must be resolved; Plan saved to {}",
                path.display()
            ),
        ));
    }
    if non_interactive && !args.plan_only {
        return Err(VidmanError::new(
            ErrorCode::MissingRequiredInput,
            "non-interactive rename cannot confirm execution; use --plan-only",
        ));
    }
    if !non_interactive && !prompt_yes_no("Confirm the rename preview?", false)? {
        return Err(VidmanError::new(
            ErrorCode::TaskCancelled,
            "rename cancelled",
        ));
    }
    let plan_path = save_plan(layout, &root, &plan)?;
    if args.plan_only {
        return Ok(json!({"plan_id":plan.id,"plan_path":plan_path,"status":plan.status}));
    }
    if !prompt_yes_no("Apply this rename Plan now?", false)? {
        return Ok(json!({"plan_id":plan.id,"plan_path":plan_path,"applied":false}));
    }
    let token = plan.confirm(Utc::now())?;
    write_plan(&plan_path, &plan)?;
    let key = Uuid::now_v7().to_string();
    let outcome = match apply_plan(&backend, &mut plan, &token, &key).await {
        Ok(outcome) => outcome,
        Err(error) => {
            write_plan(&plan_path, &plan)?;
            return Err(error);
        }
    };
    write_plan(&plan_path, &plan)?;
    record_idempotency(layout, &key, plan.id, &outcome)?;
    serde_json::to_value(outcome)
        .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))
}

async fn inspect(args: InspectArgs) -> Result<Value, VidmanError> {
    let root = args
        .path
        .unwrap_or(env::current_dir().map_err(VidmanError::from)?);
    let ffprobe = Ffprobe::discover().await.map_err(VidmanError::from)?;
    let mut paths = Vec::new();
    if root.is_file() {
        paths.push(root);
    } else {
        for entry in std::fs::read_dir(&root).map_err(VidmanError::from)? {
            let entry = entry.map_err(VidmanError::from)?;
            let path = entry.path();
            if path.is_file() && is_video_path(&path) {
                paths.push(path);
            } else if args.recursive && path.is_dir() {
                collect_video_paths(&path, &mut paths)?;
            }
        }
    }
    let mut inspections = Vec::new();
    for path in paths {
        match ffprobe.inspect(&path).await {
            Ok(inspection) => inspections.push(json!({
                "path": path.file_name().and_then(|value| value.to_str()),
                "inspection": inspection,
                "refreshed": args.refresh,
            })),
            Err(error) => inspections.push(json!({
                "path": path.file_name().and_then(|value| value.to_str()),
                "error": {
                    "code": error.code(),
                    "message": error.message(),
                    "retryable": error.retryable(),
                },
            })),
        }
    }
    Ok(json!({"files":inspections}))
}

async fn plan_command(
    layout: &AppLayout,
    command: PlanCommand,
    non_interactive: bool,
) -> Result<Value, VidmanError> {
    layout.ensure()?;
    match command {
        PlanCommand::Show { plan } => {
            let (_, plan) = load_plan(layout, &plan)?;
            serde_json::to_value(plan)
                .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))
        }
        PlanCommand::Validate { plan } => {
            let (path, plan) = load_plan(layout, &plan)?;
            plan.validate(Utc::now())?;
            Ok(json!({"valid":true,"plan_id":plan.id,"path":path}))
        }
        PlanCommand::Export { plan, to } => {
            let (_, plan) = load_plan(layout, &plan)?;
            write_plan(&to, &plan)?;
            Ok(json!({"exported":true,"plan_id":plan.id,"path":to}))
        }
        PlanCommand::Import { path } => {
            let plan = read_plan(&path)?;
            plan.validate(Utc::now())?;
            let target = layout.plans_dir.join(format!("{}.json", plan.id));
            write_plan(&target, &plan)?;
            PlanIndex::open(&layout.data_dir)
                .and_then(|index| index.register(plan.id, &target, plan.content_digest.clone()))
                .map_err(map_persistence_error)?;
            let mut state = load_state(layout)?;
            state.plans.insert(
                plan.id.to_string(),
                PlanRecord {
                    path: target.clone(),
                    backend_id: plan.backend_id.clone(),
                    content_digest: plan.content_digest.clone(),
                },
            );
            save_state(layout, &state)?;
            Ok(json!({"imported":true,"plan_id":plan.id,"path":target}))
        }
        PlanCommand::Confirm { plan } => {
            if non_interactive {
                return Err(VidmanError::new(
                    ErrorCode::MissingRequiredInput,
                    "Plan confirmation requires an interactive user decision",
                ));
            }
            let (path, mut plan) = load_plan(layout, &plan)?;
            preview_plan(&plan);
            if !prompt_yes_no("Confirm this exact Plan and warning set?", false)? {
                return Err(VidmanError::new(
                    ErrorCode::TaskCancelled,
                    "Plan confirmation cancelled",
                ));
            }
            let token = plan.confirm(Utc::now())?;
            write_plan(&path, &plan)?;
            Ok(json!({
                "plan_id": plan.id,
                "confirmation_token": token,
                "token_expires_at": plan.confirmation.as_ref().map(|value| value.token_expires_at),
            }))
        }
        PlanCommand::Cleanup => Err(VidmanError::new(
            ErrorCode::UnsupportedCapability,
            "Plan cleanup requires selection filters and dedicated confirmation and is not yet enabled",
        )),
    }
}

async fn apply(
    layout: &AppLayout,
    args: ApplyArgs,
    non_interactive: bool,
) -> Result<Value, VidmanError> {
    layout.ensure()?;
    let (plan_path, mut plan) = load_plan(layout, &args.plan)?;
    let mut state = load_state(layout)?;
    let backend_record = state.backends.get(&plan.backend_id).ok_or_else(|| {
        VidmanError::new(
            ErrorCode::ConfigurationInvalid,
            "the Plan local backend root is not registered on this machine",
        )
    })?;
    let backend = local_backend(&backend_record.root).await?;

    let key = match args.idempotency_key {
        Some(key) if !key.trim().is_empty() => key,
        _ if non_interactive => {
            return Err(VidmanError::new(
                ErrorCode::MissingRequiredInput,
                "--idempotency-key is required in non-interactive mode",
            ));
        }
        _ => Uuid::now_v7().to_string(),
    };
    let request_digest = format!("{}:{}", plan.id, plan.content_digest);
    if let Some(existing) = state.idempotency.get(&key) {
        if existing.plan_id != plan.id || existing.request_digest != request_digest {
            return Err(VidmanError::new(
                ErrorCode::IdempotencyConflict,
                "idempotency key was already used for a different request",
            ));
        }
        return Ok(existing.result.clone());
    }

    let token = match args.confirmation_token {
        Some(token) => token,
        None if non_interactive => {
            return Err(VidmanError::new(
                ErrorCode::MissingRequiredInput,
                "--confirmation-token is required in non-interactive mode",
            ));
        }
        None => {
            preview_plan(&plan);
            if !prompt_yes_no("Confirm metadata, targets, conflicts, and warnings?", false)?
                || !prompt_yes_no("Apply this Plan now?", false)?
            {
                return Err(VidmanError::new(
                    ErrorCode::TaskCancelled,
                    "apply cancelled",
                ));
            }
            plan.confirm(Utc::now())?
        }
    };
    write_plan(&plan_path, &plan)?;
    let outcome = match apply_plan(&backend, &mut plan, &token, &key).await {
        Ok(outcome) => outcome,
        Err(error) => {
            write_plan(&plan_path, &plan)?;
            return Err(error);
        }
    };
    write_plan(&plan_path, &plan)?;
    let result = serde_json::to_value(outcome)
        .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))?;
    state.idempotency.insert(
        key,
        IdempotencyRecord {
            plan_id: plan.id,
            request_digest,
            result: result.clone(),
        },
    );
    save_state(layout, &state)?;
    Ok(result)
}

fn config_command(layout: &AppLayout, command: ConfigCommand) -> Result<Value, VidmanError> {
    match command {
        ConfigCommand::Show => {
            let config = AppConfig::load(&layout.config_file).map_err(map_config_error)?;
            Ok(json!({
                "path": layout.config_file,
                "toml": config.show_redacted(),
                "warnings": config.warnings().iter().map(|warning| json!({
                    "path": warning.path,
                    "message": warning.message,
                })).collect::<Vec<_>>(),
            }))
        }
        ConfigCommand::Validate { path } => {
            let path = path.unwrap_or_else(|| layout.config_file.clone());
            let report = AppConfig::validate_path(&path).map_err(map_config_error)?;
            Ok(json!({
                "valid": true,
                "path": path,
                "schema": report.schema,
                "writable": report.writable,
                "warnings": report.warnings.iter().map(|warning| json!({
                    "path": warning.path,
                    "message": warning.message,
                })).collect::<Vec<_>>(),
            }))
        }
        ConfigCommand::Get { key } => {
            let config = AppConfig::load(&layout.config_file).map_err(map_config_error)?;
            Ok(json!({"key":key,"value":config.get_redacted(&key).map_err(map_config_error)?}))
        }
        ConfigCommand::Set { key, value } => {
            let mut config = AppConfig::load(&layout.config_file).map_err(map_config_error)?;
            config.set(&key, &value).map_err(map_config_error)?;
            config.save().map_err(map_config_error)?;
            Ok(
                json!({"updated":true,"key":key,"value":config.get_redacted(&key).map_err(map_config_error)?}),
            )
        }
        ConfigCommand::Backups => {
            let backup = layout.config_file.with_extension("toml.bak");
            Ok(json!({"backups": if backup.exists() { vec![backup] } else { Vec::new() }}))
        }
    }
}

fn cache_command(layout: &AppLayout, command: CacheCommand) -> Result<Value, VidmanError> {
    layout.ensure()?;
    match command {
        CacheCommand::Status => Ok(json!({
            "path": layout.cache_dir,
            "bytes": directory_size(&layout.cache_dir)?,
        })),
        CacheCommand::Prune { .. } => Ok(json!({"pruned":0})),
        CacheCommand::Clear { .. } => Err(VidmanError::new(
            ErrorCode::UnsupportedCapability,
            "cache clearing requires a dedicated administrative confirmation",
        )),
    }
}

fn logs_command(layout: &AppLayout, command: LogsCommand) -> Result<Value, VidmanError> {
    layout.ensure()?;
    match command {
        LogsCommand::Show => Ok(json!({"path":layout.logs_dir,"files":[] })),
        LogsCommand::Tail => Err(VidmanError::new(
            ErrorCode::UnsupportedCapability,
            "no persistent log stream exists yet",
        )),
        LogsCommand::Export { path } => {
            atomic_write(
                &path,
                b"vidman diagnostic log export\n(no persistent logs)\n",
            )?;
            Ok(json!({"exported":true,"path":path}))
        }
        LogsCommand::Clear => Err(VidmanError::new(
            ErrorCode::UnsupportedCapability,
            "log clearing requires a dedicated administrative confirmation",
        )),
    }
}

fn database_command(layout: &AppLayout, command: DatabaseCommand) -> Result<Value, VidmanError> {
    match command {
        DatabaseCommand::Status => Ok(json!({
            "available": false,
            "mode": "json_local_index",
            "reason": "SQLite/SQLx is scheduled after this local CLI vertical slice",
            "state_path": layout.state_file,
            "capabilities": PersistenceCapabilities::local_json_indexes(),
        })),
        DatabaseCommand::Check => {
            let _ = load_state(layout)?;
            Ok(json!({"valid":true,"mode":"json_local_index"}))
        }
        _ => Err(VidmanError::new(
            ErrorCode::DatabaseUnavailable,
            "SQLite database administration is not available in this milestone",
        )),
    }
}

fn metadata_from_args(
    scan: &vidman_domain::ScanResult,
    args: &OrganizeArgs,
    non_interactive: bool,
    layout: &AppLayout,
    root: &std::path::Path,
) -> Result<MetadataDraft, VidmanError> {
    let first_video = scan
        .assets
        .iter()
        .find(|asset| is_video_extension(&asset.extension))
        .ok_or_else(|| VidmanError::new(ErrorCode::NotFound, "no video file found"))?;
    let dir_name = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let parsed_title = scan
        .assets
        .iter()
        .filter(|asset| is_video_extension(&asset.extension))
        .find_map(|asset| {
            asset
                .parsed
                .title
                .as_deref()
                .filter(|t| !t.is_empty())
                .map(|t| t.to_string())
        });
    let inferred_title = parsed_title.clone().unwrap_or_else(|| dir_name.clone());
    let video_count = scan
        .assets
        .iter()
        .filter(|asset| is_video_extension(&asset.extension))
        .count();
    let media_type = match parse_media_kind_arg(&args.media_type) {
        Some(kind) => kind,
        None if non_interactive => {
            return Err(VidmanError::new(
                ErrorCode::MissingRequiredInput,
                "--media-type is required in non-interactive mode",
            ));
        }
        None => {
            let inferred_type = if video_count > 1 {
                MediaKind::Series
            } else {
                MediaKind::Movie
            };
            let inferred_str = if video_count > 1 { "series" } else { "movie" };
            if is_language_zh() {
                eprintln!("文件统计: {} 个视频文件", video_count);
                if video_count > 1 {
                    eprintln!("自动推断类型: 剧集（多文件）");
                } else {
                    eprintln!("自动推断类型: 电影（单文件）");
                }
            } else {
                eprintln!("File count: {} video(s)", video_count);
                eprintln!(
                    "Auto-inferred type: {}",
                    if video_count > 1 {
                        "series (multi-file)"
                    } else {
                        "movie (single file)"
                    }
                );
            }
            // [y/n] confirmation first
            let confirmed = if is_language_zh() {
                prompt_yes_no("确认自动推断的类型?", true)?
            } else {
                prompt_yes_no("Confirm auto-inferred type?", true)?
            };
            if !confirmed {
                // User rejected — show 4-option menu
                if is_language_zh() {
                    eprintln!("选择作品类型：");
                    eprintln!("  1) movie / 电影");
                    eprintln!("  2) series / 剧集（含综艺/动漫/纪录片）");
                    eprintln!("  3) personal-movie / 个人视频（电影）");
                    eprintln!("  4) personal-series / 个人视频（剧集）");
                    let default_num = if video_count > 1 { "2" } else { "1" };
                    let input = prompt_text("输入编号", default_num)?;
                    let parsed = match input.trim() {
                        "1" => "movie",
                        "2" => "series",
                        "3" => "personal",
                        "4" => "personal",
                        _ => inferred_str,
                    };
                    parse_media_kind(parsed)?
                } else {
                    eprintln!("Select type:");
                    eprintln!("  1) movie / 电影");
                    eprintln!("  2) series / 剧集（含综艺/动漫/纪录片）");
                    eprintln!("  3) personal-movie / 个人视频（电影）");
                    eprintln!("  4) personal-series / 个人视频（剧集）");
                    let default_num = if video_count > 1 { "2" } else { "1" };
                    let input = prompt_text("Enter number", default_num)?;
                    let parsed = match input.trim() {
                        "1" => "movie",
                        "2" => "series",
                        "3" => "personal",
                        "4" => "personal",
                        _ => inferred_str,
                    };
                    parse_media_kind(parsed)?
                }
            } else {
                inferred_type
            }
        }
    };
    if args.title.is_none() && non_interactive {
        return Err(VidmanError::new(
            ErrorCode::MissingRequiredInput,
            "--title or --metadata-file is required in non-interactive mode",
        ));
    }

    let mut search_title = args.title.clone().unwrap_or_else(|| inferred_title.clone());

    if args.title.is_none() && !non_interactive {
        loop {
            match prompt_metadata_source_choice(parsed_title.as_deref())? {
                MetadataSourceChoice::UseParsedTitle => {
                    search_title = inferred_title.clone();
                    break;
                }
                MetadataSourceChoice::EnterDifferentTitle => {
                    search_title = prompt_text("Title", &search_title)?;
                    break;
                }
                MetadataSourceChoice::CustomMetadata => {
                    if let Some(draft) =
                        prompt_custom_metadata_draft(media_type, &search_title, layout, root)?
                    {
                        return Ok(draft);
                    }
                }
            }
        }
    }

    if matches!(media_type, MediaKind::Personal) && !search_title.trim().is_empty() {
        return Ok(build_metadata_draft(
            media_type,
            search_title,
            args.year.or(first_video.parsed.year),
            args.tmdb_id,
            None,
        ));
    }

    let mut final_tmdb_id: Option<u64> = None;
    let mut final_poster_url: Option<String> = None;
    let mut media_type_override: Option<MediaKind> = None;
    let mut year_override: Option<u16> = None;
    let mut selected_title: Option<String> = None;
    let mut tmdb_token = tmdb_token_from_sources(layout);

    loop {
        let token = match tmdb_token.clone() {
            Some(token) => token,
            None => match prompt_tmdb_token_for_current_task(layout, non_interactive)? {
                Some(token) => {
                    tmdb_token = Some(token.clone());
                    token
                }
                None => {
                    if non_interactive {
                        return Err(VidmanError::new(
                            ErrorCode::CredentialMissing,
                            "TMDB API Key / Token is required for online search in non-interactive mode",
                        ));
                    }
                    if is_language_zh() {
                        eprintln!("未输入 TMDB API Key / Token，请重新选择元数据来源。");
                    } else {
                        eprintln!(
                            "No TMDB API Key / Token was entered. Choose the metadata source again."
                        );
                    }
                    match prompt_metadata_source_choice(parsed_title.as_deref())? {
                        MetadataSourceChoice::UseParsedTitle => {
                            search_title = inferred_title.clone();
                        }
                        MetadataSourceChoice::EnterDifferentTitle => {
                            search_title = prompt_text(
                                if is_language_zh() {
                                    "作品名"
                                } else {
                                    "Title"
                                },
                                &search_title,
                            )?;
                        }
                        MetadataSourceChoice::CustomMetadata => {
                            if let Some(draft) = prompt_custom_metadata_draft(
                                media_type,
                                &search_title,
                                layout,
                                root,
                            )? {
                                return Ok(draft);
                            }
                        }
                    }
                    continue;
                }
            },
        };

        let tmdb_config = tmdb_config_from_token(token);
        let query = search_title.trim();
        if query.is_empty() {
            if non_interactive {
                return Err(VidmanError::new(
                    ErrorCode::MissingRequiredInput,
                    "--title is required for TMDB search in non-interactive mode",
                ));
            }
            search_title = prompt_text("Title", &inferred_title)?;
            continue;
        }

        if is_language_zh() {
            eprintln!("正在从 TMDB 搜索「{}」...", query);
        } else {
            eprintln!("TMDB search for '{}'...", query);
        }
        let results = match block_on(crate::tmdb::search_multi(query, &tmdb_config)) {
            Ok(results) => results,
            Err(error) => {
                if !non_interactive {
                    eprintln!("{}", error.message);
                    if matches!(
                        error.code,
                        ErrorCode::ProviderUnavailable | ErrorCode::CredentialMissing
                    ) {
                        tmdb_token = None;
                        if is_language_zh() {
                            eprintln!("TMDB 凭据不可用，请重新选择元数据来源。");
                        } else {
                            eprintln!(
                                "TMDB credentials are unavailable. Choose the metadata source again."
                            );
                        }
                        match prompt_metadata_source_choice(parsed_title.as_deref())? {
                            MetadataSourceChoice::UseParsedTitle => {
                                search_title = inferred_title.clone();
                            }
                            MetadataSourceChoice::EnterDifferentTitle => {
                                search_title = prompt_text(
                                    if is_language_zh() {
                                        "作品名"
                                    } else {
                                        "Title"
                                    },
                                    &search_title,
                                )?;
                            }
                            MetadataSourceChoice::CustomMetadata => {
                                if let Some(draft) = prompt_custom_metadata_draft(
                                    media_type,
                                    &search_title,
                                    layout,
                                    root,
                                )? {
                                    return Ok(draft);
                                }
                            }
                        }
                    }
                    continue;
                }
                return Err(error);
            }
        };
        if results.is_empty() {
            if is_language_zh() {
                eprintln!("TMDB 未找到「{}」的结果。", query);
            }
            if non_interactive {
                return Err(VidmanError::new(
                    ErrorCode::NotFound,
                    "TMDB search returned no results",
                ));
            }
            continue;
        }

        if is_language_zh() {
            eprintln!("TMDB 搜索结果：");
        } else {
            eprintln!("TMDB search results:");
        }
        for (i, r) in results.iter().enumerate() {
            eprintln!(
                "  {}. {} ({:?}) [{}] score={:.2}",
                i + 1,
                r.title,
                r.year,
                r.media_type,
                r.match_score
            );
        }
        let custom_idx = results.len() + 1;
        if is_language_zh() {
            eprintln!("  {}. [自定义元数据] 跳过 TMDB，手动填写", custom_idx);
        } else {
            eprintln!(
                "  {}. [Custom Metadata] Skip TMDB, enter manually",
                custom_idx
            );
        }
        let mut choice = prompt_text(
            if is_language_zh() {
                "选择候选编号、输入新搜索词、留空使用默认"
            } else {
                "Choose candidate number, enter new search, or leave empty for default"
            },
            "1",
        )?;
        if choice.trim().is_empty() {
            choice = "1".to_string();
        }
        if let Ok(idx) = choice.parse::<usize>() {
            if idx == custom_idx {
                if let Some(draft) =
                    prompt_custom_metadata_draft(media_type, &search_title, layout, root)?
                {
                    return Ok(draft);
                }
                continue;
            }
            if idx > 0 && idx <= results.len() {
                let sel = &results[idx - 1];
                let selected_media_type = if sel.media_type == "tv" {
                    MediaKind::Series
                } else {
                    MediaKind::Movie
                };
                final_title_from_tmdb(
                    sel.title.clone(),
                    sel.poster_url.clone(),
                    sel.year,
                    sel.tmdb_id,
                    selected_media_type,
                    &mut selected_title,
                    &mut final_tmdb_id,
                    &mut final_poster_url,
                    &mut year_override,
                    &mut media_type_override,
                );
                break;
            }
        } else {
            let new_query = choice.trim();
            if !new_query.is_empty() {
                search_title = new_query.to_string();
                continue;
            }
        }
    }

    let year = year_override.or(args.year).or(first_video.parsed.year);
    let tmdb_id = final_tmdb_id.or(args.tmdb_id);
    Ok(build_metadata_draft(
        media_type_override.unwrap_or(media_type),
        final_title_or_default(args.title.clone(), selected_title, search_title),
        year,
        tmdb_id,
        final_poster_url,
    ))
}

fn scan_has_existing_poster(scan: &vidman_domain::ScanResult) -> bool {
    scan.assets.iter().any(|asset| {
        let lower = asset.file_name.to_ascii_lowercase();
        lower == "poster.jpg"
            || lower == "poster.jpeg"
            || lower == "poster.png"
            || lower == "poster.webp"
    })
}

fn scan_has_existing_nfo(scan: &vidman_domain::ScanResult, nfo_file: &str) -> bool {
    scan.assets
        .iter()
        .any(|asset| asset.file_name.eq_ignore_ascii_case(nfo_file))
}

fn final_title_or_default(
    explicit: Option<String>,
    selected_title: Option<String>,
    search_title: String,
) -> String {
    explicit.or(selected_title).unwrap_or(search_title)
}

fn build_metadata_draft(
    media_type: MediaKind,
    title: String,
    year: Option<u16>,
    tmdb_id: Option<u64>,
    poster: Option<String>,
) -> MetadataDraft {
    MetadataDraft {
        schema_version: "vidman.metadata/v1".into(),
        media_type,
        title,
        original_title: None,
        year,
        release_date: None,
        overview: None,
        genres: vec![],
        tmdb_id,
        imdb_id: None,
        language: None,
        poster,
        episodes: vec![],
        custom_fields: BTreeMap::new(),
        nfo_xml: None,
    }
}

fn final_title_from_tmdb(
    title: String,
    poster: Option<String>,
    year: Option<u16>,
    tmdb_id: u64,
    media_type: MediaKind,
    selected_title: &mut Option<String>,
    final_tmdb_id: &mut Option<u64>,
    final_poster_url: &mut Option<String>,
    year_override: &mut Option<u16>,
    media_type_override: &mut Option<MediaKind>,
) {
    *selected_title = Some(title);
    *final_tmdb_id = Some(tmdb_id);
    *final_poster_url = poster;
    *year_override = year;
    *media_type_override = Some(media_type);
}

#[derive(Debug, Clone, Copy)]
enum MetadataSourceChoice {
    UseParsedTitle,
    EnterDifferentTitle,
    CustomMetadata,
}

fn prompt_metadata_source_choice(
    parsed_title: Option<&str>,
) -> Result<MetadataSourceChoice, VidmanError> {
    let has_parsed = parsed_title.is_some_and(|title| !title.trim().is_empty());
    let inferred_title = parsed_title.unwrap_or_default();
    if is_language_zh() {
        eprintln!("\n已根据文件自动解析作品名，请选择元数据来源：");
        if has_parsed {
            eprintln!("  1. 使用此[{}]搜索 TMDB", inferred_title);
            eprintln!("  2. 输入作品名搜索");
            eprintln!("  3. 自定义元数据（跳过 TMDB）");
        } else {
            eprintln!("  1. 输入作品名搜索");
            eprintln!("  2. 自定义元数据（跳过 TMDB）");
        }
        let choice = prompt_text("选择操作", "1")?;
        Ok(match choice.trim() {
            "3" if has_parsed => MetadataSourceChoice::CustomMetadata,
            "2" if has_parsed => MetadataSourceChoice::EnterDifferentTitle,
            "2" => MetadataSourceChoice::CustomMetadata,
            _ if has_parsed => MetadataSourceChoice::UseParsedTitle,
            _ => MetadataSourceChoice::EnterDifferentTitle,
        })
    } else {
        eprintln!("\nA title was parsed from the files. Choose the metadata source:");
        if has_parsed {
            eprintln!("  1. Use this [{}] to search TMDB", inferred_title);
            eprintln!("  2. Enter a different title");
            eprintln!("  3. Custom metadata (skip TMDB)");
        } else {
            eprintln!("  No reliable title was parsed.");
            eprintln!("  1. Enter title to search");
            eprintln!("  2. Custom metadata (skip TMDB)");
        }
        let choice = prompt_text("Choose", "1")?;
        Ok(match choice.trim() {
            "3" if has_parsed => MetadataSourceChoice::CustomMetadata,
            "2" if has_parsed => MetadataSourceChoice::EnterDifferentTitle,
            "2" => MetadataSourceChoice::CustomMetadata,
            _ if has_parsed => MetadataSourceChoice::UseParsedTitle,
            _ => MetadataSourceChoice::EnterDifferentTitle,
        })
    }
}

#[derive(Debug, Clone, Copy)]
enum CustomMetadataChoice {
    ManualInput,
    FileImport,
}

fn prompt_custom_metadata_choice() -> Result<CustomMetadataChoice, VidmanError> {
    if is_language_zh() {
        eprintln!("  1. 手动输入");
        eprintln!("  2. 文件导入");
        let choice = prompt_text("选择操作", "1")?;
        Ok(match choice.trim() {
            "2" => CustomMetadataChoice::FileImport,
            _ => CustomMetadataChoice::ManualInput,
        })
    } else {
        eprintln!("  1. Manual input");
        eprintln!("  2. File import");
        let choice = prompt_text("Choose", "1")?;
        Ok(match choice.trim() {
            "2" => CustomMetadataChoice::FileImport,
            _ => CustomMetadataChoice::ManualInput,
        })
    }
}

fn prompt_custom_metadata_draft(
    media_type: MediaKind,
    suggested_title: &str,
    layout: &AppLayout,
    root: &Path,
) -> Result<Option<MetadataDraft>, VidmanError> {
    match prompt_custom_metadata_choice()? {
        CustomMetadataChoice::ManualInput => {
            prompt_manual_metadata_draft(media_type, suggested_title).map(Some)
        }
        CustomMetadataChoice::FileImport => {
            let path = prompt_text(
                if is_language_zh() {
                    "文件路径"
                } else {
                    "File path"
                },
                "",
            )?;
            if path.trim().is_empty() {
                return Ok(None);
            }
            let path = PathBuf::from(path.trim());
            match import_metadata_for_organize(&path, media_type, layout, root) {
                Ok(draft) => Ok(Some(draft)),
                Err(error) => {
                    eprintln!("{}", error.message);
                    Ok(None)
                }
            }
        }
    }
}

fn prompt_manual_metadata_draft(
    media_type: MediaKind,
    suggested_title: &str,
) -> Result<MetadataDraft, VidmanError> {
    let title = prompt_text(
        if is_language_zh() {
            "作品名"
        } else {
            "Title"
        },
        suggested_title,
    )?;
    let year = prompt_text(if is_language_zh() { "年份" } else { "Year" }, "")?
        .parse::<u16>()
        .ok();
    let tmdb_id = prompt_text("TMDB ID", "")?.parse::<u64>().ok();
    let overview = {
        let text = prompt_text(
            if is_language_zh() {
                "描述"
            } else {
                "Description"
            },
            "",
        )?;
        (!text.is_empty()).then_some(text)
    };
    let genres = prompt_text(
        if is_language_zh() {
            "类型标签（逗号分隔）"
        } else {
            "Genres (comma separated)"
        },
        "",
    )?
    .split(',')
    .map(|item| item.trim().to_string())
    .filter(|item| !item.is_empty())
    .collect();
    Ok(build_metadata_draft(media_type, title, year, tmdb_id, None)
        .with_overview(overview)
        .with_genres(genres))
}

trait MetadataDraftBuilderExt {
    fn with_overview(self, overview: Option<String>) -> Self;
    fn with_genres(self, genres: Vec<String>) -> Self;
}

impl MetadataDraftBuilderExt for MetadataDraft {
    fn with_overview(mut self, overview: Option<String>) -> Self {
        self.overview = overview;
        self
    }

    fn with_genres(mut self, genres: Vec<String>) -> Self {
        self.genres = genres;
        self
    }
}

#[derive(Debug, Clone, Copy)]
struct MediaInspectionSelection {
    enabled: bool,
    mode: MediaInspectionMode,
}

fn resolve_media_inspection_choice(
    args: &OrganizeArgs,
    non_interactive: bool,
) -> Result<MediaInspectionSelection, VidmanError> {
    let mode = args
        .media_inspection
        .unwrap_or(MediaInspectionModeArg::Auto)
        .into();
    if args.inspect_media {
        return Ok(MediaInspectionSelection {
            enabled: true,
            mode,
        });
    }
    if args.no_inspect_media {
        return Ok(MediaInspectionSelection {
            enabled: false,
            mode,
        });
    }
    if non_interactive {
        return Err(VidmanError::new(
            ErrorCode::MissingRequiredInput,
            "--inspect-media or --no-inspect-media is required in non-interactive mode",
        ));
    }
    let enabled = if is_language_zh() {
        prompt_yes_no("是否使用 ffprobe 检测媒体规格并加入文件名后缀?", false)?
    } else {
        prompt_yes_no(
            "Use ffprobe to inspect media details and append them to target names?",
            false,
        )?
    };
    Ok(MediaInspectionSelection { enabled, mode })
}

async fn inspect_scan_with_ffprobe(
    backend_root: &Path,
    scan: &vidman_domain::ScanResult,
    mode: MediaInspectionMode,
    detailed_naming: bool,
) -> Result<vidman_domain::ScanResult, VidmanError> {
    let ffprobe = match Ffprobe::discover().await {
        Ok(ffprobe) => ffprobe,
        Err(error) => {
            let mut inspected_scan = scan.clone();
            inspected_scan.warnings.push(format!(
                "ffprobe unavailable, continuing without media inspection: {}",
                error.message()
            ));
            return Ok(inspected_scan);
        }
    };
    let mut inspected_scan = scan.clone();
    let _ = mode;
    for asset in &mut inspected_scan.assets {
        if !is_video_extension(&asset.extension) {
            continue;
        }
        let candidate_path = backend_root.join(asset.path.as_str());
        match ffprobe.inspect(&candidate_path).await {
            Ok(inspection) => {
                if detailed_naming {
                    asset.parsed.version_tags = merge_version_tags(
                        asset.parsed.version_tags.clone(),
                        inspection_to_tags(&inspection),
                    );
                }
            }
            Err(error) => {
                inspected_scan.warnings.push(format!(
                    "ffprobe inspection failed for {}: {}",
                    asset.file_name,
                    error.message()
                ));
            }
        }
    }
    Ok(inspected_scan)
}

fn merge_version_tags(
    existing: vidman_domain::VersionTags,
    inspected: vidman_domain::VersionTags,
) -> vidman_domain::VersionTags {
    let mut merged = existing;
    if inspected.resolution.is_some() {
        merged.resolution = inspected.resolution;
    }
    if inspected.source.is_some() {
        merged.source = inspected.source;
    }
    if inspected.dynamic_range.is_some() {
        merged.dynamic_range = inspected.dynamic_range;
    }
    if inspected.video_codec.is_some() {
        merged.video_codec = inspected.video_codec;
    }
    if inspected.audio_codec.is_some() {
        merged.audio_codec = inspected.audio_codec;
    }
    if inspected.audio_channels.is_some() {
        merged.audio_channels = inspected.audio_channels;
    }
    if !inspected.languages.is_empty() {
        merged.languages = inspected.languages;
    }
    if !inspected.subtitles.is_empty() {
        merged.subtitles = inspected.subtitles;
    }
    if inspected.release_group.is_some() {
        merged.release_group = inspected.release_group;
    }
    merged
}

fn inspection_to_tags(inspection: &vidman_media::MediaInspection) -> vidman_domain::VersionTags {
    let mut tags = vidman_domain::VersionTags::default();
    if let Some(video) = inspection.video_streams.first() {
        tags.resolution = video.height.map(classify_resolution);
        tags.dynamic_range = video.dynamic_range.as_deref().map(normalize_dynamic_range);
        tags.video_codec = video.codec.as_deref().map(normalize_video_codec);
    }
    if let Some(audio) = inspection.audio_streams.first() {
        tags.audio_codec = audio.codec.as_deref().map(normalize_audio_codec);
        tags.audio_channels = audio.channels.map(format_channels);
        if let Some(language) = audio.language.as_deref().map(normalize_language_tag) {
            tags.languages.push(language);
        }
    }
    tags
}

fn classify_resolution(height: u32) -> String {
    match height {
        0..=575 => "480p".into(),
        576..=719 => "576p".into(),
        720..=1079 => "720p".into(),
        1080..=1439 => "1080p".into(),
        1440..=2159 => "1440p".into(),
        _ => "2160p".into(),
    }
}

fn normalize_dynamic_range(value: &str) -> String {
    let upper = value.trim().to_ascii_uppercase();
    match upper.as_str() {
        "SDR" | "HDR10" | "HDR10+" | "DV" => upper,
        _ => upper,
    }
}

fn normalize_video_codec(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "h264" | "avc" => "H264".into(),
        "hevc" | "h265" => "HEVC".into(),
        "av1" => "AV1".into(),
        other => other.to_ascii_uppercase(),
    }
}

fn normalize_audio_codec(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "aac" => "AAC".into(),
        "ac3" => "AC3".into(),
        "eac3" => "EAC3".into(),
        "truehd" => "TrueHD".into(),
        "dts" => "DTS".into(),
        other => other.to_ascii_uppercase(),
    }
}

fn format_channels(channels: u32) -> String {
    match channels {
        1 => "1.0".into(),
        2 => "2.0".into(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        value => format!("{value}.0"),
    }
}

fn normalize_language_tag(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "zh" | "zho" | "chi" | "cmn" => "Mandarin".into(),
        "en" | "eng" => "English".into(),
        other => other.to_string(),
    }
}

fn import_metadata_for_organize(
    path: &Path,
    media_type: MediaKind,
    _layout: &AppLayout,
    _root: &Path,
) -> Result<MetadataDraft, VidmanError> {
    if !path.exists() {
        return Err(VidmanError::new(
            ErrorCode::NotFound,
            "metadata import file was not found",
        ));
    }
    let extension = path
        .extension()
        .and_then(|item| item.to_str())
        .map(|item| item.to_ascii_lowercase())
        .unwrap_or_default();
    let imported = if extension == "nfo" {
        load_nfo(path, media_type)?
    } else {
        load_metadata_file(path)?
    };
    Ok(imported)
}

fn tmdb_token_from_sources(layout: &AppLayout) -> Option<String> {
    if let Ok(config) = AppConfig::load(&layout.config_file) {
        if let Ok(token) = config.get("metadata.providers.tmdb.token") {
            let token = token.trim().to_string();
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    tmdb_token_from_environment()
}

fn tmdb_token_from_environment() -> Option<String> {
    if let Ok(token) = env::var("VIDMAN_TMDB_TOKEN") {
        let token = token.trim().to_string();
        if !token.is_empty() {
            return Some(token);
        }
    }
    None
}

fn prompt_tmdb_token_for_current_task(
    layout: &AppLayout,
    non_interactive: bool,
) -> Result<Option<String>, VidmanError> {
    if non_interactive {
        return Err(VidmanError::new(
            ErrorCode::CredentialMissing,
            "TMDB API Key / Token is required",
        ));
    }
    if is_language_zh() {
        eprintln!("当前未配置 TMDB API Key / Token。验证通过后会保存到本机配置供后续任务复用。");
    } else {
        eprintln!(
            "No TMDB API Key / Token is configured. After validation succeeds, it will be saved to the local config for reuse."
        );
    }
    let token = prompt_text(
        if is_language_zh() {
            "请输入 TMDB API Key / Token"
        } else {
            "Enter TMDB API Key / Token"
        },
        "",
    )?;
    let token = token.trim().to_string();
    if token.is_empty() {
        return Ok(None);
    }
    validate_and_save_tmdb_token(layout, &token)?;
    Ok(Some(token))
}

fn validate_and_save_tmdb_token(layout: &AppLayout, token: &str) -> Result<(), VidmanError> {
    let tmdb_config = tmdb_config_from_token(token.to_string());
    block_on(crate::tmdb::search_multi("SpongeBob", &tmdb_config)).map_err(|error| {
        VidmanError::new(
            error.code,
            if is_language_zh() {
                format!("TMDB API Key / Token 验证失败：{}", error.message)
            } else {
                format!("TMDB API Key / Token validation failed: {}", error.message)
            },
        )
    })?;
    save_tmdb_token_to_config(layout, token)?;
    Ok(())
}

fn save_tmdb_token_to_config(layout: &AppLayout, token: &str) -> Result<(), VidmanError> {
    let mut config = match AppConfig::load(&layout.config_file) {
        Ok(config) => config,
        Err(vidman_config::ConfigError::NotFound { .. }) => {
            vidman_config::initialize(&layout.config_paths(), false).map_err(map_config_error)?
        }
        Err(error) => return Err(map_config_error(error)),
    };
    config
        .set("metadata.providers.tmdb.token", token)
        .map_err(map_config_error)?;
    config.save().map_err(map_config_error)
}

fn tmdb_config_from_token(token: String) -> crate::tmdb::TmdbConfig {
    crate::tmdb::TmdbConfig {
        use_api_key: crate::tmdb::TmdbConfig::is_v3_api_key(&token),
        api_url: tmdb_api_url_override_from_environment(),
        token,
    }
}

fn tmdb_api_url_override_from_environment() -> Option<String> {
    env::var("VIDMAN_TMDB_API_URL")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
}

fn apply_manual_metadata_overrides(metadata: &mut MetadataDraft, args: &OrganizeArgs) {
    if let Some(title) = &args.title {
        metadata.title = title.clone();
    }
    if let Some(year) = args.year {
        metadata.year = Some(year);
    }
    if let Some(tmdb_id) = args.tmdb_id {
        metadata.tmdb_id = Some(tmdb_id);
    }
    if let Some(media_type) = parse_media_kind_arg(&args.media_type) {
        metadata.media_type = media_type;
    }
}

fn rename_rules(args: &RenameArgs) -> Result<Vec<RenameRule>, VidmanError> {
    if args.find.is_some() != args.replace.is_some() {
        return Err(VidmanError::new(
            ErrorCode::InvalidInput,
            "--find and --replace must be provided together",
        ));
    }
    if args.regex.is_some() != args.replacement.is_some() {
        return Err(VidmanError::new(
            ErrorCode::InvalidInput,
            "--regex and --replacement must be provided together",
        ));
    }
    let mut rules = Vec::new();
    if let (Some(find), Some(replace)) = (&args.find, &args.replace) {
        rules.push(RenameRule::FindReplace {
            find: find.clone(),
            replace: replace.clone(),
            case_sensitive: args.case_sensitive,
        });
    }
    if let (Some(pattern), Some(replacement)) = (&args.regex, &args.replacement) {
        rules.push(RenameRule::Regex {
            pattern: pattern.clone(),
            replacement: replacement.clone(),
            case_sensitive: args.case_sensitive,
        });
    }
    if let Some(value) = &args.prefix {
        rules.push(RenameRule::Prefix {
            value: value.clone(),
        });
    }
    if let Some(value) = &args.suffix {
        rules.push(RenameRule::Suffix {
            value: value.clone(),
        });
    }
    if let Some(template) = &args.sequence {
        rules.push(RenameRule::Sequence {
            template: template.clone(),
            start: args.start,
            step: args.step,
            padding: args.padding,
        });
    }
    if rules.is_empty() {
        return Err(VidmanError::new(
            ErrorCode::MissingRequiredInput,
            "at least one rename rule is required",
        ));
    }
    Ok(rules)
}

fn resolve_path(
    positional: Option<PathBuf>,
    option: Option<PathBuf>,
) -> Result<PathBuf, VidmanError> {
    if let (Some(left), Some(right)) = (&positional, &option)
        && left != right
    {
        return Err(VidmanError::new(
            ErrorCode::InvalidInput,
            "positional PATH and --path must match",
        ));
    }
    let path = positional
        .or(option)
        .unwrap_or(env::current_dir().map_err(VidmanError::from)?);
    std::fs::canonicalize(path).map_err(VidmanError::from)
}

async fn local_backend(root: &Path) -> Result<LocalBackend, VidmanError> {
    let digest = blake3::hash(root.to_string_lossy().as_bytes()).to_hex();
    LocalBackend::new(format!("local-{}", &digest[..16]), root).await
}

fn save_plan(layout: &AppLayout, root: &Path, plan: &Plan) -> Result<PathBuf, VidmanError> {
    let path = layout.plans_dir.join(format!("{}.json", plan.id));
    write_plan(&path, plan)?;
    PlanIndex::open(&layout.data_dir)
        .and_then(|index| index.register(plan.id, &path, plan.content_digest.clone()))
        .map_err(map_persistence_error)?;
    let mut state = load_state(layout)?;
    state.plans.insert(
        plan.id.to_string(),
        PlanRecord {
            path: path.clone(),
            backend_id: plan.backend_id.clone(),
            content_digest: plan.content_digest.clone(),
        },
    );
    state.backends.insert(
        plan.backend_id.clone(),
        BackendRecord {
            backend_type: "local".into(),
            root: root.to_path_buf(),
        },
    );
    save_state(layout, &state)?;
    Ok(path)
}

fn write_plan(path: &Path, plan: &Plan) -> Result<(), VidmanError> {
    let bytes = serde_json::to_vec_pretty(plan)
        .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))?;
    atomic_write(path, &bytes)
}

fn read_plan(path: &Path) -> Result<Plan, VidmanError> {
    let metadata = std::fs::metadata(path).map_err(VidmanError::from)?;
    if metadata.len() > 20 * 1024 * 1024 {
        return Err(VidmanError::new(
            ErrorCode::PayloadTooLarge,
            "Plan file exceeds 20 MiB",
        ));
    }
    serde_json::from_slice(&std::fs::read(path).map_err(VidmanError::from)?).map_err(|error| {
        let message = error.to_string();
        if message.contains("path_escape") {
            VidmanError::new(ErrorCode::PathEscape, "Plan contains an unsafe BackendPath")
        } else {
            VidmanError::new(ErrorCode::PlanInvalid, message)
        }
    })
}

fn load_plan(layout: &AppLayout, input: &str) -> Result<(PathBuf, Plan), VidmanError> {
    let direct = PathBuf::from(input);
    let path = if direct.exists() {
        direct
    } else {
        PlanIndex::open(&layout.data_dir)
            .and_then(|index| index.resolve(input))
            .map_err(map_persistence_error)?
    };
    let plan = read_plan(&path)?;
    Ok((path, plan))
}

fn record_idempotency<T: Serialize>(
    layout: &AppLayout,
    key: &str,
    plan_id: Uuid,
    result: &T,
) -> Result<(), VidmanError> {
    let mut state = load_state(layout)?;
    let value = serde_json::to_value(result)
        .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))?;
    state.idempotency.insert(
        key.into(),
        IdempotencyRecord {
            plan_id,
            request_digest: plan_id.to_string(),
            result: value,
        },
    );
    save_state(layout, &state)
}

fn load_state(layout: &AppLayout) -> Result<LocalState, VidmanError> {
    if !layout.state_file.exists() {
        return Ok(LocalState {
            schema_version: "vidman.local-state/v1".into(),
            ..LocalState::default()
        });
    }
    serde_json::from_slice(&std::fs::read(&layout.state_file).map_err(VidmanError::from)?)
        .map_err(|error| VidmanError::new(ErrorCode::ConfigurationInvalid, error.to_string()))
}

fn save_state(layout: &AppLayout, state: &LocalState) -> Result<(), VidmanError> {
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| VidmanError::new(ErrorCode::InternalError, error.to_string()))?;
    atomic_write(&layout.state_file, &bytes)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), VidmanError> {
    let parent = path
        .parent()
        .ok_or_else(|| VidmanError::new(ErrorCode::InvalidInput, "output path has no parent"))?;
    std::fs::create_dir_all(parent).map_err(VidmanError::from)?;
    let temporary = parent.join(format!(".vidman-{}.tmp", Uuid::now_v7()));
    std::fs::write(&temporary, bytes).map_err(VidmanError::from)?;
    std::fs::rename(&temporary, path).map_err(VidmanError::from)
}

fn preview_plan(plan: &Plan) {
    let mut unique_targets = std::collections::HashSet::new();
    let mut duplicate_target_count = 0u32;
    let mut move_count = 0u32;
    let mut blocked_count = 0u32;
    for op in &plan.operations {
        if op.operation_type == OperationType::Move {
            move_count += 1;
        }
        if op.status == OperationStatus::Blocked {
            blocked_count += 1;
        }
        if let Some(ref target) = op.target {
            if !unique_targets.insert(target.path.clone()) {
                duplicate_target_count += 1;
            }
        }
    }
    // Count weak inference warnings
    let weak_inference_count = plan
        .warnings
        .iter()
        .filter(|w| w.get("key").and_then(|v| v.as_str()) == Some("weak-episode-inference"))
        .count();
    // Count skipped and other manual-decision warnings
    let skipped_count = plan
        .work_groups
        .iter()
        .filter(|wg| wg.status == WorkGroupStatus::Skipped)
        .count();
    let waiting_manual = plan
        .work_groups
        .iter()
        .filter(|wg| wg.status == WorkGroupStatus::Deferred)
        .count();
    let risk_items: Vec<String> = {
        let mut items = Vec::new();
        if duplicate_target_count > 0 {
            items.push(format!(
                "{} duplicate targets (BLOCKING)",
                duplicate_target_count
            ));
        }
        if !plan.blocking_errors.is_empty() {
            items.push(format!("{} blocking errors", plan.blocking_errors.len()));
        }
        items
    };
    let is_zh = is_language_zh();
    if is_zh {
        eprintln!(
            "Plan {}: {} 项操作, {} 个警告, {} 个冲突",
            plan.id,
            plan.operations.len(),
            plan.warnings.len(),
            plan.conflicts.len()
        );
        eprintln!(
            "  视频移动: {}, 弱推断: {}, 阻塞: {}, 已跳过: {}, 待处理: {}",
            move_count, weak_inference_count, blocked_count, skipped_count, waiting_manual
        );
        eprintln!("  唯一目标路径: {}", unique_targets.len());
    } else {
        eprintln!(
            "Plan {}: {} operations, {} warnings, {} conflicts",
            plan.id,
            plan.operations.len(),
            plan.warnings.len(),
            plan.conflicts.len()
        );
        eprintln!(
            "  Moves: {}, Weak inference: {}, Blocked: {}, Skipped: {}, Waiting manual: {}",
            move_count, weak_inference_count, blocked_count, skipped_count, waiting_manual
        );
        eprintln!("  Unique target paths: {}", unique_targets.len());
    }
    if !risk_items.is_empty() {
        if is_zh {
            eprintln!("  ⚠ 高风险项: {}", risk_items.join("; "));
            eprintln!("  （未解决的重复目标会阻止确认和执行）");
        } else {
            eprintln!("  ⚠ High-risk: {}", risk_items.join("; "));
            eprintln!("  (unresolved duplicate targets block confirmation and apply)");
        }
    }
    for operation in &plan.operations {
        let source = operation
            .source
            .as_ref()
            .map(|value| value.path.to_string())
            .unwrap_or_else(|| "-".into());
        let target = operation
            .target
            .as_ref()
            .map(|value| value.path.to_string())
            .unwrap_or_else(|| "-".into());
        eprintln!("  {:?}: {} -> {}", operation.operation_type, source, target);
    }
    if !plan.warnings.is_empty() {
        if is_zh {
            eprintln!("  Warnings:");
        } else {
            eprintln!("  Warnings:");
        }
        for warning in &plan.warnings {
            if let Some(message) = warning.get("message").and_then(|value| value.as_str()) {
                eprintln!("    - {}", message);
            }
        }
    }
}

fn prompt_text(label: &str, default: &str) -> Result<String, VidmanError> {
    let prompt = if is_language_zh() {
        // Translate common labels to Chinese
        let zh_label = match label {
            "Title" => "标题",
            "Media type" => "媒体类型",
            "Season" => "季号",
            "Episode" => "集号",
            "Year" => "年份",
            "Choose candidate number" => "选择候选编号",
            "Choose candidate number (empty to skip)" => "选择候选编号（留空跳过）",
            _ => label,
        };
        format!("{zh_label} [{default}]")
    } else {
        format!("{label} [{default}]")
    };
    eprint!("{prompt}: ");
    io::stderr().flush().map_err(VidmanError::from)?;
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map_err(VidmanError::from)?;
    let input = input.trim();
    Ok(if input.is_empty() {
        default.to_string()
    } else {
        input.to_string()
    })
}

fn prompt_yes_no(label: &str, default: bool) -> Result<bool, VidmanError> {
    let is_zh = is_language_zh();
    // Use unified [y/n] for all locales, but still accept 否 as input
    let marker = if default { "Y/n" } else { "y/N" };
    let zh_label = if is_zh {
        match label {
            "Confirm metadata, naming, and target paths?" => "确认元数据、命名和目标路径?",
            "Confirm the rename preview?" => "确认重命名预览?",
            "Confirm this exact Plan and warning set?" => "确认此 Plan 和警告集?",
            "Confirm metadata, targets, conflicts, and warnings?" => {
                "确认元数据、目标、冲突和警告?"
            }
            "Apply this Plan now?" => "立即执行此 Plan?",
            "Confirm" => "确认",
            _ => label,
        }
    } else {
        label
    };
    eprint!("{zh_label} [{marker}] ");
    io::stderr().flush().map_err(VidmanError::from)?;
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map_err(VidmanError::from)?;
    let trimmed = input.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "" => Ok(default),
        "y" | "yes" => Ok(true),
        "n" | "no" | "否" => Ok(false),
        _ => Err(VidmanError::new(ErrorCode::InvalidInput, "expected y/n")),
    }
}

fn parse_media_kind(value: &str) -> Result<MediaKind, VidmanError> {
    match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        // canonical
        "movie" => Ok(MediaKind::Movie),
        "series" => Ok(MediaKind::Series),
        "anime" => Ok(MediaKind::Anime),
        "variety" => Ok(MediaKind::Variety),
        "documentary_series" => Ok(MediaKind::DocumentarySeries),
        "personal" => Ok(MediaKind::Personal),
        // Chinese aliases (DEC-002 / REQ-CLI-006)
        "电影" | "影片" => Ok(MediaKind::Movie),
        "剧集" | "电视剧" | "连续剧" => Ok(MediaKind::Series),
        "动漫" | "动画" | "番剧" => Ok(MediaKind::Anime),
        "综艺" => Ok(MediaKind::Variety),
        "纪录片剧集" | "纪录片" | "纪录片系列" => Ok(MediaKind::DocumentarySeries),
        "个人视频" | "家庭视频" | "私人视频" => Ok(MediaKind::Personal),
        _ => Err(VidmanError::new(
            ErrorCode::InvalidInput,
            format!(
                "不支持的媒体类型：{value}\n支持：movie/电影, series/剧集/电视剧, anime/动漫, variety/综艺, documentary-series/纪录片, personal/个人视频"
            ),
        )),
    }
}

fn emit_success(output: OutputMode, command: &str, request_id: Uuid, result: Value) {
    match output {
        OutputMode::Human => {
            println!(
                "{}",
                serde_json::to_string_pretty(&result).unwrap_or_else(|_| "{}".into())
            );
        }
        OutputMode::Json => {
            println!(
                "{}",
                serde_json::to_string(&CliSuccess::new(command, request_id, result))
                    .expect("serializable CLI result")
            );
        }
        OutputMode::Ndjson => {
            let event = EventDto {
                schema_version: "vidman.event/v1".into(),
                event_id: Uuid::now_v7(),
                event_type: "completed".into(),
                time: Utc::now(),
                task_id: None,
                data: result,
            };
            println!(
                "{}",
                serde_json::to_string(&event).expect("serializable event")
            );
        }
    }
}

fn emit_failure(output: OutputMode, command: &str, request_id: Uuid, error: &VidmanError) {
    let dto = ErrorDto {
        code: error.code,
        message: error.message.clone(),
        retryable: error.retryable,
        details: error.details.clone(),
    };
    match output {
        OutputMode::Human => eprintln!("error [{}]: {}", error.code, error.message),
        OutputMode::Json => println!(
            "{}",
            serde_json::to_string(&CliFailure {
                schema_version: "vidman.cli/v1".into(),
                command: command.into(),
                request_id,
                error: dto,
            })
            .expect("serializable CLI error")
        ),
        OutputMode::Ndjson => println!(
            "{}",
            serde_json::to_string(&EventDto {
                schema_version: "vidman.event/v1".into(),
                event_id: Uuid::now_v7(),
                event_type: "error".into(),
                time: Utc::now(),
                task_id: None,
                data: serde_json::to_value(dto).expect("serializable error"),
            })
            .expect("serializable event")
        ),
    }
}

fn command_name(command: Option<&Command>) -> &'static str {
    match command {
        None => "organize",
        Some(Command::Init(_)) => "init",
        Some(Command::Scan(_)) => "scan",
        Some(Command::Search(_)) => "search",
        Some(Command::Organize(_)) => "organize",
        Some(Command::Rename(_)) => "rename",
        Some(Command::Inspect(_)) => "inspect",
        Some(Command::Plan { .. }) => "plan",
        Some(Command::Apply(_)) => "apply",
        Some(Command::Config { .. }) => "config",
        Some(Command::Cache { .. }) => "cache",
        Some(Command::Logs { .. }) => "logs",
        Some(Command::Database { .. }) => "database",
        Some(Command::Server) => "server",
        Some(Command::Mcp { .. }) => "mcp",
    }
}

fn output_mode_from_args(args: &[OsString]) -> OutputMode {
    args.windows(2)
        .find(|pair| pair[0] == "--output")
        .and_then(|pair| pair[1].to_str())
        .and_then(|value| match value {
            "json" => Some(OutputMode::Json),
            "ndjson" => Some(OutputMode::Ndjson),
            "human" => Some(OutputMode::Human),
            _ => None,
        })
        .unwrap_or(OutputMode::Human)
}

fn request_id_from_args(args: &[OsString]) -> Option<Uuid> {
    args.windows(2)
        .find(|pair| pair[0] == "--request-id")
        .and_then(|pair| pair[1].to_str())
        .and_then(|value| Uuid::parse_str(value).ok())
}

fn command_name_from_args(args: &[OsString]) -> String {
    let known = [
        "init", "scan", "search", "organize", "rename", "inspect", "plan", "apply", "config",
        "cache", "logs", "database", "server", "mcp",
    ];
    args.iter()
        .skip(1)
        .filter_map(|value| value.to_str())
        .find(|value| known.contains(value))
        .unwrap_or("unknown")
        .to_string()
}

fn normalize_args(mut args: Vec<OsString>) -> Vec<OsString> {
    let known = [
        "init", "scan", "search", "organize", "rename", "inspect", "plan", "apply", "config",
        "cache", "logs", "database", "server", "mcp", "help",
    ];
    if args.len() > 1 {
        let first = args[1].to_string_lossy();
        if !first.starts_with('-') && !known.contains(&first.as_ref()) {
            args.insert(1, OsString::from("organize"));
        }
    }
    args
}

#[derive(Debug)]
struct AppLayout {
    data_dir: PathBuf,
    plans_dir: PathBuf,
    cache_dir: PathBuf,
    logs_dir: PathBuf,
    config_file: PathBuf,
    state_file: PathBuf,
    database_file: PathBuf,
    temp_dir: PathBuf,
}

impl AppLayout {
    fn discover(config_override: Option<&Path>) -> Result<Self, VidmanError> {
        let data_dir = if let Some(value) = env::var_os("VIDMAN_DATA_DIR") {
            PathBuf::from(value)
        } else {
            dirs::data_dir()
                .ok_or_else(|| {
                    VidmanError::new(
                        ErrorCode::ConfigurationInvalid,
                        "platform data directory is unavailable",
                    )
                })?
                .join("vidman")
        };
        let config_file = config_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| data_dir.join("config.toml"));
        Ok(Self {
            plans_dir: data_dir.join("plans"),
            cache_dir: dirs::cache_dir()
                .unwrap_or_else(|| data_dir.join("cache"))
                .join("vidman"),
            logs_dir: data_dir.join("logs"),
            state_file: data_dir.join("local-state.json"),
            database_file: data_dir.join("vidman.db"),
            temp_dir: dirs::cache_dir()
                .unwrap_or_else(|| data_dir.join("cache"))
                .join("vidman")
                .join("tmp"),
            data_dir,
            config_file,
        })
    }

    fn ensure(&self) -> Result<(), VidmanError> {
        for path in [
            &self.data_dir,
            &self.plans_dir,
            &self.cache_dir,
            &self.logs_dir,
            &self.temp_dir,
        ] {
            std::fs::create_dir_all(path).map_err(VidmanError::from)?;
        }
        Ok(())
    }

    fn config_paths(&self) -> AppPaths {
        AppPaths {
            config_file: self.config_file.clone(),
            data_dir: self.data_dir.clone(),
            database_file: self.database_file.clone(),
            cache_dir: self.cache_dir.clone(),
            logs_dir: self.logs_dir.clone(),
            plans_dir: self.plans_dir.clone(),
            temp_dir: self.temp_dir.clone(),
        }
    }
}

fn map_config_error(error: vidman_config::ConfigError) -> VidmanError {
    VidmanError::new(ErrorCode::ConfigurationInvalid, error.to_string())
}

fn map_persistence_error(error: vidman_persistence::PersistenceError) -> VidmanError {
    let code = match &error {
        vidman_persistence::PersistenceError::PlanNotIndexed { .. }
        | vidman_persistence::PersistenceError::PlanFileNotFound { .. } => ErrorCode::NotFound,
        vidman_persistence::PersistenceError::IdempotencyConflict { .. } => {
            ErrorCode::IdempotencyConflict
        }
        vidman_persistence::PersistenceError::PlanPathEscape => ErrorCode::PathEscape,
        _ => ErrorCode::DatabaseUnavailable,
    };
    VidmanError::new(code, error.to_string())
}

fn is_language_zh() -> bool {
    LANGUAGE_PREFERENCE
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .map(|preferred| language_value_is_zh(&preferred))
        .unwrap_or_else(|| language_value_is_zh("system"))
}

fn set_language_preference(value: &str) {
    if let Ok(mut guard) = LANGUAGE_PREFERENCE.lock() {
        *guard = Some(value.trim().to_string());
    }
}

fn language_value_is_zh(value: &str) -> bool {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized.is_empty() || normalized == "system" {
        let lang = std::env::var("LANG")
            .unwrap_or_default()
            .to_ascii_lowercase();
        return lang.starts_with("zh") || lang.contains("zh_cn") || lang.contains("zh-tw");
    }
    normalized.starts_with("zh")
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(future))
}

fn is_video_extension(extension: &str) -> bool {
    matches!(
        extension,
        "mkv"
            | "mp4"
            | "avi"
            | "mov"
            | "m4v"
            | "ts"
            | "m2ts"
            | "webm"
            | "mpg"
            | "mpeg"
            | "flv"
            | "wmv"
            | "rmvb"
    )
}

fn is_video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| is_video_extension(&extension.to_ascii_lowercase()))
}

fn collect_video_paths(root: &Path, output: &mut Vec<PathBuf>) -> Result<(), VidmanError> {
    for entry in std::fs::read_dir(root).map_err(VidmanError::from)? {
        let path = entry.map_err(VidmanError::from)?.path();
        if path.is_dir() {
            collect_video_paths(&path, output)?;
        } else if is_video_path(&path) {
            output.push(path);
        }
    }
    Ok(())
}

fn directory_size(root: &Path) -> Result<u64, VidmanError> {
    let mut size = 0;
    if !root.exists() {
        return Ok(0);
    }
    for entry in std::fs::read_dir(root).map_err(VidmanError::from)? {
        let path = entry.map_err(VidmanError::from)?.path();
        if path.is_dir() {
            size += directory_size(&path)?;
        } else {
            size += std::fs::metadata(path).map_err(VidmanError::from)?.len();
        }
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use vidman_domain::{
        BackendPath, MediaKind, ObjectSnapshot, ObjectType, ParsedName, ScanResult, ScannedAsset,
        VersionTags,
    };

    #[test]
    fn tmdb_config_uses_api_url_override_from_environment() {
        unsafe {
            env::set_var("VIDMAN_TMDB_API_URL", "http://127.0.0.1:18080/");
        }
        let config = tmdb_config_from_token("10a2ecc6dc9eab537f42bf47061cee56".to_string());
        assert_eq!(config.api_url.as_deref(), Some("http://127.0.0.1:18080"));
        assert!(config.use_api_key);
        unsafe {
            env::remove_var("VIDMAN_TMDB_API_URL");
        }
    }

    #[test]
    fn tmdb_token_saved_to_config_remains_redacted_in_output() {
        let temp = tempdir().unwrap();
        let paths = AppPaths {
            config_file: temp.path().join("config.toml"),
            data_dir: temp.path().join("data"),
            database_file: temp.path().join("data/vidman.db"),
            cache_dir: temp.path().join("cache"),
            logs_dir: temp.path().join("data/logs"),
            plans_dir: temp.path().join("data/plans"),
            temp_dir: temp.path().join("cache/tmp"),
        };
        let mut config = vidman_config::initialize(&paths, false).unwrap();
        config
            .set(
                "metadata.providers.tmdb.token",
                "10a2ecc6dc9eab537f42bf47061cee56",
            )
            .unwrap();
        config.save().unwrap();

        let reloaded = AppConfig::load(&paths.config_file).unwrap();
        assert_eq!(
            reloaded
                .get_redacted("metadata.providers.tmdb.token")
                .unwrap(),
            "[REDACTED]"
        );
        assert!(
            !reloaded
                .show_redacted()
                .contains("10a2ecc6dc9eab537f42bf47061cee56")
        );
    }

    #[test]
    fn tmdb_token_save_creates_missing_config_file() {
        let temp = tempdir().unwrap();
        let layout = AppLayout {
            data_dir: temp.path().join("data"),
            plans_dir: temp.path().join("data/plans"),
            cache_dir: temp.path().join("cache"),
            logs_dir: temp.path().join("data/logs"),
            config_file: temp.path().join("data/config.toml"),
            state_file: temp.path().join("data/local-state.json"),
            database_file: temp.path().join("data/vidman.db"),
            temp_dir: temp.path().join("cache/tmp"),
        };

        save_tmdb_token_to_config(&layout, "10a2ecc6dc9eab537f42bf47061cee56").unwrap();

        let reloaded = AppConfig::load(&layout.config_file).unwrap();
        assert_eq!(
            reloaded.get("metadata.providers.tmdb.token").unwrap(),
            "10a2ecc6dc9eab537f42bf47061cee56"
        );
    }

    #[test]
    fn scan_existing_poster_and_nfo_are_detected_from_assets() {
        let scan = ScanResult {
            schema_version: "vidman.scan/v1".into(),
            task_id: Uuid::now_v7(),
            backend_id: "local".into(),
            root_path: BackendPath::new("hh").unwrap(),
            complete: true,
            assets: vec![
                test_asset("hh/poster.jpg", "poster.jpg", "jpg"),
                test_asset("hh/tvshow.nfo", "tvshow.nfo", "nfo"),
            ],
            warnings: vec![],
        };

        assert!(scan_has_existing_poster(&scan));
        assert!(scan_has_existing_nfo(&scan, "tvshow.nfo"));
        assert!(!scan_has_existing_nfo(&scan, "movie.nfo"));
    }

    #[tokio::test]
    async fn inspect_scan_with_ffprobe_uses_asset_path_relative_to_backend_root() {
        let temp = tempdir().unwrap();
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let source = repo_root.join(
            "testbeds/emby/media/TV Shows/海绵宝宝 (1999) {tmdb-387}/Season 01/海绵宝宝 - S01E01.mp4",
        );
        if !source.exists() {
            return;
        }
        let target_dir = temp.path().join("hh/Season 01");
        std::fs::create_dir_all(&target_dir).unwrap();
        let target = target_dir.join("海绵宝宝 - S01E01.mp4");
        std::fs::copy(&source, &target).unwrap();

        let scan = ScanResult {
            schema_version: "vidman.scan/v1".into(),
            task_id: Uuid::now_v7(),
            backend_id: "local".into(),
            root_path: BackendPath::new("hh").unwrap(),
            complete: true,
            assets: vec![test_asset(
                "hh/Season 01/海绵宝宝 - S01E01.mp4",
                "海绵宝宝 - S01E01.mp4",
                "mp4",
            )],
            warnings: vec![],
        };

        let inspected =
            inspect_scan_with_ffprobe(temp.path(), &scan, MediaInspectionMode::Auto, true)
                .await
                .unwrap();

        assert!(inspected.warnings.is_empty());
        let tags = &inspected.assets[0].parsed.version_tags;
        assert_eq!(tags.resolution.as_deref(), Some("576p"));
        assert_eq!(tags.video_codec.as_deref(), Some("HEVC"));
        assert_eq!(tags.audio_codec.as_deref(), Some("AAC"));
        assert_eq!(tags.audio_channels.as_deref(), Some("2.0"));
    }

    fn test_asset(path: &str, file_name: &str, extension: &str) -> ScannedAsset {
        ScannedAsset {
            id: path.into(),
            path: BackendPath::new(path).unwrap(),
            file_name: file_name.into(),
            extension: extension.into(),
            snapshot: ObjectSnapshot {
                object_type: ObjectType::File,
                size: 1,
                modified_at: None,
                etag: None,
                quick_hash: None,
                backend_revision: None,
            },
            parsed: ParsedName {
                original: file_name.into(),
                title: Some("海绵宝宝".into()),
                year: Some(1999),
                season: Some(1),
                episode: Some(1),
                episode_end: None,
                parse_reason: None,
                parse_confidence: 100,
                needs_user_confirmation: false,
                version_tags: VersionTags::default(),
            },
            media_kind: MediaKind::Series,
        }
    }
}
