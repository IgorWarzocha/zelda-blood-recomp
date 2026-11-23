//! Private classifier/list lineage. Guest compaction atomics, counters and Y/Z
//! dispatch words remain authoritative for the untouched original operation.
use super::{BootFault, fault};
use crate::graphics::guest_shaders::SceneSpan;
use nvn::{Device, Error, PhysicalSlice, Recorder};
use shader::native as n;

const LIST: u64 = 0xff00_0000_0000_0000;
const COUNTER: u64 = 0xff00_0001_0000_0000;

pub(super) struct Compaction {
    list: PhysicalSlice,
    // [record count, dispatch X, dispatch Y, dispatch Z]. Classify owns
    // the first two words; indirect consumes the last three in place.
    control: PhysicalSlice,
    capacity: u32,
}

#[derive(Clone)]
pub(super) enum Prelude {
    None,
    Reset(PhysicalSlice),
    Indirect {
        guest_yz: PhysicalSlice,
        companion_yz: PhysicalSlice,
    },
}

#[derive(Clone)]
pub(crate) enum Dispatch {
    Direct([u32; 3]),
    Indirect(PhysicalSlice),
}

impl Compaction {
    pub(super) fn new(device: &Device, groups: [u32; 3]) -> Result<Self, BootFault> {
        let capacity = groups[0]
            .checked_mul(groups[1])
            .and_then(|n| n.checked_mul(768))
            .ok_or_else(|| fault("FSR tile list capacity overflow"))?;
        let limits = device.caps().limits.max_compute_work_group_count;
        if groups.contains(&0)
            || groups[2] != 1
            || capacity.checked_add(95).is_none()
            || capacity.div_ceil(96) > limits[0]
            || groups
                .into_iter()
                .zip(limits)
                .any(|(groups, limit)| groups > limit)
        {
            return Err(fault(
                "FSR companion compaction exceeds physical dispatch limits",
            ));
        }
        let bytes = u64::from(capacity) * 4;
        if bytes >= 1 << 32 {
            return Err(fault(
                "FSR private list spans another internal pointer token",
            ));
        }
        let allocate = |bytes| device.scene_scratch(bytes).map_err(fault);
        Ok(Self {
            list: allocate(bytes)?,
            control: allocate(16)?,
            capacity,
        })
    }

    pub(super) fn roots(
        &self,
        classify: bool,
        words: &mut Vec<(usize, u32)>,
    ) -> Result<[SceneSpan; 2], BootFault> {
        if classify {
            words.push((0x78, self.capacity));
        }
        let counter = self.counter()?;
        Ok([
            (
                &self.list,
                LIST,
                if classify { 0x110 } else { 0x1c0 },
                if classify {
                    n::ACCESS_WRITE
                } else {
                    n::ACCESS_READ
                },
            ),
            (
                &counter,
                COUNTER,
                if classify { 0x120 } else { 0x130 },
                if classify {
                    n::ACCESS_READ | n::ACCESS_WRITE
                } else {
                    n::ACCESS_READ
                },
            ),
        ]
        .map(|(range, token, offset, access)| {
            words.extend([(offset, token as u32), (offset + 4, (token >> 32) as u32)]);
            SceneSpan {
                token,
                range: range.clone(),
                access,
            }
        }))
    }

    fn counter(&self) -> Result<PhysicalSlice, BootFault> {
        // C0 gets exactly the original two-word counter span, never the
        // additional indirect words used by the private consumer.
        self.control.slice(0, 8).map_err(fault)
    }

    pub(super) fn reset(&self) -> Result<Prelude, BootFault> {
        Ok(Prelude::Reset(self.counter()?))
    }

    pub(super) fn indirect(
        &self,
        original: PhysicalSlice,
    ) -> Result<(Prelude, Dispatch), BootFault> {
        Ok((
            Prelude::Indirect {
                guest_yz: original.slice(4, 8).map_err(fault)?,
                companion_yz: self.control.slice(8, 8).map_err(fault)?,
            },
            Dispatch::Indirect(self.control.slice(4, 12).map_err(fault)?),
        ))
    }
}

impl Prelude {
    pub(super) fn encode(&self, recorder: &mut Recorder<'_>) -> Result<(), Error> {
        match self {
            Self::None => Ok(()),
            Self::Reset(counter) => recorder.clear_physical(counter, 0),
            Self::Indirect {
                guest_yz,
                companion_yz,
            } => recorder.copy_physical(guest_yz, companion_yz, 8),
        }
    }
}
