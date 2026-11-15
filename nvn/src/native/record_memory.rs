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
    let record_operands::Plan { kind, source } = plan;
    commands.capture_with(
        x[0],
        || match source {
            Some((address, size)) => memory.read(address, size),
            None => Ok(Vec::new()),
        },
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
    )
}
