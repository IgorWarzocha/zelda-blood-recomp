//! Startup-only switches for alternatives already lifted in the matching guest.
use crate::{NativeGuest, RunError, library::symbol};
use std::ffi::{CStr, c_char, c_void};

#[repr(C)]
struct RawSet {
    name: *const c_char,
    env: *const c_char,
    default_on: u32,
}

#[repr(C)]
struct RawTable {
    version: u32,
    count: u32,
    sets: *const RawSet,
    page: u64,
}

#[repr(C)]
struct RawTableV2 {
    base: RawTable,
    scene_set: u32,
    scene_offset: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SceneParameters {
    pub set_index: u32,
    pub offset: u32,
}

#[derive(Debug)]
pub struct PatchSet {
    pub name: String,
    pub env: String,
    pub default_on: bool,
}

pub struct PatchTable {
    pub sets: Vec<PatchSet>,
    pub page: u64,
    pub scene: Option<SceneParameters>,
}

impl NativeGuest {
    pub fn patch_table(&self) -> Result<PatchTable, RunError> {
        let get = unsafe { symbol(self.handle, c"cg_patch_table")? };
        let get = unsafe {
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *const RawTable>(get)
        };
        let raw = unsafe { get().as_ref() }
            .ok_or_else(|| RunError::Load("missing generated patch table".into()))?;
        if !matches!(raw.version, 1 | 2)
            || raw.count > 65536
            || raw.sets.is_null()
            || raw.page & 4095 != 0
            || (raw.count != 0 && raw.page == 0)
        {
            return Err(RunError::Load("invalid generated patch table".into()));
        }
        let scene = if raw.version == 2 {
            let extended = unsafe { &*(std::ptr::from_ref(raw).cast::<RawTableV2>()) };
            if extended.scene_set == u32::MAX {
                if extended.scene_offset != 0 {
                    return Err(RunError::Load("invalid absent scene parameters".into()));
                }
                None
            } else {
                if extended.scene_set >= raw.count
                    || extended.scene_offset % 4 != 0
                    || extended.scene_offset > 4096 - 8
                {
                    return Err(RunError::Load("invalid generated scene parameters".into()));
                }
                Some(SceneParameters {
                    set_index: extended.scene_set,
                    offset: extended.scene_offset,
                })
            }
        } else {
            None
        };
        let mut sets = Vec::new();
        for set in unsafe { std::slice::from_raw_parts(raw.sets, raw.count as usize) } {
            if set.name.is_null() || set.env.is_null() || set.default_on > 1 {
                return Err(RunError::Load("invalid generated patch set".into()));
            }
            let name = unsafe { CStr::from_ptr(set.name) }.to_str();
            let env = unsafe { CStr::from_ptr(set.env) }.to_str();
            let (Ok(name), Ok(env)) = (name, env) else {
                return Err(RunError::Load("invalid generated patch names".into()));
            };
            if name.is_empty() || sets.iter().any(|set: &PatchSet| set.name == name) {
                return Err(RunError::Load(
                    "empty or duplicated generated patch name".into(),
                ));
            }
            sets.push(PatchSet {
                name: name.into(),
                env: env.into(),
                default_on: set.default_on != 0,
            });
        }
        Ok(PatchTable {
            sets,
            page: raw.page,
            scene,
        })
    }

    /// Exclusive startup configuration; safe callers cannot hold an executing
    /// shared library reference while borrowing its owner mutably.
    pub fn configure_patches(&mut self, enabled: &[bool]) -> Result<(), RunError> {
        let flags: Vec<u8> = enabled.iter().map(|&on| u8::from(on)).collect();
        let set = unsafe { symbol(self.handle, c"cg_configure_patches")? };
        let set = unsafe {
            std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const u8, usize) -> i32>(set)
        };
        if unsafe { set(flags.as_ptr(), flags.len()) } != 1 {
            return Err(RunError::Load(
                "generated patch configuration rejected".into(),
            ));
        }
        Ok(())
    }
}
