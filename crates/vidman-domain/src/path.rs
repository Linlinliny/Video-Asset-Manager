use crate::{ErrorCode, VidmanError};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{fmt, str::FromStr};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BackendPath(String);

impl BackendPath {
    pub fn root() -> Self {
        Self(String::new())
    }

    pub fn new(value: impl AsRef<str>) -> Result<Self, VidmanError> {
        let raw = value.as_ref();
        if raw.is_empty() {
            return Ok(Self::root());
        }
        if raw.contains('\0')
            || raw.starts_with('/')
            || raw.starts_with('\\')
            || raw.contains('\\')
            || looks_like_windows_absolute(raw)
        {
            return Err(path_escape(
                "absolute or platform path is not a BackendPath",
            ));
        }

        let mut normalized = Vec::new();
        for segment in raw.split('/') {
            if segment.is_empty()
                || segment == "."
                || segment == ".."
                || encoded_dot_segment(segment)
            {
                return Err(path_escape("path contains an unsafe segment"));
            }
            normalized.push(segment);
        }
        Ok(Self(normalized.join("/")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn join(&self, child: impl AsRef<str>) -> Result<Self, VidmanError> {
        let child = Self::new(child)?;
        if child.is_root() {
            return Ok(self.clone());
        }
        if self.is_root() {
            return Ok(child);
        }
        Self::new(format!("{}/{}", self.0, child.0))
    }

    pub fn parent(&self) -> Option<Self> {
        self.0
            .rsplit_once('/')
            .map(|(parent, _)| Self(parent.to_string()))
            .or_else(|| (!self.0.is_empty()).then(Self::root))
    }

    pub fn file_name(&self) -> Option<&str> {
        (!self.0.is_empty())
            .then(|| self.0.rsplit('/').next())
            .flatten()
    }

    pub fn starts_with(&self, root: &Self) -> bool {
        root.is_root()
            || self == root
            || self
                .0
                .strip_prefix(&root.0)
                .is_some_and(|rest| rest.starts_with('/'))
    }
}

fn path_escape(message: &str) -> VidmanError {
    VidmanError::new(ErrorCode::PathEscape, message)
}

fn looks_like_windows_absolute(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn encoded_dot_segment(segment: &str) -> bool {
    let lowered = segment.to_ascii_lowercase();
    let decoded_dots = lowered.replace("%2e", ".");
    decoded_dots == "." || decoded_dots == ".."
}

impl fmt::Display for BackendPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for BackendPath {
    type Err = VidmanError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl Serialize for BackendPath {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for BackendPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_escape_and_absolute_paths() {
        for value in ["../x", "/tmp/x", "safe/../x", "C:/tmp", "safe/%2e%2e/x"] {
            assert!(BackendPath::new(value).is_err(), "{value}");
        }
    }

    #[test]
    fn handles_root_and_containment() {
        let root = BackendPath::new("Incoming").unwrap();
        let child = root.join("Movie/file.mkv").unwrap();
        assert!(child.starts_with(&root));
        assert_eq!(child.to_string(), "Incoming/Movie/file.mkv");
    }
}
