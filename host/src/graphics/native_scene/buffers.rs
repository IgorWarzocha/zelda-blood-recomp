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
    counter: PhysicalSlice,
    indirect: PhysicalSlice,
    capacity: u32,
}

#[derive(Clone)]
pub(super) enum Prelude {
    None,
    Reset(PhysicalSlice),
    Indirect {
        original: PhysicalSlice,
        derived: PhysicalSlice,
        x: PhysicalSlice,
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
            counter: allocate(8)?,
            indirect: allocate(12)?,
            capacity,
        })
    }

    pub(super) fn roots(&self, classify: bool, words: &mut Vec<(usize, u32)>) -> [SceneSpan; 2] {
        if classify {
            words.push((0x78, self.capacity));
        }
        [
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
                &self.counter,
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
        })
    }

    pub(super) fn reset(&self) -> Prelude {
        Prelude::Reset(self.counter.clone())
    }

    pub(super) fn indirect(
        &self,
        original: PhysicalSlice,
    ) -> Result<(Prelude, Dispatch), BootFault> {
        let original = original.slice(0, 12).map_err(fault)?;
        let derived = self.indirect.clone();
        let x = self.counter.slice(4, 4).map_err(fault)?;
        Ok((
            Prelude::Indirect {
                original,
                derived: derived.clone(),
                x,
            },
            Dispatch::Indirect(derived),
        ))
    }
}

impl Prelude {
    pub(super) fn encode(&self, recorder: &mut Recorder<'_>) -> Result<(), Error> {
        match self {
            Self::None => Ok(()),
            Self::Reset(counter) => recorder.clear_physical(counter, 0),
            Self::Indirect {
                original,
                derived,
                x,
            } => {
                // Preserve the original device-ordered Y/Z. This private X
                // comes only from the real companion classifier's atomicMax.
                recorder.copy_physical(original, derived, 12)?;
                recorder.copy_physical(x, derived, 4)
            }
        }
    }
}
