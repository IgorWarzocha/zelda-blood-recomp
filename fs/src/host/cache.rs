//! Cache storage directories under `profile/cache/<index>`.

use std::path::PathBuf;

use crate::disk::{self, NodeKind};
use crate::result::map_io;
use crate::{CallError, FsResult};

use super::mount::parse_mount;
use super::path::MountKind;
use super::HostFs;

/// Guest `nn::fs::CacheStorageInfo`. `index` is the cache directory name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct CacheStorageInfo {
    pub index: i32,
    reserved: [u8; 0x1c],
}

const _: () = assert!(core::mem::size_of::<CacheStorageInfo>() == 0x20);

impl CacheStorageInfo {
    pub const fn new(index: i32) -> Self {
        Self {
            index,
            reserved: [0; 0x1c],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CacheList {
    pub indexes: Vec<i32>,
    pub next: usize,
}

impl HostFs {
    pub fn cache_lists(&self) -> impl Iterator<Item = &CacheList> {
        self.cache_lists.iter().filter_map(Option::as_ref)
    }

    /// The size and journal arguments are accepted and not enforced.
    pub fn create_cache(&mut self, index: i32, size: i64, journal: i64) -> Result<(), CallError> {
        if index < 0 || size < 0 || journal < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        self.storage_init()?;
        std::fs::create_dir(self.cache_dir(index)?).map_err(map_io)
    }

    pub fn delete_cache(&mut self, index: i32) -> Result<(), CallError> {
        if index < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        self.storage_init()?;
        disk::remove_tree(&self.cache_dir(index)?)
            .map_err(|_| CallError::Guest(FsResult::TARGET_NOT_FOUND))
    }

    pub fn mount_cache(&mut self, name: &str, index: i32) -> Result<(), CallError> {
        let name = parse_mount(name)?;
        if index < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        self.storage_init()?;
        let root = self.cache_dir(index)?;
        if disk::kind(&root).map_err(map_io)? != NodeKind::Dir {
            return Err(CallError::Guest(FsResult::TARGET_NOT_FOUND));
        }
        self.add_mount(name, MountKind::Cache, root)
    }

    pub fn open_cache_list(&mut self) -> Result<u64, CallError> {
        self.storage_init()?;
        let root = self
            .profile
            .as_ref()
            .ok_or(Self::fault(crate::HostFault::NoProfile))?
            .join("cache");
        let mut indexes = Vec::new();
        for item in disk::list_dir(&root).map_err(map_io)? {
            if item.kind != NodeKind::Dir {
                continue;
            }
            if let Some(index) = cache_index(&item.name) {
                if indexes.len() < super::CACHE_LIST_CAP {
                    indexes.push(index);
                }
            }
        }
        let slot = if let Some(slot) = self.cache_lists.iter().position(|place| place.is_none()) {
            slot
        } else {
            self.cache_lists.push(None);
            self.cache_lists.len() - 1
        };
        self.cache_lists[slot] = Some(CacheList { indexes, next: 0 });
        Ok(slot as u64 + 1)
    }

    pub fn read_cache_list(
        &mut self,
        handle: u64,
        max: i32,
    ) -> Result<Vec<CacheStorageInfo>, CallError> {
        if max < 0 || handle == 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        let Some(list) = self
            .cache_lists
            .get_mut((handle - 1) as usize)
            .and_then(|place| place.as_mut())
        else {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        };
        let mut out = Vec::new();
        while out.len() < max as usize && list.next < list.indexes.len() {
            let index = list.indexes[list.next];
            list.next += 1;
            out.push(CacheStorageInfo::new(index));
        }
        Ok(out)
    }

    pub fn close_cache_list(&mut self, handle: u64) -> Result<(), CallError> {
        if handle == 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        let Some(place) = self.cache_lists.get_mut((handle - 1) as usize) else {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        };
        if place.take().is_none() {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        Ok(())
    }

    fn cache_dir(&self, index: i32) -> Result<PathBuf, CallError> {
        let profile = self
            .profile
            .as_ref()
            .ok_or(Self::fault(crate::HostFault::NoProfile))?;
        Ok(profile.join("cache").join(index.to_string()))
    }
}

fn cache_index(name: &str) -> Option<i32> {
    if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    name.parse().ok().filter(|value| *value >= 0)
}
