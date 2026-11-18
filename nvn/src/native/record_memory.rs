//! Admitted CPU operands become owned records without frontend State.
use super::{Error, command_store::CommandStore, memory::CpuMemory, record_operands};
use crate::record::{Body, GuestAddr, UpdateUniform};

pub(super) fn record(
    commands: &CommandStore,
    memory: &CpuMemory<'_>,
    name: &str,
    x: &[u64; 32],
) -> Result<bool, Error> {
    let Some(plan) = record_operands::prepare(name, x)? else {
        return Ok(false);
    };
    capture(commands, memory, name, x, plan)?;
    Ok(true)
}

pub(super) fn capture(
    commands: &CommandStore,
    memory: &CpuMemory<'_>,
    name: &str,
    x: &[u64; 32],
    plan: record_operands::Plan,
) -> Result<(), Error> {
    capture_from(commands, name, x, plan, |source| {
        let bytes = match source {
            Some((address, size)) => memory.read(address, size)?,
            None => Vec::new(),
        };
        Ok(Some(bytes))
    })?;
    Ok(())
}

pub(super) fn capture_from(
    commands: &CommandStore,
    name: &str,
    x: &[u64; 32],
    plan: record_operands::Plan,
    read: impl FnOnce(Option<(u64, usize)>) -> Result<Option<Vec<u8>>, Error>,
) -> Result<bool, Error> {
    let record_operands::Plan { kind, source } = plan;
    let captured = commands.try_capture_with(
        x[0],
        || read(source),
        |command, bytes| {
            if !command.is_recording() {
                return Err(Error::Recording(crate::RecordError::NotRecording));
            }
            match kind {
                record_operands::Kind::State => {
                    command.emit(super::record_state::decode(name, x, &bytes));
                }
                record_operands::Kind::Buffers => {
                    super::record_multi::emit(command, name, x, &bytes);
                }
                record_operands::Kind::Push => {
                    super::record_stream::emit(command, name, x, &bytes);
                }
                record_operands::Kind::Handles => {
                    command.emit(super::record_handles::decode(name, x, &bytes));
                }
                record_operands::Kind::Uniform { destination } => {
                    command.emit(Body::UpdateUb(UpdateUniform {
                        dst: GuestAddr::new(destination),
                        data: bytes,
                    }));
                }
            }
            Ok(())
        },
    )?;
    Ok(captured.is_some())
}
