//! Prepared RomFS `index.json`.
//!
//! Known keys keep their last value. Other keys are skipped. `status` must be
//! the string `pass`.

use std::borrow::Cow;
use std::fs;
use std::path::Path;

use serde::de::{self, Deserialize, Deserializer, IgnoredAny, MapAccess, Visitor};

use super::error::LoadError;

const INDEX_LIMIT: u64 = 64 << 20;

pub(super) struct Listed {
    pub(super) image_size: u64,
    pub(super) files: Vec<FileRow>,
}

pub(super) struct FileRow {
    pub(super) path: String,
    pub(super) offset: u64,
    pub(super) size: u64,
}

pub(super) fn read_manifest(path: &Path) -> Result<Listed, LoadError> {
    let meta = fs::metadata(path).map_err(|_| LoadError::PreparedMissing)?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > INDEX_LIMIT {
        return Err(LoadError::PreparedMissing);
    }
    let raw = fs::read(path).map_err(|_| LoadError::PreparedMissing)?;
    serde_json::from_slice(&raw).map_err(|_| LoadError::PreparedManifest)
}

impl<'de> Deserialize<'de> for Listed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ListedVisitor)
    }
}

struct ListedVisitor;

impl<'de> Visitor<'de> for ListedVisitor {
    type Value = Listed;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("romfs index object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut passed = false;
        let mut image_size = None;
        let mut files = None;
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match key.as_ref() {
                "status" => {
                    let status: Cow<'de, str> = map.next_value()?;
                    passed = status.as_ref() == "pass";
                }
                "romfs_size" => image_size = Some(map.next_value()?),
                "files" => files = Some(map.next_value()?),
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        if !passed {
            return Err(de::Error::custom("status"));
        }
        Ok(Listed {
            image_size: image_size.ok_or_else(|| de::Error::missing_field("romfs_size"))?,
            files: files.ok_or_else(|| de::Error::missing_field("files"))?,
        })
    }
}

impl<'de> Deserialize<'de> for FileRow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(FileVisitor)
    }
}

struct FileVisitor;

impl<'de> Visitor<'de> for FileVisitor {
    type Value = FileRow;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("romfs file object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut path = None;
        let mut offset = None;
        let mut size = None;
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match key.as_ref() {
                "path" => path = Some(map.next_value()?),
                "offset" => offset = Some(map.next_value()?),
                "size" => size = Some(map.next_value()?),
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(FileRow {
            path: path.ok_or_else(|| de::Error::missing_field("path"))?,
            offset: offset.ok_or_else(|| de::Error::missing_field("offset"))?,
            size: size.ok_or_else(|| de::Error::missing_field("size"))?,
        })
    }
}
