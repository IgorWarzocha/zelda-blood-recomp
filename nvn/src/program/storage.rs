use crate::{Error, context::Context};
use ash::vk;
use std::sync::Mutex;

type Slot = (vk::CommandPool, vk::CommandBuffer);

#[derive(Default)]
pub(crate) struct Storage {
    idle: Vec<Slot>,
    reused: u64,
    created: u64,
}

impl Context {
    pub(crate) fn program_storage(&self) -> Result<Slot, Error> {
        self.preflight_memory(0)?;
        let slot = {
            let mut cache = self.programs.lock().unwrap();
            let slot = cache.idle.pop();
            if slot.is_some() {
                cache.reused += 1;
            } else {
                cache.created += 1;
            }
            if (cache.reused + cache.created).is_power_of_two() && cache.reused >= 1024 {
                eprintln!(
                    "nvn.program_storage created={} reused={} idle={}",
                    cache.created,
                    cache.reused,
                    cache.idle.len()
                );
            }
            slot
        };
        if let Some((pool, cmd)) = slot {
            // Exclusive again: the SDK no longer owns the program and every
            // physical submission containing it has retired.
            if let Err(e) = unsafe { self.vk.reset_command_pool(pool, Default::default()) } {
                unsafe { self.vk.destroy_command_pool(pool, None) };
                return Err(e.into());
            }
            return Ok((pool, cmd));
        }
        let pool = unsafe {
            self.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(self.family),
                None,
            )
        }?;
        match unsafe {
            self.vk.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )
        } {
            Ok(cmds) => Ok((pool, cmds[0])),
            Err(e) => {
                unsafe { self.vk.destroy_command_pool(pool, None) };
                Err(e.into())
            }
        }
    }

    pub(crate) fn retire_program_storage(&self, slot: Slot) {
        let mut cache = self.programs.lock().unwrap();
        if cache.idle.len() < 128 {
            cache.idle.push(slot);
        } else {
            drop(cache);
            unsafe { self.vk.destroy_command_pool(slot.0, None) };
        }
    }
}

pub(crate) fn drain(cache: &mut Mutex<Storage>, vk: &ash::Device) {
    for (pool, _) in cache.get_mut().unwrap().idle.drain(..) {
        unsafe { vk.destroy_command_pool(pool, None) };
    }
}
