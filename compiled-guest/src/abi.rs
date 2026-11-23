pub use crate::image_abi::{Descriptor, VERSION};
use cpu::Cpu;
use std::ffi::c_void;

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
};
