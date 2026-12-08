//! Private classifier/list lineage. Guest compaction atomics, counters and Y/Z
//! dispatch words remain authoritative for the untouched original operation.
use super::{BootFault, fault};
use crate::graphics::guest_shaders::SceneCompaction;
use nvn::{Device, Error, PhysicalSlice, direct::DirectRecorder};
use std::sync::Arc;

pub(super) struct Compaction {
    directory: Arc<SceneCompaction>,
    // [record count, dispatch X, dispatch Y, dispatch Z]. Classify owns
    // the first two words; indirect consumes the last three in place.
    control: PhysicalSlice,
    capacity: u32,
    groups: [u32; 3],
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
        let list_bytes = bytes
            .checked_next_multiple_of(4096)
            .ok_or_else(|| fault("FSR tile list alignment overflow"))?;
        if list_bytes >= 1 << 32 {
            return Err(fault(
                "FSR private list spans another internal pointer token",
            ));
        }
        let allocate = |bytes| device.scene_scratch(bytes).map_err(fault);
        let list = allocate(list_bytes)?;
        let control = allocate(4096)?;
        Ok(Self {
            directory: Arc::new(SceneCompaction::new(
                device,
                &list,
                &control.slice(0, 8).map_err(fault)?,
            )?),
            control,
            capacity,
            groups,
        })
    }

    pub(super) fn matches(&self, groups: [u32; 3]) -> bool {
        self.groups == groups
    }

    pub(super) fn roots(
        &self,
        classify: bool,
        words: &mut Vec<(usize, u32)>,
    ) -> &Arc<SceneCompaction> {
        if classify {
            words.push((0x78, self.capacity));
        }
        &self.directory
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
    pub(super) fn encode(&self, recorder: &mut DirectRecorder<'_>) -> Result<(), Error> {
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
