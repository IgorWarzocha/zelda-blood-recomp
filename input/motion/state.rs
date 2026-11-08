//! Guest-facing `nn::hid::SixAxisSensorState`. Layout is the C struct, `0x60` bytes.

pub const RING_LEN: usize = 64;
pub const STALE_NS: u64 = 200_000_000;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MotionState {
    pub delta_ns: i64,
    pub sampling: i64,
    pub acc: [f32; 3],
    pub gyro: [f32; 3],
    pub angle: [f32; 3],
    pub direction: [f32; 9],
    pub attributes: u32,
    pub reserved: u32,
}

impl MotionState {
    pub const CONNECTED: u32 = 1;
}

const _: () = assert!(std::mem::size_of::<MotionState>() == 0x60);
