use super::{Error, Outcome, Resume, Runtime};
use crate::{CommandBuffer, GuestAddr, MemoryKind};

impl Runtime {
    pub(super) fn command(&mut self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        let x = cpu.x;
        let address = x[0];
        if self.command_mode(name, &x)? {
            return Ok(Outcome::Done);
        }
        if name == "nvnCommandBufferInitialize" {
            let mut bytes = vec![0; 0xa0];
            bytes[..4].copy_from_slice(b"CMDB");
            bytes[0x20..0x28].copy_from_slice(&u64::MAX.to_le_bytes());
            bytes[0x40..0x48].copy_from_slice(&x[1].to_le_bytes());
            self.write(address, &bytes)?;
            let mut command = CommandBuffer::new();
            command.set_texture_owners(self.texture_owners.clone());
            command.initialize(GuestAddr::new(x[1]));
            self.commands.insert(address, command)?;
            cpu.x[0] = 1;
            return Ok(Outcome::Done);
        }
        let pool = if name == "nvnCommandBufferAddCommandMemory" && x[1] != 0 {
            Some(GuestAddr::new(self.pool(x[1])?.0))
        } else {
            None
        };
        // Record decoding can read guest pointers, so it runs before lending
        // the command buffer mutably to the dispatcher.
        if self.cpu_api.record(name, cpu)?
            || self.record_hints(name, cpu)?
            || self.record_arrays(name, &x)?
            || self.record_command(name, &x)?
        {
            return Ok(Outcome::Done);
        }
        if matches!(
            name,
            "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands"
        ) {
            let count = usize::try_from(x[1] as i32).map_err(|_| Error::Argument)?;
            if count > 65536 {
                return Err(Error::Argument);
            }
            let bytes = self.read(x[2], count * 8)?;
            let handles: Vec<_> = bytes
                .chunks_exact(8)
                .map(|b| crate::CommandHandle::new(u64::from_le_bytes(b.try_into().unwrap())))
                .collect();
            self.commands.with(address, |command| {
                let recorded = if name == "nvnCommandBufferCallCommands" {
                    command.call_commands(&self.recordings, &handles)
                } else {
                    command.copy_commands(&self.recordings, &handles)
                };
                recorded.map_err(Error::Recording)
            })?;
            self.retire_texture_candidates()?;
            return Ok(Outcome::Done);
        }
        if name == "nvnCommandBufferBeginRecording" {
            self.write(
                address.checked_add(4).ok_or(Error::Argument)?,
                &1u32.to_le_bytes(),
            )?;
        }
        if name == "nvnCommandBufferSetMemoryCallback" {
            self.write(
                address.checked_add(0x30).ok_or(Error::Argument)?,
                &x[1].to_le_bytes(),
            )?;
        }
        if name == "nvnCommandBufferSetMemoryCallbackData" {
            self.write(
                address.checked_add(0x38).ok_or(Error::Argument)?,
                &x[1].to_le_bytes(),
            )?;
        }
        let finish = self.commands.with(address, |command| {
            let mut result = None;
            match name {
                "nvnCommandBufferFinalize" => command.finalize(),
                "nvnCommandBufferSetMemoryCallback" => {
                    command.set_memory_callback((x[1] != 0).then(|| GuestAddr::new(x[1])))
                }
                "nvnCommandBufferSetMemoryCallbackData" => {
                    command.set_memory_callback_data((x[1] != 0).then(|| GuestAddr::new(x[1])))
                }
                "nvnCommandBufferGetMemoryCallback" => {
                    result = Some(command.memory_callback().map_or(0, GuestAddr::value))
                }
                "nvnCommandBufferGetMemoryCallbackData" => {
                    result = Some(command.memory_callback_data().map_or(0, GuestAddr::value))
                }
                "nvnCommandBufferSetCommandMemoryCallbackEnabled" => {
                    command.set_command_memory_callback_enabled(x[1] & 0xff != 0)
                }
                "nvnCommandBufferSetControlMemoryCallbackEnabled" => {
                    command.set_control_memory_callback_enabled(x[1] & 0xff != 0)
                }
                "nvnCommandBufferAddCommandMemory" => command.add_command_memory(pool, x[2], x[3]),
                "nvnCommandBufferAddControlMemory" => {
                    command.add_control_memory(&self.recordings, GuestAddr::new(x[1]), x[2])
                }
                "nvnCommandBufferGetCommandMemorySize" => {
                    result = Some(command.command_memory_size())
                }
                "nvnCommandBufferGetCommandMemoryUsed" => {
                    result = Some(command.command_memory_used())
                }
                "nvnCommandBufferGetCommandMemoryFree" => {
                    result = Some(command.command_memory_free())
                }
                "nvnCommandBufferGetControlMemorySize" => {
                    result = Some(command.control_memory_size())
                }
                "nvnCommandBufferGetControlMemoryUsed" => {
                    result = Some(command.control_memory_used())
                }
                "nvnCommandBufferGetControlMemoryFree" => {
                    result = Some(command.control_memory_free())
                }
                "nvnCommandBufferIsRecording" => result = Some(u64::from(command.is_recording())),
                "nvnCommandBufferBeginRecording" => {
                    let mut request = None;
                    command.begin_recording(|_, needed| request = Some(needed));
                    if let Some(request) = request {
                        return Ok(Finish::Callback(callback(
                            command,
                            address,
                            request.kind,
                            request.min_size,
                            Resume::Done,
                        )));
                    }
                }
                "nvnCommandBufferEndRecording" => {
                    if let Some(request) = command.missing_control_memory() {
                        return Ok(Finish::Callback(callback(
                            command,
                            address,
                            request.kind,
                            request.min_size,
                            Resume::EndRecording(address),
                        )));
                    }
                    return Ok(Finish::EndRecording);
                }
                _ => return Err(Error::Unsupported(name.into())),
            }
            Ok(Finish::Value(result))
        })?;
        // A memory callback can add capacity to this same buffer. Resume and
        // retirement may borrow frontend/memory owners, so neither lock escapes.
        match finish {
            Finish::Callback(outcome) => Ok(outcome),
            Finish::EndRecording => self.resume(Resume::EndRecording(address), cpu),
            Finish::Value(result) => {
                self.retire_texture_candidates()?;
                if let Some(result) = result {
                    cpu.x[0] = result;
                }
                Ok(Outcome::Done)
            }
        }
    }
}

enum Finish {
    Value(Option<u64>),
    Callback(Outcome),
    EndRecording,
}

fn callback(
    command: &CommandBuffer,
    address: u64,
    kind: MemoryKind,
    size: u64,
    resume: Resume,
) -> Outcome {
    Outcome::Callback {
        address: command.memory_callback().unwrap().value(),
        args: [
            address,
            if kind == MemoryKind::Command { 0 } else { 1 },
            size,
            command.memory_callback_data().map_or(0, GuestAddr::value),
        ],
        resume,
    }
}
