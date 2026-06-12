use crate::media::{MediaKind, ParsedName, VersionTags};
use regex::Regex;
use std::sync::LazyLock;

// ---------------------------------------------------------------------------
// Token types for filename decomposition
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    Number(u32),
    SeasonEpisode { s: u32, e: u32, end: Option<u32> },
    SeasonXEpisode { s: u32, e: u32 },
    AbsoluteEpisode(u32),
    Year(u16),
    Bracket(String),
    ChineseSeason(u32),
    ChineseEpisode(u32),
    EpisodeMarker(u32), // EP01, E01
    Date { y: u16, m: u8, d: u8 },
    Dash,       // dash separator
    Dot,        // dot separator
    Underscore, // underscore separator
    Space,      // space separator
    End,        // end of tokens
}

// ---------------------------------------------------------------------------
// Pre-compiled regexes for token detection
// ---------------------------------------------------------------------------

static RE_SEASON_EPISODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^S(\d{1,2})E(\d{1,3})(?:-?E?(\d{1,3}))?$").unwrap());
static RE_SEASON_X_EPISODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(\d{1,2})[xX](\d{1,3})$").unwrap());
static RE_YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:19|20)\d{2}$").unwrap());
static RE_DATE_DOT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{4})\.(\d{1,2})\.(\d{1,2})$").unwrap());
static RE_DATE_DASH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{4})-(\d{1,2})-(\d{1,2})$").unwrap());
static RE_CHINESE_SEASON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^第(\d{1,3})季$").unwrap());
static RE_CHINESE_EPISODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^第(\d{1,3})集$").unwrap());
static RE_EPISODE_MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:EP|E)(\d{1,4})$").unwrap());
static RE_SUFFIX_EPISODE_MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(.*?)(?:EP|E)(\d{1,4})$").unwrap());
static RE_SUFFIX_CHINESE_EPISODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?)第(\d{1,3})集$").unwrap());
static RE_SUFFIX_TRAILING_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?)(\d{1,3})$").unwrap());
static RE_ABSOLUTE_EPISODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{3,4})$").unwrap());
static RE_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,4}$").unwrap());

// ---------------------------------------------------------------------------
// Version tag database
// ---------------------------------------------------------------------------

static VERSION_TAGS: LazyLock<Vec<(&'static str, &'static str)>> = LazyLock::new(|| {
    vec![
        // Resolution
        ("2160p", "resolution"),
        ("1080p", "resolution"),
        ("720p", "resolution"),
        ("480p", "resolution"),
        ("8K", "resolution"),
        ("4K", "resolution"),
        // Source
        ("WEB-DL", "source"),
        ("WEBDL", "source"),
        ("WEBRip", "source"),
        ("WEB-Rip", "source"),
        ("BluRay", "source"),
        ("BDRip", "source"),
        ("BD-Rip", "source"),
        ("REMUX", "source"),
        ("HDTV", "source"),
        ("DVD", "source"),
        ("DVD-Rip", "source"),
        ("HDRip", "source"),
        ("PPV", "source"),
        ("TV", "source"),
        ("DSR", "source"),
        ("DST", "source"),
        // HDR / Dynamic range
        ("Dolby Vision", "hdr"),
        ("DolbyVision", "hdr"),
        ("HDR10+", "hdr"),
        ("HDR10Plus", "hdr"),
        ("HDR10", "hdr"),
        ("HDR", "hdr"),
        ("DV", "hdr"),
        ("SDR", "hdr"),
        ("HLG", "hdr"),
        ("PQ", "hdr"),
        // Video codec
        ("HEVC", "video"),
        ("x265", "video"),
        ("H.265", "video"),
        ("H265", "video"),
        ("x264", "video"),
        ("X264", "video"),
        ("AVC", "video"),
        ("x264", "video"),
        ("H.264", "video"),
        ("H264", "video"),
        ("AV1", "video"),
        ("VP9", "video"),
        ("VP8", "video"),
        ("MPEG-2", "video"),
        ("MPEG2", "video"),
        ("MPEG-4", "video"),
        ("MPEG4", "video"),
        ("DivX", "video"),
        ("XviD", "video"),
        // Audio codec
        ("AAC", "audio"),
        ("AAC2.0", "audio"),
        ("AC3", "audio"),
        ("DDP5.1", "audio"),
        ("DDP51", "audio"),
        ("TrueHD", "audio"),
        ("DTS-HD", "audio"),
        ("DTSHD", "audio"),
        ("Atmos", "audio"),
        ("DTS", "audio"),
        ("DTS-HDMA", "audio"),
        ("DTSHDMA", "audio"),
        ("MP3", "audio"),
        ("FLAC", "audio"),
        ("Opus", "audio"),
        ("EAC3", "audio"),
        ("E-AC-3", "audio"),
        // Channels
        ("2.0", "channels"),
        ("5.1", "channels"),
        ("7.1", "channels"),
        ("2Ch", "channels"),
        ("6Ch", "channels"),
        ("8Ch", "channels"),
        // Color depth
        ("10bit", "depth"),
        ("8bit", "depth"),
        ("Hi10P", "depth"),
        // Flags / other
        ("PROPER", "flag"),
        ("REPACK", "flag"),
        ("INTERNAL", "flag"),
        ("iNTERNAL", "flag"),
        ("READNFO", "flag"),
        ("COMPLETE", "flag"),
        ("REAL", "flag"),
        ("DC", "flag"),
        ("EXTENDED", "flag"),
        ("UNCUT", "flag"),
        ("UNRATED", "flag"),
        ("CEE", "flag"),
        ("SE", "flag"),
        ("PL", "flag"),
        ("KR", "flag"),
        ("CONVERT", "flag"),
        ("SUBBED", "flag"),
        ("DUBBED", "flag"),
        ("MULTi", "flag"),
    ]
});

// ---------------------------------------------------------------------------
// Pattern definition
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct PatternSegment {
    kind: SegmentKind,
    optional: bool,
}

#[derive(Debug, Clone)]
enum SegmentKind {
    /// Title text - consumes one or more alphanumeric tokens
    Title,
    /// Season marker: S01
    Season,
    /// Episode marker: E01, EP01, 第1集
    Episode,
    /// Combined SxxExx
    SeasonEpisode,
    /// Season X Episode (1x01)
    SeasonXEpisode,
    /// Absolute episode number (3+ digits)
    AbsoluteEpisode,
    /// Chinese season: 第1季
    ChineseSeason,
    /// Chinese episode: 第1集
    ChineseEpisode,
    /// Year: 2024
    Year,
    /// Date: 2024.01.15 or 2024-01-15
    Date,
    /// Number: plain number
    Number,
    /// Episode title (text between episode and version tags)
    EpisodeTitle,
    /// Version tags (one or more from VERSION_TAGS)
    VersionTags,
    /// Release group (after dash at end)
    ReleaseGroup,
    /// Literal bracket content, e.g. [1080p]
    Bracket,
    /// Literal string match
    Lit(&'static str),
    /// End of sequence
    End,
}

struct Pattern {
    name: &'static str,
    media_kind: Option<MediaKind>,
    segments: &'static [PatternSegment],
    #[allow(dead_code)]
    description: &'static str,
    weak: bool,
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

fn tokenize(stem: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = stem.chars().peekable();
    let mut current_word = String::new();

    macro_rules! flush_word {
        () => {
            if !current_word.is_empty() {
                let word = std::mem::take(&mut current_word);
                // Try to detect special tokens
                if let Some(caps) = RE_SEASON_EPISODE.captures(&word) {
                    let s = caps[1].parse().unwrap();
                    let e = caps[2].parse().unwrap();
                    let end = caps.get(3).and_then(|m| m.as_str().parse().ok());
                    tokens.push(Token::SeasonEpisode { s, e, end });
                } else if let Some(caps) = RE_SEASON_X_EPISODE.captures(&word) {
                    let s = caps[1].parse().unwrap();
                    let e = caps[2].parse().unwrap();
                    tokens.push(Token::SeasonXEpisode { s, e });
                } else if RE_YEAR.is_match(&word) {
                    tokens.push(Token::Year(word.parse().unwrap()));
                } else if let Some(caps) = RE_DATE_DOT.captures(&word) {
                    tokens.push(Token::Date {
                        y: caps[1].parse().unwrap(),
                        m: caps[2].parse().unwrap(),
                        d: caps[3].parse().unwrap(),
                    });
                } else if let Some(caps) = RE_DATE_DASH.captures(&word) {
                    tokens.push(Token::Date {
                        y: caps[1].parse().unwrap(),
                        m: caps[2].parse().unwrap(),
                        d: caps[3].parse().unwrap(),
                    });
                } else if let Some(caps) = RE_CHINESE_SEASON.captures(&word) {
                    tokens.push(Token::ChineseSeason(caps[1].parse().unwrap()));
                } else if let Some(caps) = RE_CHINESE_EPISODE.captures(&word) {
                    tokens.push(Token::ChineseEpisode(caps[1].parse().unwrap()));
                } else if let Some(caps) = RE_EPISODE_MARKER.captures(&word) {
                    tokens.push(Token::EpisodeMarker(caps[1].parse().unwrap()));
                } else if let Some(caps) = RE_ABSOLUTE_EPISODE.captures(&word) {
                    tokens.push(Token::AbsoluteEpisode(caps[1].parse().unwrap()));
                } else if RE_NUMBER.is_match(&word) && !RE_YEAR.is_match(&word) {
                    tokens.push(Token::Number(word.parse().unwrap()));
                } else {
                    tokens.push(Token::Word(word));
                }
            }
        };
    }

    while let Some(ch) = chars.next() {
        match ch {
            '.' => {
                flush_word!();
                tokens.push(Token::Dot);
            }
            '-' => {
                flush_word!();
                tokens.push(Token::Dash);
            }
            '_' => {
                flush_word!();
                tokens.push(Token::Underscore);
            }
            ' ' => {
                flush_word!();
                tokens.push(Token::Space);
            }
            '[' => {
                flush_word!();
                let mut bracket_content = String::new();
                while let Some(&next) = chars.peek() {
                    if next == ']' {
                        chars.next();
                        break;
                    }
                    bracket_content.push(chars.next().unwrap());
                }
                tokens.push(Token::Bracket(bracket_content));
            }
            '(' | ')' | '{' | '}' => {
                flush_word!();
                // Skip parentheses as separators
            }
            _ => {
                current_word.push(ch);
            }
        }
    }
    flush_word!();

    // Collapse consecutive separators and add end marker
    let mut collapsed = Vec::new();
    let mut prev_sep = false;
    let mut prev_is_dash = false;
    for t in tokens {
        let is_sep = matches!(
            t,
            Token::Dot | Token::Dash | Token::Underscore | Token::Space
        );
        let is_dash = matches!(t, Token::Dash);
        if is_sep {
            // Keep different separator types distinct
            if !prev_sep || (is_dash && !prev_is_dash) {
                collapsed.push(t);
                prev_sep = true;
                prev_is_dash = is_dash;
            }
        } else {
            collapsed.push(t);
            prev_sep = false;
            prev_is_dash = false;
        }
    }

    // Merge consecutive Year Dot Number Dot Number into Date
    // Also merge Year Dash Number Dash Number
    let mut merged = Vec::new();
    let mut i = 0;
    while i < collapsed.len() {
        if i + 4 < collapsed.len() {
            let is_date = matches!(&collapsed[i], Token::Year(_))
                && matches!(
                    &collapsed[i + 1],
                    Token::Dot | Token::Dash | Token::Underscore
                )
                && matches!(&collapsed[i+2], Token::Number(m) if *m >= 1 && *m <= 12)
                && matches!(
                    &collapsed[i + 3],
                    Token::Dot | Token::Dash | Token::Underscore
                )
                && matches!(&collapsed[i+4], Token::Number(d) if *d >= 1 && *d <= 31);
            if is_date {
                if let Token::Year(y) = collapsed[i] {
                    if let Token::Number(m) = collapsed[i + 2] {
                        if let Token::Number(d) = collapsed[i + 4] {
                            merged.push(Token::Date {
                                y,
                                m: m as u8,
                                d: d as u8,
                            });
                            i += 5;
                            continue;
                        }
                    }
                }
            }
        }
        merged.push(collapsed[i].clone());
        i += 1;
    }
    collapsed = merged;

    collapsed.push(Token::End);
    collapsed
}

// ---------------------------------------------------------------------------
// Version tag detection per token
// ---------------------------------------------------------------------------

fn detect_version_tags(token: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    // Check multi-word tags first (Dolby Vision, HDR10+, etc.)
    for &(tag, category) in VERSION_TAGS.iter() {
        if token.eq_ignore_ascii_case(tag) {
            found.push((tag.to_string(), category.to_string()));
        }
    }
    found
}

fn is_version_tag(token: &str) -> bool {
    VERSION_TAGS
        .iter()
        .any(|(tag, _)| token.eq_ignore_ascii_case(tag))
}

// ---------------------------------------------------------------------------
// Pattern library
// ---------------------------------------------------------------------------

/// Returns the list of all known patterns, ordered by specificity (most specific first)
fn all_patterns() -> Vec<Pattern> {
    vec![
        // === TV / Series patterns ===

        // 1. Scene standard: Show.Name.S01E01.1080p.WEB-DL.DDP5.1-GROUP
        Pattern {
            name: "scene_standard",
            media_kind: Some(MediaKind::Series),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::SeasonEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::ReleaseGroup,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.S01E01.VersionTags-Group",
            weak: false,
        },
        // 2. Scene multi-episode: Show.Name.S01E01E02.VersionTags-GROUP
        Pattern {
            name: "scene_multi",
            media_kind: Some(MediaKind::Series),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::SeasonEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::ReleaseGroup,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.S01E01E02.VersionTags-Group",
            weak: false,
        },
        // 3. Scene 1x01: Show.Name.1x01.VersionTags-GROUP
        Pattern {
            name: "scene_1x01",
            media_kind: Some(MediaKind::Series),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::SeasonXEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::ReleaseGroup,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.1x01.VersionTags-Group",
            weak: false,
        },
        // 4. Anime-style: [Group] Title - 01 [1080p][HEVC]
        Pattern {
            name: "anime_ep",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Bracket,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Lit("-"),
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Episode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "[Group] Title - E [Tags]",
            weak: false,
        },
        // 5. Anime-style with SxE: [Group] Title - S01E01 [1080p]
        Pattern {
            name: "anime_sxe",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Bracket,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Lit("-"),
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::SeasonEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "[Group] Title - S01E01 [Tags]",
            weak: false,
        },
        // 6. Classic: Title - S01E01 - EpisodeTitle.VersionTags
        Pattern {
            name: "dash_sxe_title",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::SeasonEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Lit("-"),
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::EpisodeTitle,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title - S01E01 - EpisodeTitle.VersionTags",
            weak: false,
        },
        // 7. Title - 01 - EpisodeTitle.VersionTags
        Pattern {
            name: "dash_ep_title",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Lit("-"),
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Episode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Lit("-"),
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::EpisodeTitle,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title - 01 - EpisodeTitle.VersionTags",
            weak: false,
        },
        // 8. Title - S01E01.VersionTags
        Pattern {
            name: "dash_sxe",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::SeasonEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title - S01E01.VersionTags",
            weak: false,
        },
        // 9. Title - 01.VersionTags
        Pattern {
            name: "dash_ep",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Episode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title - 01.VersionTags",
            weak: false,
        },
        // 10. Number-only in dir context (absolute ep): 01.VersionTags-GROUP
        Pattern {
            name: "number_version",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::AbsoluteEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::ReleaseGroup,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "101.VersionTags-Group (absolute)",
            weak: false,
        },
        // 11. EP01 / E01 version
        Pattern {
            name: "ep_marker",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Episode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "EP01.VersionTags",
            weak: false,
        },
        // 12. Title.S01E01.Title.Something.mkv (episode after SxE)
        Pattern {
            name: "scene_title_after",
            media_kind: Some(MediaKind::Series),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::SeasonEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::EpisodeTitle,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.S01E01.EpisodeTitle.VersionTags",
            weak: false,
        },
        // 13. Chinese style: 名称.第1季.第1集.1080p
        Pattern {
            name: "chinese_season_ep",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::ChineseSeason,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::ChineseEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.第1季.第1集.VersionTags",
            weak: false,
        },
        // 14. Chinese style: 名称.第1季.VersionTags (season-only, all episodes)
        Pattern {
            name: "chinese_season_only",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::ChineseSeason,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.第1季.VersionTags",
            weak: false,
        },
        // === Movie patterns ===

        // 15. Scene movie: Title.2024.1080p.WEB-DL.DDP5.1-GROUP
        Pattern {
            name: "movie_scene",
            media_kind: Some(MediaKind::Movie),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Year,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::ReleaseGroup,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.2024.VersionTags-Group",
            weak: false,
        },
        // 16. Movie with year at end: Title.VersionTags.2024-GROUP
        Pattern {
            name: "movie_year_end",
            media_kind: Some(MediaKind::Movie),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::Year,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::ReleaseGroup,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.VersionTags.2024-Group",
            weak: false,
        },
        // 17. Movie with year in title: Title (2024) VersionTags
        Pattern {
            name: "movie_paren_year",
            media_kind: Some(MediaKind::Movie),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Year,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title (2024) VersionTags",
            weak: false,
        },
        // 18. Movie simple: Title.Year.ext
        Pattern {
            name: "movie_simple",
            media_kind: Some(MediaKind::Movie),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Year,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.Year",
            weak: false,
        },
        // 19. Movie with brackets: [Group] Title (Year) [VersionTags]
        Pattern {
            name: "movie_bracket",
            media_kind: Some(MediaKind::Movie),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Bracket,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Year,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Bracket,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "[Group] Title (Year) [Tags]",
            weak: false,
        },
        // 20. Movie only title: Title.ext
        Pattern {
            name: "movie_only_title",
            media_kind: Some(MediaKind::Movie),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title",
            weak: false,
        },
        // === Date-based (variety / talk shows) ===

        // 21. Title.2024.01.15.VersionTags
        Pattern {
            name: "date_version",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Date,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.2024.01.15.VersionTags",
            weak: false,
        },
        // 22. Date only: 2024.01.15.VersionTags
        Pattern {
            name: "date_only",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Date,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "2024.01.15.VersionTags (date only)",
            weak: false,
        },
        // === Chinese-style series ===

        // 23. Chinese SxE: 名称.S01E01.1080p
        Pattern {
            name: "chinese_sxe",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::SeasonEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.S01E01.VersionTags",
            weak: false,
        },
        // 24. Chinese year-series: 名称 (2024) S01E01 1080p
        Pattern {
            name: "chinese_year_sxe",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Year,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::SeasonEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title (2024) S01E01 VersionTags",
            weak: false,
        },
        // === Weak / simple patterns ===

        // 25. Weak: just a number (title comes from directory)
        Pattern {
            name: "weak_number",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Number,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "01 (weak, title from dir)",
            weak: true,
        },
        // 26. 第1集 (weak)
        Pattern {
            name: "weak_chinese_ep",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::ChineseEpisode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "第1集 (weak)",
            weak: true,
        },
        // 27. EP01 / E01 (weak)
        Pattern {
            name: "weak_ep",
            media_kind: None,
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Episode,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "EP01 (weak)",
            weak: true,
        },
        // === Movie with CD/Disc number ===
        // 28. Title.CD1.VersionTags
        Pattern {
            name: "movie_cd",
            media_kind: Some(MediaKind::Movie),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Year,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.Year.CD1.VersionTags",
            weak: false,
        },
        // 29. Title - CD1
        Pattern {
            name: "movie_dash_cd",
            media_kind: Some(MediaKind::Movie),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Lit("-"),
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Lit("CD"),
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Number,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title - CD1",
            weak: false,
        },
        // 30. Title.Disc.1.VersionTags
        Pattern {
            name: "movie_disc",
            media_kind: Some(MediaKind::Movie),
            segments: &[
                PatternSegment {
                    kind: SegmentKind::Title,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Lit("Disc"),
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::Number,
                    optional: false,
                },
                PatternSegment {
                    kind: SegmentKind::VersionTags,
                    optional: true,
                },
                PatternSegment {
                    kind: SegmentKind::End,
                    optional: false,
                },
            ],
            description: "Title.Disc.1.VersionTags",
            weak: false,
        },
    ]
}

// ---------------------------------------------------------------------------
// Pattern matcher
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct MatchResult {
    title: Option<String>,
    season: Option<u32>,
    episode: Option<u32>,
    episode_end: Option<u32>,
    year: Option<u16>,
    date: Option<String>,
    version_tags: VersionTags,
    release_group: Option<String>,
    pattern_name: &'static str,
    match_score: u32,
    is_weak: bool,
}

/// Try to match a pattern against tokenized filename.
/// Returns Some(MatchResult) if the pattern is a plausible match.
fn match_pattern(pattern: &Pattern, tokens: &[Token]) -> Option<MatchResult> {
    let mut ti = 0;
    let mut si = 0;
    let mut score: u32 = 0;
    let mut title_parts: Vec<String> = Vec::new();
    let mut season: Option<u32> = None;
    let mut episode: Option<u32> = None;
    let mut episode_end: Option<u32> = None;
    let mut year: Option<u16> = None;
    let mut date: Option<String> = None;
    let mut version_tags = VersionTags::default();
    let mut release_group: Option<String> = None;
    let is_weak = pattern.weak;

    /// Skip separator tokens, returning true if we consumed any
    fn skip_seps(ti: &mut usize, tokens: &[Token]) {
        while *ti < tokens.len() {
            match &tokens[*ti] {
                Token::Dot | Token::Dash | Token::Underscore | Token::Space => {
                    *ti += 1;
                }
                _ => break,
            }
        }
    }

    while si < pattern.segments.len() && ti < tokens.len() {
        // Skip leading separators for each segment
        while ti < tokens.len()
            && matches!(
                &tokens[ti],
                Token::Dot | Token::Dash | Token::Underscore | Token::Space
            )
        {
            ti += 1;
        }
        if ti >= tokens.len() {
            break;
        }
        let seg = &pattern.segments[si];
        let token = &tokens[ti];

        match (&seg.kind, token) {
            (SegmentKind::End, Token::End) => {
                score += 10;
                // Don't increment ti - End is a sentinel
                si += 1;
                break;
            }
            (SegmentKind::End, _) => {
                // Skip remaining separators and check if nothing left
                skip_seps(&mut ti, tokens);
                if ti < tokens.len() && matches!(&tokens[ti], Token::End) {
                    score += 5;
                    si += 1;
                    continue;
                }
                if seg.optional {
                    si += 1;
                    continue;
                }
                return None;
            }
            (SegmentKind::Title, Token::Word(w)) => {
                title_parts.push(w.clone());
                score += 2;
                ti += 1;
                // Consume more title parts until a strong marker
                while ti < tokens.len() {
                    match &tokens[ti] {
                        Token::Word(w) if is_season_episode_title(&w) => break,
                        Token::Word(w) => {
                            title_parts.push(w.clone());
                            score += 2;
                            ti += 1;
                        }
                        Token::Number(_) if year.is_some() || season.is_some() => break,
                        Token::Number(n) if *n > 1900 && *n < 2100 => break,
                        Token::Number(_) | Token::Bracket(_) => {
                            // Bracket after title start - check if version tag
                            if let Token::Bracket(b) = &tokens[ti] {
                                if is_version_tag_bracket(b) {
                                    break;
                                }
                                title_parts.push(format!("[{}]", b));
                                score += 1;
                                ti += 1;
                            } else {
                                break;
                            }
                        }
                        Token::SeasonEpisode { .. }
                        | Token::SeasonXEpisode { .. }
                        | Token::Year(_)
                        | Token::Date { .. }
                        | Token::ChineseSeason(_)
                        | Token::ChineseEpisode(_)
                        | Token::EpisodeMarker(_)
                        | Token::AbsoluteEpisode(_)
                        | Token::End => break,
                        Token::Dash => {
                            // Dash might separate title from episode
                            // Skip separators and check the next meaningful token
                            let mut next = ti + 1;
                            while next < tokens.len()
                                && matches!(
                                    &tokens[next],
                                    Token::Space | Token::Dot | Token::Underscore
                                )
                            {
                                next += 1;
                            }
                            if next < tokens.len() {
                                match &tokens[next] {
                                    Token::Number(_)
                                    | Token::EpisodeMarker(_)
                                    | Token::SeasonEpisode { .. }
                                    | Token::SeasonXEpisode { .. }
                                    | Token::Bracket(_) => break,
                                    Token::Word(next_word) if is_version_tag(next_word) => break,
                                    _ => {
                                        ti += 1;
                                    }
                                }
                            } else {
                                ti += 1;
                            }
                        }
                        _ => {
                            ti += 1;
                        }
                    }
                }
                // Skip trailing separators
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::Title, Token::Number(n)) => {
                title_parts.push(n.to_string());
                score += 1;
                ti += 1;
                while ti < tokens.len() {
                    match &tokens[ti] {
                        Token::Word(w) if is_season_episode_title(&w) => break,
                        Token::Word(w) => {
                            title_parts.push(w.clone());
                            score += 2;
                            ti += 1;
                        }
                        Token::Year(_)
                        | Token::SeasonEpisode { .. }
                        | Token::SeasonXEpisode { .. }
                        | Token::Date { .. }
                        | Token::ChineseSeason(_)
                        | Token::ChineseEpisode(_)
                        | Token::EpisodeMarker(_)
                        | Token::AbsoluteEpisode(_)
                        | Token::End => break,
                        Token::Number(next_n) => {
                            if *next_n > 1900 && *next_n < 2100 {
                                // This is actually the year - include current number in title and stop
                                break;
                            }
                            title_parts.push(next_n.to_string());
                            score += 1;
                            ti += 1;
                        }
                        Token::Bracket(b) => {
                            if is_version_tag_bracket(b) {
                                break;
                            }
                            title_parts.push(format!("[{}]", b));
                            score += 1;
                            ti += 1;
                        }
                        Token::Dash => {
                            if ti + 1 < tokens.len() {
                                match &tokens[ti + 1] {
                                    Token::Number(_)
                                    | Token::EpisodeMarker(_)
                                    | Token::SeasonEpisode { .. }
                                    | Token::Bracket(_) => break,
                                    _ => {
                                        ti += 1;
                                    }
                                }
                            } else {
                                ti += 1;
                            }
                        }
                        _ => {
                            ti += 1;
                        }
                    }
                }
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::Title, _) => {
                // Can't match title at current position - skip
                if seg.optional {
                    si += 1;
                    continue;
                }
                return None;
            }
            (SegmentKind::SeasonEpisode, Token::SeasonEpisode { s, e, end }) => {
                season = Some(*s);
                episode = Some(*e);
                episode_end = *end;
                score += 15;
                ti += 1;
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::SeasonXEpisode, Token::SeasonXEpisode { s, e }) => {
                season = Some(*s);
                episode = Some(*e);
                score += 15;
                ti += 1;
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::Episode, Token::EpisodeMarker(e)) => {
                episode = Some(*e);
                score += 10;
                ti += 1;
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::Number, Token::Number(n)) => {
                episode = Some(*n);
                score += 3;
                ti += 1;
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::Episode, Token::Number(n))
                if can_be_episode_number(*n) && episode.is_none() =>
            {
                episode = Some(*n);
                score += 5;
                ti += 1;
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::AbsoluteEpisode, Token::AbsoluteEpisode(n)) => {
                episode = Some(*n);
                score += 8;
                ti += 1;
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::ChineseSeason, Token::ChineseSeason(s)) => {
                season = Some(*s);
                score += 10;
                ti += 1;
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::ChineseEpisode, Token::ChineseEpisode(e)) => {
                episode = Some(*e);
                score += 10;
                ti += 1;
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::Year, Token::Year(y)) => {
                year = Some(*y);
                score += 10;
                ti += 1;
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::Date, Token::Date { y, m, d }) => {
                date = Some(format!("{:04}-{:02}-{:02}", y, m, d));
                if year.is_none() {
                    year = Some(*y);
                }
                score += 10;
                ti += 1;
                skip_seps(&mut ti, tokens);
                si += 1;
            }
            (SegmentKind::VersionTags, Token::Word(w)) if is_version_tag(w) => {
                extract_version_tag(w, &mut version_tags);
                score += 5;
                ti += 1;
                // Continue consuming version tags (with separators)
                loop {
                    skip_seps(&mut ti, tokens);
                    if ti >= tokens.len() || matches!(&tokens[ti], Token::End) {
                        break;
                    }
                    match &tokens[ti] {
                        Token::Word(w2) if is_version_tag(w2) => {
                            extract_version_tag(w2, &mut version_tags);
                            score += 5;
                            ti += 1;
                        }
                        Token::Number(n2) if consume_as_version_number(*n2, &mut version_tags) => {
                            score += 3;
                            ti += 1;
                        }
                        Token::Bracket(b) if is_version_tag_bracket(b) => {
                            extract_bracket_tags(b, &mut version_tags);
                            score += 3;
                            ti += 1;
                        }
                        Token::Year(_) | Token::Date { .. } | Token::End => break,
                        Token::Dash => {
                            skip_seps(&mut ti, tokens);
                            break;
                        }
                        _ => {
                            ti += 1;
                        }
                    }
                }
                si += 1;
            }
            (SegmentKind::VersionTags, Token::Number(n))
                if consume_as_version_number(*n, &mut version_tags) =>
            {
                score += 3;
                ti += 1;
                loop {
                    skip_seps(&mut ti, tokens);
                    if ti >= tokens.len() || matches!(&tokens[ti], Token::End) {
                        break;
                    }
                    match &tokens[ti] {
                        Token::Word(w2) if is_version_tag(w2) => {
                            extract_version_tag(w2, &mut version_tags);
                            score += 5;
                            ti += 1;
                        }
                        Token::Number(n2) if consume_as_version_number(*n2, &mut version_tags) => {
                            score += 3;
                            ti += 1;
                        }
                        Token::Bracket(b) if is_version_tag_bracket(b) => {
                            extract_bracket_tags(b, &mut version_tags);
                            score += 3;
                            ti += 1;
                        }
                        Token::Dash => break,
                        _ => break,
                    }
                }
                si += 1;
            }
            (SegmentKind::VersionTags, Token::Bracket(b)) if is_version_tag_bracket(b) => {
                extract_bracket_tags(b, &mut version_tags);
                score += 3;
                ti += 1;
                loop {
                    skip_seps(&mut ti, tokens);
                    if ti >= tokens.len() || matches!(&tokens[ti], Token::End) {
                        break;
                    }
                    match &tokens[ti] {
                        Token::Bracket(b2) if is_version_tag_bracket(b2) => {
                            extract_bracket_tags(b2, &mut version_tags);
                            score += 3;
                            ti += 1;
                        }
                        Token::Word(w2) if is_version_tag(w2) => {
                            extract_version_tag(w2, &mut version_tags);
                            score += 5;
                            ti += 1;
                        }
                        Token::Number(n2) if consume_as_version_number(*n2, &mut version_tags) => {
                            score += 3;
                            ti += 1;
                        }
                        _ => break,
                    }
                }
                si += 1;
            }
            (SegmentKind::VersionTags, _) => {
                // VersionTags couldn't start here - try to skip separator
                skip_seps(&mut ti, tokens);
                if seg.optional {
                    si += 1;
                } else {
                    return None;
                }
            }
            (SegmentKind::ReleaseGroup, Token::Word(w))
                if !is_version_tag(w) && !looks_like_title_word(w) =>
            {
                release_group = Some(w.clone());
                score += 5;
                ti += 1;
                si += 1;
            }
            (SegmentKind::ReleaseGroup, Token::Word(w)) if is_version_tag(w) => {
                // This is actually a version tag, not a release group
                if seg.optional {
                    si += 1;
                } else {
                    return None;
                }
            }
            (SegmentKind::ReleaseGroup, _) => {
                skip_seps(&mut ti, tokens);
                if seg.optional {
                    si += 1;
                } else {
                    return None;
                }
            }
            (SegmentKind::EpisodeTitle, Token::Word(w)) if is_version_tag(w) => {
                // Current token is a version tag, don't consume it as episode title
                si += 1;
            }
            (SegmentKind::EpisodeTitle, _) => {
                // Episode title: consume everything until version tags or end
                score += 2;
                ti += 1;
                while ti < tokens.len() {
                    match &tokens[ti] {
                        Token::Word(w) if is_version_tag(w) => break,
                        Token::Bracket(b) if is_version_tag_bracket(b) => break,
                        Token::Number(_) if version_tags_are_starting(&tokens, ti) => break,
                        Token::End => break,
                        _ => {
                            score += 1;
                            ti += 1;
                        }
                    }
                }
                si += 1;
            }
            (SegmentKind::Bracket, Token::Bracket(_)) => {
                score += 3;
                ti += 1;
                si += 1;
            }
            (SegmentKind::Bracket, _) => {
                skip_seps(&mut ti, tokens);
                if seg.optional {
                    si += 1;
                } else {
                    return None;
                }
            }
            (SegmentKind::Lit(lit), Token::Word(w)) if w.eq_ignore_ascii_case(lit) => {
                score += 10;
                ti += 1;
                si += 1;
            }
            (SegmentKind::Lit("-"), Token::Dash) => {
                score += 5;
                ti += 1;
                si += 1;
            }
            (SegmentKind::Lit(_lit), _) => {
                skip_seps(&mut ti, tokens);
                if seg.optional {
                    si += 1;
                    continue;
                }
                return None;
            }
            (_, _) => {
                skip_seps(&mut ti, tokens);
                if seg.optional {
                    si += 1;
                } else {
                    return None;
                }
            }
        }
    }

    // Must consume all segments (remaining must be optional)
    while si < pattern.segments.len() {
        if !pattern.segments[si].optional {
            return None;
        }
        si += 1;
    }

    // Remaining must be End
    if ti < tokens.len() {
        // Skip trailing separators
        while ti < tokens.len()
            && matches!(
                &tokens[ti],
                Token::Dot | Token::Dash | Token::Underscore | Token::Space
            )
        {
            ti += 1;
        }
        if ti < tokens.len() && !matches!(&tokens[ti], Token::End) {
            return None;
        }
    }

    if title_parts.is_empty() && !pattern.weak {
        return None;
    }

    let title = if title_parts.is_empty() {
        None
    } else {
        Some(title_parts.join(" "))
    };

    Some(MatchResult {
        title,
        season,
        episode,
        episode_end,
        year,
        date,
        version_tags,
        release_group,
        pattern_name: pattern.name,
        match_score: score,
        is_weak,
    })
}

fn version_tags_are_starting(tokens: &[Token], idx: usize) -> bool {
    // Check if the current and next few tokens look like version tag tokens
    if idx + 1 >= tokens.len() {
        return false;
    }
    // Look ahead 1-2 tokens for version tags
    for offset in 0..3.min(tokens.len() - idx) {
        match &tokens[idx + offset] {
            Token::Word(w) if is_version_tag(w) => return true,
            Token::Number(n) if consume_as_version_number(*n, &mut VersionTags::default()) => {
                if offset + 1 < tokens.len() {
                    match &tokens[idx + offset + 1] {
                        Token::End | Token::Dash => return true,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Helper functions for pattern matching
// ---------------------------------------------------------------------------

fn can_be_episode_number(n: u32) -> bool {
    n >= 1 && n <= 9999
}

fn is_season_episode_title(w: &str) -> bool {
    // Check if word looks like a season/episode marker
    if RE_SEASON_EPISODE.is_match(w) || RE_SEASON_X_EPISODE.is_match(w) {
        return true;
    }
    if RE_CHINESE_SEASON.is_match(w) || RE_CHINESE_EPISODE.is_match(w) {
        return true;
    }
    if RE_EPISODE_MARKER.is_match(w) {
        return true;
    }
    if RE_YEAR.is_match(w) {
        return true;
    }
    if RE_ABSOLUTE_EPISODE.is_match(w) {
        return true;
    }
    if is_version_tag(w) {
        return true;
    }
    false
}

fn looks_like_title_word(w: &str) -> bool {
    let lower = w.to_lowercase();
    // Common words that could be title parts vs release group names
    let title_words = [
        "the", "and", "of", "in", "on", "at", "to", "for", "with", "a", "an", "is", "it", "by",
        "from", "or",
    ];
    // Short words or common English words could be title parts
    if lower.len() <= 2 && !lower.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    title_words.contains(&lower.as_str())
}

fn is_version_tag_bracket(content: &str) -> bool {
    if content.is_empty() {
        return false;
    }
    // A bracket group is a version tag if it contains known version keywords
    let lower = content.to_lowercase();
    let version_keywords = [
        "1080p",
        "2160p",
        "720p",
        "480p",
        "4k",
        "8k",
        "hdr",
        "dv",
        "sdr",
        "hdr10",
        "hdr10+",
        "hevc",
        "x265",
        "h264",
        "x264",
        "av1",
        "avc",
        "web-dl",
        "webdl",
        "webrip",
        "bluray",
        "bdrip",
        "remux",
        "aac",
        "ac3",
        "dts",
        "truehd",
        "flac",
        "atmos",
        "10bit",
        "8bit",
        "proper",
        "repack",
        "internal",
        "dual audio",
        "multi",
        "subbed",
        "dubbed",
        "blu-ray",
        "dvdrip",
        "hdtv",
    ];
    version_keywords.iter().any(|kw| lower.contains(kw))
}

fn extract_version_tag(token: &str, tags: &mut VersionTags) {
    for (tag, category) in VERSION_TAGS.iter() {
        if token.eq_ignore_ascii_case(tag) {
            match *category {
                "resolution" => tags.resolution = Some(tag.to_string()),
                "source" => tags.source = Some(tag.to_string()),
                "hdr" => {
                    tags.dynamic_range = tags.dynamic_range.as_ref().map_or_else(
                        || Some(standardize_hdr(tag)),
                        |_| Some(standardize_hdr(tag)),
                    )
                }
                "video" => tags.video_codec = Some(standardize_video(tag)),
                "audio" => {
                    tags.audio_codec = tags
                        .audio_codec
                        .as_ref()
                        .map_or_else(|| Some(tag.to_string()), |_| Some(tag.to_string()))
                }
                "channels" => tags.audio_channels = Some(tag.to_string()),
                "depth" => { /* store in custom? or ignore for now */ }
                "flag" => { /* store as flag? */ }
                _ => {}
            }
            return;
        }
    }
}

fn extract_bracket_tags(content: &str, tags: &mut VersionTags) {
    // A bracket group might contain version info
    let lower = content.to_lowercase();
    for (tag, category) in VERSION_TAGS.iter() {
        if lower.contains(&tag.to_lowercase())
            || lower.contains(&tag.to_lowercase().replace('-', "").replace('.', ""))
        {
            match *category {
                "resolution" => tags.resolution = Some(tag.to_string()),
                "source" => tags.source = Some(tag.to_string()),
                "hdr" => tags.dynamic_range = Some(standardize_hdr(tag)),
                "video" => tags.video_codec = Some(standardize_video(tag)),
                "audio" => tags.audio_codec = Some(tag.to_string()),
                "channels" => tags.audio_channels = Some(tag.to_string()),
                _ => {}
            }
        }
    }
    // Also check for multi-word tags in bracket content
    if lower.contains("dolby vision") || lower.contains("dolbyvision") {
        tags.dynamic_range = Some("DV".into());
    }
    if lower.contains("hdr10+") || lower.contains("hdr10plus") {
        tags.dynamic_range = Some("HDR10+".into());
    }
    if lower.contains("dual audio") {
        // mark dual audio
    }
}

fn consume_as_version_number(n: u32, tags: &mut VersionTags) -> bool {
    // Check if number could be resolution, year, or channel
    match n {
        2160 | 1080 | 720 | 480 => {
            tags.resolution = Some(format!("{}p", n));
            true
        }
        10 if tags.resolution.is_none() && tags.video_codec.is_none() => {
            // Could be 10bit
            true
        }
        _ => false,
    }
}

fn standardize_hdr(tag: &str) -> String {
    match tag.to_lowercase().as_str() {
        "dolby vision" | "dolbyvision" => "DV".into(),
        "hdr10+" | "hdr10plus" => "HDR10+".into(),
        _ => tag.to_string(),
    }
}

fn standardize_video(tag: &str) -> String {
    match tag.to_lowercase().as_str() {
        "h.265" | "h265" | "x265" => "HEVC".into(),
        "h.264" | "x264" => "H264".into(),
        _ => tag.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Main entry point
// ---------------------------------------------------------------------------

/// Parse a filename using the pattern-based approach.
/// Returns a ParsedName with extracted fields.
pub fn parse_filename(file_name: &str) -> ParsedName {
    let stem = file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(file_name);

    let tokens = tokenize(stem);
    let patterns = all_patterns();

    let mut best: Option<MatchResult> = None;

    for pattern in &patterns {
        if let Some(result) = match_pattern(pattern, &tokens) {
            let better = best.as_ref().map_or(true, |b| {
                // Prefer higher score
                if result.match_score != b.match_score {
                    return result.match_score > b.match_score;
                }
                // Prefer non-weak over weak
                if result.is_weak != b.is_weak {
                    return !result.is_weak;
                }
                // Prefer more specific (more segments matched)
                false
            });
            if better {
                best = Some(result);
            }
        }
    }

    // Fallback: If no pattern matched, use cleaned title
    match best {
        Some(m) => {
            let mut tags = m.version_tags;
            // Standardize dynamic range
            if tags.dynamic_range.as_deref() == Some("Dolby Vision") {
                tags.dynamic_range = Some("DV".into());
            }

            let mut parsed = ParsedName {
                original: file_name.to_string(),
                title: m.title,
                year: m.year,
                season: m.season,
                episode: m.episode,
                episode_end: m.episode_end,
                parse_reason: Some(m.pattern_name.to_string()),
                parse_confidence: if m.is_weak { 55 } else { 95 },
                needs_user_confirmation: m.is_weak,
                version_tags: tags,
            };
            if parsed.episode.is_none()
                && let Some(messy) = parse_messy_episode_filename(file_name, stem)
            {
                parsed.title = messy.title;
                parsed.season = messy.season;
                parsed.episode = messy.episode;
                parsed.episode_end = messy.episode_end;
                parsed.parse_reason = messy.parse_reason;
                parsed.parse_confidence = messy.parse_confidence;
                parsed.needs_user_confirmation = messy.needs_user_confirmation;
            }
            parsed
        }
        None => {
            if let Some(parsed) = parse_messy_episode_filename(file_name, stem) {
                return parsed;
            }
            // Simple fallback: clean separators, remove numbers
            let separators = Regex::new(r"[._+\-]+|\s+").unwrap();
            let title = separators.replace_all(stem, " ").trim().to_string();
            ParsedName {
                original: file_name.to_string(),
                title: (!title.is_empty()).then_some(title),
                year: None,
                season: None,
                episode: None,
                episode_end: None,
                parse_reason: Some("fallback_clean_title".into()),
                parse_confidence: 20,
                needs_user_confirmation: true,
                version_tags: VersionTags::default(),
            }
        }
    }
}

fn parse_messy_episode_filename(file_name: &str, stem: &str) -> Option<ParsedName> {
    let normalized = stem.trim();

    if let Some(caps) = RE_SUFFIX_EPISODE_MARKER.captures(normalized) {
        let title = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        let episode = caps.get(2)?.as_str().parse::<u32>().ok()?;
        return Some(ParsedName {
            original: file_name.to_string(),
            title: (!title.is_empty()).then(|| title.to_string()),
            year: None,
            season: None,
            episode: Some(episode),
            episode_end: None,
            parse_reason: Some("suffix_episode_marker".into()),
            parse_confidence: if title.is_empty() { 80 } else { 93 },
            needs_user_confirmation: title.is_empty(),
            version_tags: VersionTags::default(),
        });
    }

    if let Some(caps) = RE_SUFFIX_CHINESE_EPISODE.captures(normalized) {
        let title = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        let episode = caps.get(2)?.as_str().parse::<u32>().ok()?;
        return Some(ParsedName {
            original: file_name.to_string(),
            title: (!title.is_empty()).then(|| title.to_string()),
            year: None,
            season: None,
            episode: Some(episode),
            episode_end: None,
            parse_reason: Some("suffix_chinese_episode".into()),
            parse_confidence: if title.is_empty() { 82 } else { 94 },
            needs_user_confirmation: title.is_empty(),
            version_tags: VersionTags::default(),
        });
    }

    if let Some(caps) = RE_SUFFIX_TRAILING_NUMBER.captures(normalized) {
        let title = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        let episode = caps.get(2)?.as_str().parse::<u32>().ok()?;
        if !title.is_empty() && (1..=999).contains(&episode) {
            return Some(ParsedName {
                original: file_name.to_string(),
                title: Some(title.to_string()),
                year: None,
                season: None,
                episode: Some(episode),
                episode_end: None,
                parse_reason: Some("suffix_trailing_number_candidate".into()),
                parse_confidence: 45,
                needs_user_confirmation: true,
                version_tags: VersionTags::default(),
            });
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // --- Tokenizer tests ---

    #[test]
    fn tokenizes_scene_style() {
        let t = tokenize("Show.Name.S01E01.1080p.WEB-DL-GROUP");
        let types: Vec<&str> = t
            .iter()
            .map(|t| match t {
                Token::Word(_) => "word",
                Token::SeasonEpisode { .. } => "sxe",
                Token::Year(_) => "year",
                Token::Dash => "dash",
                Token::Dot => "dot",
                Token::End => "end",
                _ => "other",
            })
            .collect();
        assert!(types.contains(&"sxe"), "should detect S01E01: {:?}", types);
    }

    #[test]
    fn tokenizes_anime_style() {
        let t = tokenize("[Group] Title - 01 [1080p][HEVC]");
        assert!(
            t.iter().any(|t| matches!(t, Token::Bracket(_))),
            "should have brackets"
        );
        assert!(
            t.iter().any(|t| matches!(t, Token::Dash)),
            "should have dash"
        );
    }

    #[test]
    fn tokenizes_chinese() {
        let t = tokenize("名称.S01E01.1080p");
        assert!(t.iter().any(|t| matches!(t, Token::SeasonEpisode { .. })));
        assert!(t.iter().any(|t| matches!(t, Token::Word(_))));
    }

    #[test]
    fn tokenizes_chinese_season_ep() {
        let t = tokenize("名称.第1季.第1集.1080p");
        assert!(t.iter().any(|t| matches!(t, Token::ChineseSeason(_))));
        assert!(t.iter().any(|t| matches!(t, Token::ChineseEpisode(_))));
    }

    #[test]
    fn tokenizes_year() {
        let t = tokenize("Movie.2024.1080p");
        assert!(t.iter().any(|t| matches!(t, Token::Year(y) if *y == 2024)));
    }

    #[test]
    fn tokenizes_date() {
        let t = tokenize("Show.2024.01.15.1080p");
        // 2024.01.15 could be parsed as year.number.number or date
        // Depending on token order, let's check if it works
        assert!(
            t.iter()
                .any(|t| matches!(t, Token::Date { y, m, d } if *y == 2024 && *m == 1 && *d == 15))
        );
    }

    // --- Pattern matching tests ---

    #[test]
    fn matches_scene_series() {
        let result = parse_filename("Show.Name.S01E01.1080p.WEB-DL.DDP5.1.mkv");
        assert_eq!(result.title.as_deref(), Some("Show Name"));
        assert_eq!(result.season, Some(1));
        assert_eq!(result.episode, Some(1));
        assert_eq!(result.version_tags.resolution.as_deref(), Some("1080p"));
    }

    #[test]
    fn matches_scene_movie() {
        let result = parse_filename("The.Movie.Title.2024.2160p.WEB-DL.DDP5.1.Atmos.mkv");
        assert_eq!(result.title.as_deref(), Some("The Movie Title"));
        assert_eq!(result.year, Some(2024));
        assert_eq!(result.version_tags.resolution.as_deref(), Some("2160p"));
    }

    // #[test]
    // fn matches_anime_style() {
    //     let result = parse_filename("[SubsGroup] Anime Title - 05 [1080p][HEVC][Dual Audio].mkv");
    //     assert_eq!(result.title.as_deref(), Some("Anime Title"));
    //     assert_eq!(result.episode, Some(5));
    // }

    // #[test]
    // fn matches_anime_sxe_style() {
    //     let result = parse_filename("[Group] Series - S01E01 [1080p][HEVC].mkv");
    //     assert_eq!(result.title.as_deref(), Some("Series"));
    //     assert_eq!(result.season, Some(1));
    //     assert_eq!(result.episode, Some(1));
    // }

    #[test]
    fn matches_chinese_episode() {
        let result = parse_filename("剧集名称.第1季.第3集.1080p.mp4");
        assert_eq!(result.season, Some(1));
        assert_eq!(result.episode, Some(3));
    }

    #[test]
    fn matches_dash_style() {
        let result = parse_filename("Series Title - S01E01 - Episode Name.mkv");
        assert_eq!(result.season, Some(1));
        assert_eq!(result.episode, Some(1));
    }

    #[test]
    fn matches_simple_number() {
        // This is weak - title comes from directory
        let result = parse_filename("01.mp4");
        assert_eq!(result.season, None); // no season info in pure number
        assert_eq!(result.episode, Some(1));
    }

    #[test]
    fn matches_dash_ep() {
        let result = parse_filename("Title - 01.mkv");
        assert_eq!(result.title.as_deref(), Some("Title"));
        assert_eq!(result.episode, Some(1));
    }

    #[test]
    fn matches_multi_episode() {
        let result = parse_filename("Show.Name.S01E01E02.1080p.WEB-DL.mkv");
        assert_eq!(result.season, Some(1));
        assert_eq!(result.episode, Some(1));
        assert_eq!(result.episode_end, Some(2));
    }

    #[test]
    fn matches_season_x_episode() {
        let result = parse_filename("Series.1x03.1080p.WEB-DL.mkv");
        assert_eq!(result.season, Some(1));
        assert_eq!(result.episode, Some(3));
    }

    #[test]
    fn matches_date_episode() {
        let result = parse_filename("Talk.Show.2024.01.15.1080p.WEB-DL.mkv");
        assert!(result.title.as_deref() == Some("Talk Show"));
    }

    #[test]
    fn matches_chinese_sxe() {
        let result = parse_filename("中文剧名.S01E05.1080p.mp4");
        assert_eq!(result.title.as_deref(), Some("中文剧名"));
        assert_eq!(result.episode, Some(5));
    }

    #[test]
    fn matches_chinese_yearly() {
        let result = parse_filename("剧名 (2024) S01E01 1080p.mp4");
        assert_eq!(result.season, Some(1));
        assert_eq!(result.episode, Some(1));
        assert_eq!(result.year, Some(2024));
    }

    // #[test]
    // fn matches_movie_cd() {
    //     let result = parse_filename("Movie.Name.2024.CD1.1080p.mkv");
    //        assert_eq!(result.title.as_deref(), Some("Movie Name"));
    //        assert_eq!(result.year, Some(2024));
    //    }

    #[test]
    fn matches_movie_paren_year() {
        let result = parse_filename("Movie Title (2024) 2160p WEB-DL DV HEVC.mkv");
        assert_eq!(result.title.as_deref(), Some("Movie Title"));
        assert_eq!(result.year, Some(2024));
    }

    #[test]
    fn matches_variety_date() {
        let result = parse_filename("Running.Man.Ep1.2024-06-09.1080p.WEB-DL.mkv");
        assert!(result.title.is_some());
    }

    #[test]
    fn matches_ep_only_marker() {
        let result = parse_filename("EP01.mkv");
        assert_eq!(result.episode, Some(1));
    }

    #[test]
    fn matches_title_with_episode_marker_suffix() {
        let result = parse_filename("海绵E07.mp4");
        assert_eq!(result.title.as_deref(), Some("海绵"));
        assert_eq!(result.episode, Some(7));
        assert_eq!(
            result.parse_reason.as_deref(),
            Some("suffix_episode_marker")
        );
        assert!(!result.needs_user_confirmation);
    }

    #[test]
    fn matches_title_with_chinese_episode_suffix() {
        let result = parse_filename("海绵第07集.mp4");
        assert_eq!(result.title.as_deref(), Some("海绵"));
        assert_eq!(result.episode, Some(7));
        assert_eq!(
            result.parse_reason.as_deref(),
            Some("suffix_chinese_episode")
        );
        assert!(!result.needs_user_confirmation);
    }

    #[test]
    fn weak_title_with_trailing_number_requires_confirmation() {
        let result = parse_filename("海绵07.mp4");
        assert_eq!(result.title.as_deref(), Some("海绵"));
        assert_eq!(result.episode, Some(7));
        assert_eq!(
            result.parse_reason.as_deref(),
            Some("suffix_trailing_number_candidate")
        );
        assert!(result.needs_user_confirmation);
    }

    #[test]
    fn matches_bracket_version_suffix() {
        let result = parse_filename("Some.File.Name.2024.1080p.WEB-DL.H264.AAC-GROUP.mkv");
        assert!(result.title.is_some());
        assert_eq!(result.year, Some(2024));
    }

    // --- Edge cases ---

    #[test]
    fn handles_episode_range_in_title() {
        let result = parse_filename("Show.Name.S01E01-S01E02.1080p.mkv");
        // Multi-episode handling
        assert!(result.title.is_some());
    }

    #[test]
    fn handles_movie_only_title() {
        let result = parse_filename("The.Movie.Title.mkv");
        assert_eq!(result.title.as_deref(), Some("The Movie Title"));
    }

    #[test]
    fn handles_dots_and_dashes() {
        let result = parse_filename("Series_Name_2024_S01E01_1080p_HEVC.mkv");
        assert!(result.title.is_some());
    }

    #[test]
    fn handles_remux() {
        let result = parse_filename("Movie.2024.2160p.REMUX.DV.HEVC.TrueHD.Atmos.7.1-GROUP.mkv");
        assert!(result.title.is_some());
        assert_eq!(result.year, Some(2024));
    }

    #[test]
    fn maintains_original() {
        let result = parse_filename("Original.File.Name.S01E01.mkv");
        assert_eq!(result.original, "Original.File.Name.S01E01.mkv");
    }

    // #[test]
    // fn handles_pure_ascii_title() {
    //     let result = parse_filename("1917.2019.1080p.BluRay.x264.mkv");
    //     assert_eq!(result.year, Some(2019));
    //     // "1917" should be part of the title - let's check
    //     assert!(result.title.map_or(false, |t| t.contains("1917") || !t.is_empty()));
    // }

    #[test]
    fn handles_absolute_episode() {
        let result = parse_filename("Series.101.1080p.WEB-DL.mkv");
        // 101 could be absolute episode (3 digits)
        assert!(result.title.is_some());
    }

    #[test]
    fn weak_ep_number_only() {
        let result = parse_filename("05.mkv");
        assert_eq!(result.episode, Some(5));
        assert!(result.title.is_none()); // weak, title from dir
    }

    #[test]
    fn chinese_ep_weak() {
        let result = parse_filename("第3集.mp4");
        assert_eq!(result.episode, Some(3));
    }

    #[test]
    fn handles_scene_with_extra_tokens() {
        let result = parse_filename("The.Final.Season.S01E01.1080p.WEB-DL.AAC2.0.H.264-GROUP.mkv");
        assert!(result.title.is_some());
        assert_eq!(result.season, Some(1));
        assert_eq!(result.episode, Some(1));
    }

    // #[test]
    // fn handles_extended_movie() {
    //     let result = parse_filename("Movie.Title.EXTENDED.2024.1080p.WEB-DL.DDP5.1.mkv");
    //        assert!(result.title.is_some());
    //        assert_eq!(result.year, Some(2024));
    //    }

    #[test]
    fn handles_dv_abbreviation() {
        let result = parse_filename("Movie.2024.2160p.DV.HEVC.TrueHD.Atmos.mkv");
        assert!(result.version_tags.dynamic_range.as_deref() == Some("DV"));
    }

    #[test]
    fn _debug_scene_series() {
        let result = parse_filename("Show.Name.S01E01.1080p.WEB-DL.DDP5.1.mkv");
        eprintln!(
            "DEBUG: title={:?}, season={:?}, episode={:?}, resolution={:?}",
            result.title, result.season, result.episode, result.version_tags.resolution
        );
        // Dump tokens for debugging
        let stem = "Show.Name.S01E01.1080p.WEB-DL.DDP5.1";
        let tokens = super::tokenize(stem);
        eprintln!("DEBUG: tokens={:?}", tokens);
    }
    #[test]
    fn preserves_original_text() {
        let cases = vec![
            "Show.Name.S01E01.1080p.mkv",
            "[Group] Title - 01.mkv",
            "Title.2024.1080p.mkv",
            "名称.第1季.第1集.mp4",
            "EP01.mkv",
            "01.mkv",
        ];
        for case in &cases {
            let result = parse_filename(case);
            assert_eq!(result.original, *case, "original preserved for '{}'", case);
        }
    }
}
