use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

use crate::{
    AudioStream, InspectionError, MAX_FFPROBE_OUTPUT_BYTES, MediaFormat, MediaInspection,
    SubtitleStream, VideoStream,
};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const SHOW_ENTRIES: &str = "format=format_name,duration,size:stream=index,codec_type,codec_name,width,height,pix_fmt,bits_per_raw_sample,color_primaries,color_transfer,channels,channel_layout:stream_tags=language,title";
const MAX_FFPROBE_STDERR_BYTES: usize = 64 * 1024;
const CAPABILITY_PROBE_WAV: &[u8] = &[
    b'R', b'I', b'F', b'F', 38, 0, 0, 0, b'W', b'A', b'V', b'E', b'f', b'm', b't', b' ', 16, 0, 0,
    0, 1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x80, 0x3e, 0, 0, 2, 0, 16, 0, b'd', b'a', b't', b'a', 2, 0,
    0, 0, 0, 0,
];

#[derive(Debug, Clone)]
pub struct Ffprobe {
    executable: PathBuf,
    timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FfprobeAvailability {
    pub executable: PathBuf,
    pub version_line: String,
}

impl Default for Ffprobe {
    fn default() -> Self {
        Self::new(default_ffprobe_executable())
    }
}

impl Ffprobe {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub async fn discover() -> Result<Self, InspectionError> {
        let ffprobe = Self::default();
        ffprobe.check().await?;
        Ok(ffprobe)
    }

    pub async fn check(&self) -> Result<FfprobeAvailability, InspectionError> {
        let availability = self.check_availability().await?;
        let output = self
            .run_os_with_input(
                [
                    OsStr::new("-v"),
                    OsStr::new("error"),
                    OsStr::new("-show_entries"),
                    OsStr::new(SHOW_ENTRIES),
                    OsStr::new("-of"),
                    OsStr::new("json"),
                    OsStr::new("-i"),
                    OsStr::new("pipe:0"),
                ],
                Some(CAPABILITY_PROBE_WAV),
            )
            .await?;
        if !output.status.success() {
            return Err(InspectionError::dependency_missing());
        }
        let inspected = parse_ffprobe_json(&output.stdout)?;
        if inspected.format.names.is_empty() || inspected.audio_streams.is_empty() {
            return Err(InspectionError::invalid_output("$capabilities"));
        }
        Ok(availability)
    }

    pub async fn check_availability(&self) -> Result<FfprobeAvailability, InspectionError> {
        if self.executable == PathBuf::from("__vidman_missing_ffprobe__") {
            return Err(InspectionError::dependency_missing_with_message(format!(
                "bundled ffprobe was not found; expected executable beside vidman, ../libexec/ffprobe, repo vendor/ffprobe/{}, or VIDMAN_FFPROBE override",
                platform_bundle_directory()
            )));
        }
        let output = self.run(["-version"]).await?;
        if !output.status.success() {
            return Err(InspectionError::dependency_missing());
        }
        let version_line = String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .map(str::trim)
            .filter(|line| line.starts_with("ffprobe version "))
            .ok_or_else(InspectionError::dependency_missing)?
            .to_owned();

        Ok(FfprobeAvailability {
            executable: self.executable.clone(),
            version_line,
        })
    }

    pub async fn inspect_local_file(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<MediaInspection, InspectionError> {
        let path = path.as_ref();
        let metadata = tokio::fs::symlink_metadata(path)
            .await
            .map_err(|error| InspectionError::input_io(&error))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(InspectionError::invalid_path());
        }

        let output = self
            .run_os([
                OsStr::new("-v"),
                OsStr::new("error"),
                OsStr::new("-show_entries"),
                OsStr::new(SHOW_ENTRIES),
                OsStr::new("-of"),
                OsStr::new("json"),
                OsStr::new("-i"),
                path.as_os_str(),
            ])
            .await?;
        if !output.status.success() {
            return Err(InspectionError::probe_failed());
        }
        if output.stdout.len() > MAX_FFPROBE_OUTPUT_BYTES {
            return Err(InspectionError::output_too_large());
        }
        parse_ffprobe_json(&output.stdout)
    }

    pub async fn inspect(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<MediaInspection, InspectionError> {
        self.inspect_local_file(path).await
    }

    async fn run<const N: usize>(&self, args: [&str; N]) -> Result<ProbeOutput, InspectionError> {
        self.run_os(args.map(OsStr::new)).await
    }

    async fn run_os<const N: usize>(
        &self,
        args: [&OsStr; N],
    ) -> Result<ProbeOutput, InspectionError> {
        self.run_os_with_input(args, None).await
    }

    async fn run_os_with_input<const N: usize>(
        &self,
        args: [&OsStr; N],
        input: Option<&[u8]>,
    ) -> Result<ProbeOutput, InspectionError> {
        let mut command = Command::new(&self.executable);
        command
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = command
            .spawn()
            .map_err(|error| InspectionError::process_io(&error))?;
        if let Some(input) = input {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| InspectionError::invalid_output("$process.stdin"))?;
            stdin
                .write_all(input)
                .await
                .map_err(|error| InspectionError::process_io(&error))?;
            stdin
                .shutdown()
                .await
                .map_err(|error| InspectionError::process_io(&error))?;
        }
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| InspectionError::invalid_output("$process.stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| InspectionError::invalid_output("$process.stderr"))?;

        timeout(self.timeout, async {
            let (status, stdout, stderr) = tokio::try_join!(
                child.wait(),
                read_limited(stdout, MAX_FFPROBE_OUTPUT_BYTES),
                read_limited(stderr, MAX_FFPROBE_STDERR_BYTES),
            )
            .map_err(|error| InspectionError::process_io(&error))?;
            if stdout.len() > MAX_FFPROBE_OUTPUT_BYTES || stderr.len() > MAX_FFPROBE_STDERR_BYTES {
                return Err(InspectionError::output_too_large());
            }
            Ok(ProbeOutput { status, stdout })
        })
        .await
        .map_err(|_| InspectionError::timeout())?
    }
}

fn default_ffprobe_executable() -> PathBuf {
    configured_ffprobe_override()
        .or_else(ffprobe_next_to_current_executable)
        .or_else(ffprobe_in_packaged_libexec)
        .or_else(ffprobe_in_repo_vendor_dir)
        .unwrap_or_else(|| PathBuf::from("__vidman_missing_ffprobe__"))
}

fn configured_ffprobe_override() -> Option<PathBuf> {
    std::env::var_os("VIDMAN_FFPROBE")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn ffprobe_next_to_current_executable() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .map(|dir| dir.join("ffprobe"))
        .filter(|path| path.exists())
}

fn ffprobe_in_packaged_libexec() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .map(|dir| dir.join("..").join("libexec").join("ffprobe"))
        .filter(|path| path.exists())
}

fn ffprobe_in_repo_vendor_dir() -> Option<PathBuf> {
    let crate_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = crate_root.parent()?.parent()?;
    let path = repo_root
        .join("vendor")
        .join("ffprobe")
        .join(platform_bundle_directory())
        .join("ffprobe");
    path.exists().then_some(path)
}

fn platform_bundle_directory() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x86_64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux-x86_64",
        _ => "unknown",
    }
}

struct ProbeOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
}

async fn read_limited(
    reader: impl AsyncRead + Unpin,
    limit: usize,
) -> Result<Vec<u8>, std::io::Error> {
    let mut bytes = Vec::new();
    reader
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    Ok(bytes)
}

pub fn parse_ffprobe_json(bytes: &[u8]) -> Result<MediaInspection, InspectionError> {
    if bytes.len() > MAX_FFPROBE_OUTPUT_BYTES {
        return Err(InspectionError::output_too_large());
    }
    let root: Value =
        serde_json::from_slice(bytes).map_err(|_| InspectionError::invalid_output("$"))?;
    let object = root
        .as_object()
        .ok_or_else(|| InspectionError::invalid_output("$"))?;
    let format_object = optional_object(object.get("format"), "$.format")?;
    let duration_seconds = format_object
        .and_then(|format| format.get("duration"))
        .map(|value| parse_f64(value, "$.format.duration"))
        .transpose()?
        .flatten();
    let names = format_object
        .and_then(|format| format.get("format_name"))
        .map(|value| parse_format_names(value, "$.format.format_name"))
        .transpose()?
        .unwrap_or_default();
    let size_bytes = format_object
        .and_then(|format| format.get("size"))
        .map(|value| parse_u64(value, "$.format.size"))
        .transpose()?
        .flatten();

    let streams = match object.get("streams") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(streams)) => streams.as_slice(),
        Some(_) => return Err(InspectionError::invalid_output("$.streams")),
    };
    let mut video_streams = Vec::new();
    let mut audio_streams = Vec::new();
    let mut subtitle_streams = Vec::new();

    for (position, stream) in streams.iter().enumerate() {
        let path = format!("$.streams[{position}]");
        let stream = stream
            .as_object()
            .ok_or_else(|| InspectionError::invalid_output(&path))?;
        let codec_type =
            optional_non_empty_string(stream.get("codec_type"), &format!("{path}.codec_type"))?;
        let Some(codec_type) = codec_type else {
            continue;
        };
        if !matches!(codec_type.as_str(), "video" | "audio" | "subtitle") {
            continue;
        }
        let index = required_u32(stream.get("index"), &format!("{path}.index"))?;
        let codec =
            optional_non_empty_string(stream.get("codec_name"), &format!("{path}.codec_name"))?;
        let tags = optional_object(stream.get("tags"), &format!("{path}.tags"))?;
        let language = tags
            .and_then(|tags| tags.get("language"))
            .map(|value| non_empty_string(value, &format!("{path}.tags.language")))
            .transpose()?;
        let title = tags
            .and_then(|tags| tags.get("title"))
            .map(|value| non_empty_string(value, &format!("{path}.tags.title")))
            .transpose()?;

        match codec_type.as_str() {
            "video" => {
                let pixel_format =
                    optional_non_empty_string(stream.get("pix_fmt"), &format!("{path}.pix_fmt"))?;
                let bit_depth = stream
                    .get("bits_per_raw_sample")
                    .map(|value| parse_u32_flexible(value, &format!("{path}.bits_per_raw_sample")))
                    .transpose()?
                    .flatten()
                    .or_else(|| {
                        pixel_format
                            .as_deref()
                            .and_then(bit_depth_from_pixel_format)
                    });
                let color_primaries = optional_non_empty_string(
                    stream.get("color_primaries"),
                    &format!("{path}.color_primaries"),
                )?;
                let color_transfer = optional_non_empty_string(
                    stream.get("color_transfer"),
                    &format!("{path}.color_transfer"),
                )?;
                let dynamic_range = classify_dynamic_range(
                    color_primaries.as_deref(),
                    color_transfer.as_deref(),
                    bit_depth,
                );
                video_streams.push(VideoStream {
                    index,
                    codec,
                    width: stream
                        .get("width")
                        .map(|value| parse_u32(value, &format!("{path}.width")))
                        .transpose()?,
                    height: stream
                        .get("height")
                        .map(|value| parse_u32(value, &format!("{path}.height")))
                        .transpose()?,
                    pixel_format,
                    bit_depth,
                    color_primaries,
                    color_transfer,
                    dynamic_range,
                    language,
                    title,
                });
            }
            "audio" => audio_streams.push(AudioStream {
                index,
                codec,
                channels: stream
                    .get("channels")
                    .map(|value| parse_u32(value, &format!("{path}.channels")))
                    .transpose()?,
                channel_layout: stream
                    .get("channel_layout")
                    .map(|value| non_empty_string(value, &format!("{path}.channel_layout")))
                    .transpose()?,
                language,
                title,
            }),
            "subtitle" => subtitle_streams.push(SubtitleStream {
                index,
                codec,
                language,
                title,
            }),
            _ => unreachable!("filtered codec type"),
        }
    }

    video_streams.sort_by_key(|stream| stream.index);
    audio_streams.sort_by_key(|stream| stream.index);
    subtitle_streams.sort_by_key(|stream| stream.index);

    Ok(MediaInspection {
        duration_seconds,
        format: MediaFormat { names, size_bytes },
        video_streams,
        audio_streams,
        subtitle_streams,
    })
}

fn optional_object<'a>(
    value: Option<&'a Value>,
    path: &str,
) -> Result<Option<&'a Map<String, Value>>, InspectionError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(object)) => Ok(Some(object)),
        Some(_) => Err(InspectionError::invalid_output(path)),
    }
}

fn parse_format_names(value: &Value, path: &str) -> Result<Vec<String>, InspectionError> {
    let value = non_empty_string(value, path)?;
    let mut seen = BTreeSet::new();
    Ok(value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .filter(|name| seen.insert((*name).to_owned()))
        .map(str::to_owned)
        .collect())
}

fn required_u32(value: Option<&Value>, path: &str) -> Result<u32, InspectionError> {
    value
        .ok_or_else(|| InspectionError::invalid_output(path))
        .and_then(|value| parse_u32(value, path))
}

fn parse_u32(value: &Value, path: &str) -> Result<u32, InspectionError> {
    let value = value
        .as_u64()
        .ok_or_else(|| InspectionError::invalid_output(path))?;
    u32::try_from(value).map_err(|_| InspectionError::invalid_output(path))
}

fn parse_u32_flexible(value: &Value, path: &str) -> Result<Option<u32>, InspectionError> {
    match value {
        Value::Null => Ok(None),
        Value::Number(number) => number
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .map(Some)
            .ok_or_else(|| InspectionError::invalid_output(path)),
        Value::String(value) if value == "N/A" || value.trim().is_empty() => Ok(None),
        Value::String(value) => value
            .parse::<u32>()
            .map(Some)
            .map_err(|_| InspectionError::invalid_output(path)),
        _ => Err(InspectionError::invalid_output(path)),
    }
}

fn bit_depth_from_pixel_format(pixel_format: &str) -> Option<u32> {
    let lower = pixel_format.to_ascii_lowercase();
    [16, 14, 12, 10, 9, 8]
        .into_iter()
        .find(|depth| lower.contains(&depth.to_string()))
        .or_else(|| lower.starts_with("yuv").then_some(8))
}

fn classify_dynamic_range(
    color_primaries: Option<&str>,
    color_transfer: Option<&str>,
    bit_depth: Option<u32>,
) -> Option<String> {
    let primaries = color_primaries.unwrap_or_default().to_ascii_lowercase();
    let transfer = color_transfer.unwrap_or_default().to_ascii_lowercase();
    if transfer.contains("arib-std-b67") || transfer == "hlg" {
        Some("HLG".into())
    } else if transfer.contains("smpte2084") || transfer == "pq" {
        if primaries.contains("bt2020") && bit_depth.unwrap_or_default() >= 10 {
            Some("HDR10".into())
        } else {
            Some("HDR".into())
        }
    } else if !transfer.is_empty() {
        Some("SDR".into())
    } else {
        None
    }
}

fn parse_u64(value: &Value, path: &str) -> Result<Option<u64>, InspectionError> {
    match value {
        Value::Null => Ok(None),
        Value::Number(number) => number
            .as_u64()
            .map(Some)
            .ok_or_else(|| InspectionError::invalid_output(path)),
        Value::String(value) if value == "N/A" || value.trim().is_empty() => Ok(None),
        Value::String(value) => value
            .parse::<u64>()
            .map(Some)
            .map_err(|_| InspectionError::invalid_output(path)),
        _ => Err(InspectionError::invalid_output(path)),
    }
}

fn parse_f64(value: &Value, path: &str) -> Result<Option<f64>, InspectionError> {
    let parsed = match value {
        Value::Null => return Ok(None),
        Value::Number(number) => number.as_f64(),
        Value::String(value) if value == "N/A" || value.trim().is_empty() => return Ok(None),
        Value::String(value) => value.parse::<f64>().ok(),
        _ => None,
    }
    .filter(|value| value.is_finite() && *value >= 0.0)
    .ok_or_else(|| InspectionError::invalid_output(path))?;
    Ok(Some(parsed))
}

fn optional_non_empty_string(
    value: Option<&Value>,
    path: &str,
) -> Result<Option<String>, InspectionError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => non_empty_string(value, path).map(Some),
    }
}

fn non_empty_string(value: &Value, path: &str) -> Result<String, InspectionError> {
    match value {
        Value::String(value) if !value.trim().is_empty() => Ok(value.trim().to_owned()),
        _ => Err(InspectionError::invalid_output(path)),
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Duration};

    use tempfile::NamedTempFile;

    use super::*;
    use crate::{InspectionErrorKind, StableErrorCode};

    const FIXTURE: &str = r#"{
      "streams": [
        {"index":3,"codec_name":"subrip","codec_type":"subtitle","tags":{"language":"eng","title":"English"}},
        {"index":0,"codec_name":"hevc","codec_type":"video","width":3840,"height":2160,"pix_fmt":"yuv420p10le","color_primaries":"bt2020","color_transfer":"smpte2084","tags":{"language":"und"}},
        {"index":2,"codec_name":"aac","codec_type":"audio","channels":2,"channel_layout":"stereo","tags":{"language":"jpn","title":"Main"}},
        {"index":1,"codec_name":"truehd","codec_type":"audio","channels":8,"channel_layout":"7.1","tags":{"language":"eng"}},
        {"index":4,"codec_name":"mjpeg","codec_type":"attachment"}
      ],
      "format":{"format_name":"matroska,webm,matroska","duration":"123.456000","size":"987654"}
    }"#;

    #[test]
    fn standardizes_format_and_streams() {
        let inspected = parse_ffprobe_json(FIXTURE.as_bytes()).expect("valid ffprobe JSON");
        assert_eq!(inspected.duration_seconds, Some(123.456));
        assert_eq!(inspected.format.names, ["matroska", "webm"]);
        assert_eq!(inspected.format.size_bytes, Some(987654));
        assert_eq!(inspected.video_streams[0].width, Some(3840));
        assert_eq!(
            inspected.video_streams[0].dynamic_range.as_deref(),
            Some("HDR10")
        );
        assert_eq!(inspected.video_streams[0].bit_depth, Some(10));
        assert_eq!(
            inspected
                .audio_streams
                .iter()
                .map(|stream| stream.index)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(
            inspected.subtitle_streams[0].language.as_deref(),
            Some("eng")
        );
    }

    #[test]
    fn accepts_missing_optional_format_values_and_empty_streams() {
        let inspected = parse_ffprobe_json(br#"{"format":{"duration":"N/A"},"streams":[]}"#)
            .expect("valid sparse output");
        assert_eq!(inspected.duration_seconds, None);
        assert!(inspected.format.names.is_empty());
        assert!(inspected.video_streams.is_empty());
    }

    #[test]
    fn reports_stable_error_for_incompatible_output() {
        let error = parse_ffprobe_json(br#"{"streams":[{"codec_type":"video"}]}"#)
            .expect_err("missing stream index");
        assert_eq!(error.code(), StableErrorCode::DependencyMissing);
        assert_eq!(error.kind(), InspectionErrorKind::InvalidOutput);
        assert_eq!(error.field(), Some("$.streams[0].index"));
    }

    #[cfg(unix)]
    fn executable_script(contents: &str) -> tempfile::TempPath {
        use std::os::unix::fs::PermissionsExt;

        let file = NamedTempFile::new().expect("temporary script");
        fs::write(file.path(), contents).expect("write script");
        let mut permissions = fs::metadata(file.path())
            .expect("script metadata")
            .permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(file.path(), permissions).expect("make script executable");
        file.into_temp_path()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn checks_availability_and_inspects_without_a_shell() {
        let script = executable_script(&format!(
            "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then\n  echo 'ffprobe version test'\nelse\n  cat <<'JSON'\n{FIXTURE}\nJSON\nfi\n"
        ));
        let media = NamedTempFile::new().expect("temporary media");
        let ffprobe = Ffprobe::new(&script);

        let availability = ffprobe.check_availability().await.expect("available");
        assert_eq!(availability.version_line, "ffprobe version test");
        ffprobe.check().await.expect("capabilities available");
        let inspected = ffprobe
            .inspect(media.path())
            .await
            .expect("inspection succeeds");
        assert_eq!(inspected.format.names, ["matroska", "webm"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_symlink_inputs() {
        use std::os::unix::fs::symlink;

        let script = executable_script("#!/bin/sh\nexit 0\n");
        let media = NamedTempFile::new().expect("temporary media");
        let directory = tempfile::tempdir().expect("temporary directory");
        let link = directory.path().join("link.mkv");
        symlink(media.path(), &link).expect("create symlink");

        let error = Ffprobe::new(&script)
            .inspect_local_file(&link)
            .await
            .expect_err("symlink rejected");
        assert_eq!(error.kind(), InspectionErrorKind::InvalidPath);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn times_out_a_stalled_probe() {
        let script = executable_script("#!/bin/sh\nsleep 2\n");
        let error = Ffprobe::new(&script)
            .with_timeout(Duration::from_millis(20))
            .check_availability()
            .await
            .expect_err("probe timeout");
        assert_eq!(error.code(), StableErrorCode::ProviderUnavailable);
        assert_eq!(error.kind(), InspectionErrorKind::Timeout);
        assert!(error.retryable());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bounds_probe_output() {
        let script = executable_script("#!/bin/sh\nhead -c 4194305 /dev/zero\n");
        let media = NamedTempFile::new().expect("temporary media");
        let error = Ffprobe::new(&script)
            .inspect(media.path())
            .await
            .expect_err("oversized output");
        assert_eq!(error.code(), StableErrorCode::PayloadTooLarge);
        assert_eq!(error.kind(), InspectionErrorKind::OutputTooLarge);
    }

    #[tokio::test]
    #[ignore = "requires ffprobe on PATH"]
    async fn discovers_system_ffprobe_capabilities() {
        let ffprobe = Ffprobe::discover().await.expect("system ffprobe");
        let availability = ffprobe.check().await.expect("ffprobe capabilities");
        assert!(availability.version_line.starts_with("ffprobe version "));
    }
}
