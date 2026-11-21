use cpu::Cpu;
use std::ffi::{c_char, c_void};

pub const VERSION: u32 = 4;

#[repr(C)]
pub struct Reply {
    pub value: u64,
    pub kind: u32,
    pub code: u32,
    pub message: [u8; 256],
}

impl Default for Reply {
    fn default() -> Self {
        Self {
            value: 0,
            kind: 0,
            code: 0,
            message: [0; 256],
        }
    }
}

pub type Callback = unsafe extern "C" fn(*mut c_void, *mut Cpu, u32, u64, u64, *mut Reply);

#[repr(C)]
pub struct Call {
    pub cpu: *mut Cpu,
    pub entry: u64,
    pub overrides: *const u64,
    pub override_count: usize,
    pub stop: *const std::sync::atomic::AtomicU32,
    pub context: *mut c_void,
    pub callback: Callback,
    pub reply: Reply,
    pub ticks: Option<extern "C" fn() -> u64>,
    pub tick_hz: Option<extern "C" fn() -> u32>,
    pub pacga: Option<extern "C" fn(u64, u64) -> u64>,
}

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

pub type Describe = unsafe extern "C" fn() -> *const Descriptor;
pub type Enter = unsafe extern "C" fn(*mut Call);
pub type EnterLeased = unsafe extern "C" fn(
    *mut Call,
    Option<unsafe extern "C" fn(*mut c_void, u32, u64, u64) -> crate::ServiceLease>,
);

pub type EnterRecorded = unsafe extern "C" fn(
    *mut Call,
    Option<unsafe extern "C" fn(*mut c_void, u32, u64, u64) -> crate::ServiceLease>,
    Option<unsafe extern "C" fn(*mut c_void, *mut Cpu, u64) -> crate::RecorderReceipt>,
);

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<crate::RecorderReceipt>() == 16);
    assert!(offset_of!(crate::RecorderReceipt, result) == 8);
    assert!(size_of::<Reply>() == 272);
    assert!(offset_of!(Call, stop) == 32);
    assert!(offset_of!(Call, reply) == 56);
    assert!(offset_of!(Call, ticks) == 328);
    assert!(size_of::<Call>() == 352);
    assert!(offset_of!(Descriptor, patches) == 48);
    assert!(size_of::<Descriptor>() == 64);
    assert!(size_of::<ImagePatch>() == 16);
    assert!(size_of::<RawModule>() == 32);
    assert!(size_of::<RawHash>() == 16);
};
