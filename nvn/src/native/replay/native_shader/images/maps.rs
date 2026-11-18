//! Immutable typed handle maps remain resident across validated plan reuse.
use super::*;
use std::{collections::HashMap, sync::Weak};

const BYTES: u64 = 16 * 1024 * 1024;
const ENTRIES: usize = 128;

struct Entry {
    // Keep the identity allocation alive against ABA without retaining its
    // descriptor dependencies or catalogue metadata after plan eviction.
    plan: Weak<Plan>,
    buffer: u64,
    bytes: u64,
    used: u64,
}

#[derive(Default)]
pub(super) struct Maps {
    entries: HashMap<usize, Entry>,
    bytes: u64,
    clock: u64,
}

impl Maps {
    fn get(&mut self, plan: &Arc<Plan>) -> Option<(u64, u64)> {
        let entry = self.entries.get_mut(&(Arc::as_ptr(plan) as usize))?;
        self.clock = self.clock.saturating_add(1);
        entry.used = self.clock;
        Some((entry.buffer, entry.bytes))
    }

    fn insert(&mut self, plan: &Arc<Plan>, buffer: u64, bytes: u64, transients: &mut Vec<u64>) {
        if bytes > BYTES {
            transients.push(buffer);
            return;
        }
        self.entries.retain(|_, entry| {
            if entry.plan.strong_count() != 0 {
                return true;
            }
            self.bytes -= entry.bytes;
            transients.push(entry.buffer);
            false
        });
        while self.bytes + bytes > BYTES || self.entries.len() >= ENTRIES {
            let Some(key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(&key, _)| key)
            else {
                break;
            };
            let entry = self.entries.remove(&key).unwrap();
            self.bytes -= entry.bytes;
            // Earlier stages of this same operation may already name this
            // map. Body-end retirement records their uses before Vulkan waits
            // for actual physical completion and recycles the allocation.
            transients.push(entry.buffer);
        }
        self.clock = self.clock.saturating_add(1);
        self.entries.insert(
            Arc::as_ptr(plan) as usize,
            Entry {
                plan: Arc::downgrade(plan),
                buffer,
                bytes,
                used: self.clock,
            },
        );
        self.bytes += bytes;
    }
}

impl Executor {
    pub(in crate::native::replay::native_shader) fn native_image_map(
        &mut self,
        plan: &Arc<Plan>,
        stage: n::Stage,
        uses: &mut Vec<vk::NativeBufferUse>,
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u32), Error> {
        if plan.image_map().is_empty() {
            return Ok((0, 0));
        }
        let count = u32::try_from(
            plan.groups
                .len()
                .checked_add(plan.image_map().len())
                .ok_or(Error::Argument)?,
        )
        .map_err(|_| Error::Argument)?;
        let binding = if let Some((buffer, bytes)) = self.native_image_plans.maps.get(plan) {
            (buffer, 0, bytes)
        } else {
            let data = bytes(
                plan.groups
                    .iter()
                    .flat_map(|group| group.words())
                    .chain(plan.image_map().iter().flat_map(|entry| entry.words())),
            );
            let buffer = self.id()?;
            self.gpu
                .create_snapshot_buffer(buffer, &data)
                .map_err(Error::Renderer)?;
            self.native_image_plans
                .maps
                .insert(plan, buffer, data.len() as u64, transients);
            (buffer, 0, data.len() as u64)
        };
        // Plan identity proves only this immutable lookup table. The caller
        // still revalidates queued handles, dependency stamps and all current
        // physical texture/sampler resources before using its root.
        Ok((self.native_use(binding, false, stage, uses)?, count))
    }
}
