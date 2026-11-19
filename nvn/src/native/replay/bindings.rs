//! Queue-local uniform and storage bindings.
use super::{Error, Executor, Range};
use crate::native::DeviceSession;
use crate::record::{BindBuffer, Body, Operand};

impl Executor {
    pub(super) fn apply_binding(
        &mut self,
        runtime: &DeviceSession,
        command: &Body,
    ) -> Result<(), Error> {
        match command {
            Body::BindProgram(binding) => self.bind_native_program(runtime, binding)?,
            Body::BindUbo(binding) => self.bind(binding, false)?,
            Body::BindSsbo(binding) => self.bind(binding, true)?,
            Body::SetTexPool(pool) => self.active.images.texture_pool = Some(pool.pool),
            Body::SetSampPool(pool) => self.active.images.sampler_pool = Some(pool.pool),
            Body::BindTex(binding) => self.bind_handles(binding, false, false)?,
            Body::BindImg(binding) => self.bind_handles(binding, true, false)?,
            Body::BindSamp(binding) => self.bind_handles(binding, false, true)?,
            Body::PushConst(push) => {
                let table = usize::try_from(push.table).map_err(|_| Error::Argument)?;
                let offset = usize::try_from(push.offset).map_err(|_| Error::Argument)? / 4;
                let count = usize::try_from(push.bytes).map_err(|_| Error::Argument)? / 4;
                let Operand::Immediate(words) = &push.words else {
                    return Err(Error::Unsupported("deferred push was not prepared".into()));
                };
                let words = words.get(..count).ok_or(Error::Argument)?;
                let stages: &[usize] = if push.compute {
                    &[5]
                } else {
                    &[0, 1, 2, 3, 4, 6, 7]
                };
                for &stage in stages {
                    let target = self.active.roots[stage]
                        .get_mut(table)
                        .and_then(|root| root.get_mut(offset..offset.checked_add(count)?))
                        .ok_or(Error::Argument)?;
                    let changed = target != words;
                    target.copy_from_slice(words);
                    self.active
                        .native_bank_bytes
                        .roots_changed(stage, table, changed);
                }
            }
            _ if self.graphics_record(command)? => {}
            other => {
                return Err(Error::Unsupported(format!(
                    "GPU opcode {}",
                    other.op().name()
                )));
            }
        }
        Ok(())
    }

    pub(super) fn bind(&mut self, binding: &BindBuffer, storage: bool) -> Result<(), Error> {
        let binding = crate::recording::buffer_binding(binding, storage).ok_or(Error::Argument)?;
        let array: &mut [Range] = if storage {
            &mut self.active.ssbos[binding.stage]
        } else {
            &mut self.active.ubos[binding.stage]
        };
        let target = array.get_mut(binding.slot).ok_or(Error::Argument)?;
        let next = Range {
            address: binding.range.address.value(),
            size: binding.range.size,
        };
        let changed = (target.address, target.size) != (next.address, next.size);
        *target = next;
        self.active
            .native_bank_bytes
            .buffers_changed(binding.stage, changed);
        Ok(())
    }
}
