use cpu::Cpu;
use std::mem::offset_of;
use std::{ffi::c_void, ptr, sync::atomic::AtomicU32};

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Reply {
    pub value: u64,
    pub kind: u32,
    pub code: u32,
    pub message: [u8; 256],
}

impl Reply {
    pub const EMPTY: Self = Self {
        value: 0,
        kind: 0,
        code: 0,
        message: [0; 256],
    };

    pub fn fault(&mut self, text: &[u8]) {
        self.kind = 2;
        let len = text.len().min(self.message.len() - 1);
        self.message[..len].copy_from_slice(&text[..len]);
        self.message[len] = 0;
    }
}

pub type Callback = unsafe extern "C" fn(*mut c_void, *mut Cpu, u32, u64, u64, *mut Reply);
pub type Lease = unsafe extern "C" fn(*mut c_void, u32, u64, u64) -> ServiceLease;
pub type Recorder = unsafe extern "C" fn(*mut c_void, *mut Cpu, u64) -> RecorderReceipt;

#[repr(C)]
pub struct Call {
    pub cpu: *mut Cpu,
    pub entry: u64,
    pub overrides: *const u64,
    pub override_count: usize,
    pub stop: *const AtomicU32,
    pub context: *mut c_void,
    pub callback: Option<Callback>,
    pub reply: Reply,
    pub ticks: Option<extern "C" fn() -> u64>,
    pub tick_hz: Option<extern "C" fn() -> u32>,
    pub pacga: Option<extern "C" fn(u64, u64) -> u64>,
}

impl Call {
    // A fibre is not executable until bound to its receiving worker's Call.
    pub const EMPTY: Self = Self {
        cpu: ptr::null_mut(),
        entry: 0,
        overrides: ptr::null(),
        override_count: 0,
        stop: ptr::null(),
        context: ptr::null_mut(),
        callback: None,
        reply: Reply::EMPTY,
        ticks: None,
        tick_hz: None,
        pacga: None,
    };
}

#[repr(C)]
pub struct ServiceLease {
    pub value: u64,
    pub remaining_ns: u64,
}

#[derive(Default)]
#[repr(C)]
pub struct RecorderReceipt {
    pub remaining_ns: u64,
    pub result: u32,
    pub reserved: u32,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Counters {
    pub requested: u64,
    pub actual: u64,
    pub lookup_hits: u64,
    pub lookup_misses: u64,
    pub ticks: u64,
    pub tick_hz: u64,
    pub pacga: u64,
    pub host_calls: u64,
    pub svc: u64,
    pub spin: u64,
}

#[repr(C)]
pub struct Dispatch {
    pub counters: Counters,
    pub start_ns: u64,
    pub remaining_ns: u64,
    pub address: u64,
    pub prepare: unsafe extern "C" fn(*mut Dispatch) -> u32,
    pub dispatched: u32,
}

const _: () = {
    assert!(size_of::<Reply>() == 272);
    assert!(offset_of!(Call, stop) == 32);
    assert!(offset_of!(Call, reply) == 56);
    assert!(offset_of!(Call, ticks) == 328);
    assert!(size_of::<Call>() == 352);
    assert!(size_of::<ServiceLease>() == 16);
    assert!(size_of::<RecorderReceipt>() == 16);
    assert!(offset_of!(RecorderReceipt, result) == 8);
    assert!(size_of::<Counters>() == 80);
    assert!(offset_of!(Dispatch, prepare) == 104);
    assert!(size_of::<Dispatch>() == 120);
};
