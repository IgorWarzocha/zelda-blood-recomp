//! Relocated, immutable metadata published by a compiled guest library.
use core::ffi::{c_char, c_void};

pub const VERSION: u32 = 4;

#[repr(C)]
pub struct RawModule {
    pub name: *const c_char,
    pub base: u64,
    pub size: u64,
    pub count: u64,
}

#[repr(C)]
pub struct Descriptor {
    pub version: u32,
    pub cpu_size: u32,
    pub cpu_align: u32,
    pub module_count: u32,
    pub modules: *const RawModule,
    pub hash_count: usize,
    pub hashes: *const RawHash,
    pub patch_count: usize,
    pub patches: *const ImagePatch,
    pub tick_hz: u64,
}

/// One unconditional word installed before the generator lifted the image.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImagePatch {
    pub address: u64,
    pub original: u32,
    pub replacement: u32,
}

#[repr(C)]
pub struct RawHash {
    pub name: *const c_char,
    pub sha256: *const c_char,
}

#[repr(C)]
pub struct RawSet {
    pub name: *const c_char,
    pub env: *const c_char,
    pub default_on: u32,
}

#[repr(C)]
pub struct RawTable {
    pub version: u32,
    pub count: u32,
    pub sets: *const RawSet,
    pub page: u64,
}

#[repr(C)]
pub struct RawTableV2 {
    pub base: RawTable,
    pub scene_set: u32,
    pub scene_offset: u32,
}

// This pointer ABI does not access or depend on the Cpu layout.
pub type Entry = unsafe extern "C" fn(*mut c_void);

#[repr(C)]
pub struct EntryTable {
    pub count: usize,
    pub pcs: *const u64,
    pub functions: *const Entry,
}

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(offset_of!(Descriptor, patches) == 48);
    assert!(size_of::<Descriptor>() == 64);
    assert!(size_of::<ImagePatch>() == 16);
    assert!(size_of::<RawModule>() == 32);
    assert!(size_of::<RawHash>() == 16);
    assert!(size_of::<RawSet>() == 24);
    assert!(size_of::<RawTableV2>() == 32);
    assert!(size_of::<EntryTable>() == 24);
};
