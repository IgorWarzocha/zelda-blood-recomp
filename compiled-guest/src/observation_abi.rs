//! Optional diagnostic ABI, separate from the execution Call and image ABI.
use cpu::Cpu;

pub type Observe = unsafe extern "C" fn(*const Cpu, u32, u64, u64) -> u64;

#[repr(C)]
pub struct Observation {
    pub version: u32,
    pub reserved: u32,
    pub entries: *const u64,
    pub count: usize,
    pub invoke: Option<Observe>,
}

pub type Install = unsafe extern "C" fn(*const Observation) -> u32;

const _: () = {
    assert!(size_of::<Observation>() == 32);
    assert!(std::mem::offset_of!(Observation, invoke) == 24);
};
