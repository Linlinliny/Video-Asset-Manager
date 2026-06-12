use crate::{ErrorCode, VidmanError};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RenameRule {
    FindReplace {
        find: String,
        replace: String,
        case_sensitive: bool,
    },
    Regex {
        pattern: String,
        replacement: String,
        case_sensitive: bool,
    },
    Prefix {
        value: String,
    },
    Suffix {
        value: String,
    },
    Sequence {
        template: String,
        start: i64,
        step: i64,
        padding: usize,
    },
}

pub fn apply_rename_rules(
    file_name: &str,
    rules: &[RenameRule],
    index: usize,
) -> Result<String, VidmanError> {
    let (mut stem, extension) = file_name
        .rsplit_once('.')
        .map(|(stem, extension)| (stem.to_string(), Some(extension)))
        .unwrap_or_else(|| (file_name.to_string(), None));

    for rule in rules {
        stem = match rule {
            RenameRule::FindReplace {
                find,
                replace,
                case_sensitive,
            } => {
                if *case_sensitive {
                    stem.replace(find, replace)
                } else {
                    RegexBuilder::new(&regex::escape(find))
                        .case_insensitive(true)
                        .build()
                        .map_err(|error| {
                            VidmanError::new(ErrorCode::InvalidInput, error.to_string())
                        })?
                        .replace_all(&stem, replace.as_str())
                        .into_owned()
                }
            }
            RenameRule::Regex {
                pattern,
                replacement,
                case_sensitive,
            } => RegexBuilder::new(pattern)
                .case_insensitive(!case_sensitive)
                .build()
                .map_err(|error| VidmanError::new(ErrorCode::InvalidInput, error.to_string()))?
                .replace_all(&stem, replacement.as_str())
                .into_owned(),
            RenameRule::Prefix { value } => format!("{value}{stem}"),
            RenameRule::Suffix { value } => format!("{stem}{value}"),
            RenameRule::Sequence {
                template,
                start,
                step,
                padding,
            } => {
                let number = start + (*step * index as i64);
                let number = format!("{number:0width$}", width = *padding);
                template
                    .replace("{n}", &number)
                    .replace(&format!("{{n:0{padding}}}"), &number)
            }
        };
    }

    Ok(extension
        .map(|extension| format!("{stem}.{extension}"))
        .unwrap_or(stem))
}

pub fn natural_cmp(left: &str, right: &str) -> Ordering {
    let mut left = left.chars().peekable();
    let mut right = right.chars().peekable();
    loop {
        match (left.peek(), right.peek()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(a), Some(b)) if a.is_ascii_digit() && b.is_ascii_digit() => {
                let left_number: String =
                    std::iter::from_fn(|| left.next_if(|c| c.is_ascii_digit())).collect();
                let right_number: String =
                    std::iter::from_fn(|| right.next_if(|c| c.is_ascii_digit())).collect();
                let ordering = left_number
                    .trim_start_matches('0')
                    .len()
                    .cmp(&right_number.trim_start_matches('0').len())
                    .then_with(|| left_number.cmp(&right_number));
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            (Some(a), Some(b)) => {
                let ordering = a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase());
                left.next();
                right.next();
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_extensions_and_applies_rules() {
        let result = apply_rename_rules(
            "Episode_001.mkv",
            &[RenameRule::Regex {
                pattern: r"Episode_(\d+)".into(),
                replacement: "S01E$1".into(),
                case_sensitive: true,
            }],
            0,
        )
        .unwrap();
        assert_eq!(result, "S01E001.mkv");
    }

    #[test]
    fn natural_sort_orders_numbers() {
        let mut names = vec!["10.mkv", "2.mkv", "1.mkv"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["1.mkv", "2.mkv", "10.mkv"]);
    }
}
