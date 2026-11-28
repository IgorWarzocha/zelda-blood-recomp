//! Renderer parameter, update header, and memory-pool records.

/// `AudioRendererParameterInternal`. 0x34 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Parameter {
    pub sample_rate: i32,
    pub sample_count: i32,
    pub mix_buffer_count: i32,
    pub submix_count: i32,
    pub voice_count: i32,
    pub sink_count: i32,
    pub effect_count: i32,
    pub performance_frame_count: i32,
    pub voice_drop_enabled: u8,
    pub unknown: u8,
    pub rendering_device: u8,
    pub execution_mode: u8,
    pub splitter_count: i32,
    pub splitter_destination_count: i32,
    pub external_context_size: u32,
    pub revision: u32,
}

/// `UpdateDataHeader`. 0x40 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct UpdateHeader {
    pub revision: u32,
    pub behavior: u32,
    pub memory_pools: u32,
    pub voices: u32,
    pub voice_resources: u32,
    pub effects: u32,
    pub mixes: u32,
    pub sinks: u32,
    pub performance: u32,
    pub splitters: u32,
    pub render_info: u32,
    pub reserved: [u32; 4],
    pub total: u32,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PoolState {
    Invalid = 0,
    New = 1,
    RequestDetach = 2,
    Detached = 3,
    RequestAttach = 4,
    Attached = 5,
    Released = 6,
}

impl PoolState {
    pub const fn from_wire(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Invalid),
            1 => Some(Self::New),
            2 => Some(Self::RequestDetach),
            3 => Some(Self::Detached),
            4 => Some(Self::RequestAttach),
            5 => Some(Self::Attached),
            6 => Some(Self::Released),
            _ => None,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct PoolIn {
    pub address: u64,
    pub size: u64,
    pub state: u32,
    pub pad: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PoolOut {
    pub state: u32,
    pub pad: [u32; 3],
}

// Wire layout from runtime/audren.h.
const _: () = {
    assert!(std::mem::size_of::<Parameter>() == 0x34);
    assert!(std::mem::size_of::<UpdateHeader>() == 0x40);
};
