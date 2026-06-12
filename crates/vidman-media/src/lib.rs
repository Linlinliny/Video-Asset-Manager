mod error;
mod ffprobe;
mod model;

pub use error::{InspectionError, InspectionErrorKind, StableErrorCode};
pub use ffprobe::{Ffprobe, FfprobeAvailability, parse_ffprobe_json};
pub use model::{AudioStream, MediaFormat, MediaInspection, SubtitleStream, VideoStream};

pub const MAX_FFPROBE_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
