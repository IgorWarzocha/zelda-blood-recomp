use super::{Error, Outcome, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn record_command(&mut self, name: &str, x: &[u64; 32]) -> Result<bool, Error> {
        let a = |n: usize| x[n] as i32;
        let address = GuestAddr::new;
        let body = match name {
            "nvnCommandBufferBindProgram" => {
                let bytes = self.read(x[1], 0x70)?;
                let serial = super::memory::u64_at(&bytes, 0x68);
                if !self.programs.contains_key(&serial) {
                    return Err(Error::Object(x[1]));
                }
                Body::BindProgram(BindProgram {
                    program: ProgramSerial::new(serial),
                    stages: a(2),
                })
            }
            "nvnCommandBufferDrawArrays" | "nvnCommandBufferDrawArraysInstanced" => {
                let instances = if name.ends_with("Instanced") { a(5) } else { 1 };
                if instances <= 0 {
                    return Ok(true);
                }
                Body::Draw(Draw {
                    primitive: a(1),
                    first: a(2),
                    count: a(3),
                    base_instance: if name.ends_with("Instanced") { a(4) } else { 0 },
                    instances,
                })
            }
            "nvnCommandBufferDrawElements"
            | "nvnCommandBufferDrawElementsBaseVertex"
            | "nvnCommandBufferDrawElementsInstanced" => {
                let instances = if name.ends_with("Instanced") { a(7) } else { 1 };
                if instances <= 0 {
                    return Ok(true);
                }
                Body::DrawIdx(DrawIndexed {
                    primitive: a(1),
                    index_type: a(2),
                    count: a(3),
                    index_buffer: address(x[4]),
                    base_vertex: if name.ends_with("DrawElements") {
                        0
                    } else {
                        a(5)
                    },
                    base_instance: if name.ends_with("Instanced") { a(6) } else { 0 },
                    instances,
                })
            }
            "nvnCommandBufferDispatchCompute" => Body::Dispatch(Dispatch {
                x: a(1),
                y: a(2),
                z: a(3),
                caller: address(x[30]),
            }),
            "nvnCommandBufferDrawElementsIndirect" => Body::DrawIdxInd(DrawIndexedIndirect {
                primitive: a(1),
                index_type: a(2),
                index_buffer: address(x[3]),
                indirect: address(x[4]),
            }),
            "nvnCommandBufferDispatchComputeIndirect" => Body::DispatchInd(DispatchIndirect {
                indirect: address(x[1]),
                caller: address(x[30]),
            }),
            "nvnCommandBufferBindUniformBuffer" => Body::BindUbo(BindBuffer {
                stage: a(1),
                index: a(2),
                address: address(x[3]),
                size: x[4],
            }),
            "nvnCommandBufferBindStorageBuffer" => Body::BindSsbo(BindBuffer {
                stage: a(1),
                index: a(2),
                address: address(x[3]),
                size: x[4],
            }),
            "nvnCommandBufferCopyBufferToBuffer" => Body::CopyB2B(CopyBuffer {
                src: address(x[1]),
                dst: address(x[2]),
                size: x[3],
            }),
            "nvnCommandBufferClearBuffer" => Body::ClearBuf(ClearBuffer {
                address: address(x[1]),
                size: x[2],
                value: x[3] as u32,
            }),
            "nvnCommandBufferBarrier" => Body::Barrier(Barrier { bits: a(1) }),
            "nvnCommandBufferWaitSync" => Body::WaitSync(WaitSync {
                sync: address(x[1]),
            }),
            _ => match self
                .record_counter(name, x)?
                .or(self.record_state(name, x)?)
                .or(self.record_transfer(name, x)?)
                .or(self.record_texture(name, x)?)
                .or(self.event_record(name, x)?)
            {
                Some(body) => body,
                None => return Ok(false),
            },
        };
        let command = self.commands.get_mut(&x[0]).ok_or(Error::Object(x[0]))?;
        if !command.is_recording() {
            return Err(Error::Recording(crate::RecordError::NotRecording));
        }
        command.emit(body);
        Ok(true)
    }

    pub(super) fn submit(&mut self, cpu: &cpu::Cpu) -> Result<Outcome, Error> {
        let count = usize::try_from(cpu.x[1] as i32).map_err(|_| Error::Argument)?;
        if count > 65536 {
            return Err(Error::Argument);
        }
        let bytes = self.read(cpu.x[2], count * 8)?;
        let handles: Vec<_> = bytes
            .chunks_exact(8)
            .map(|bytes| CommandHandle::new(u64::from_le_bytes(bytes.try_into().unwrap())))
            .collect();
        let commands = self
            .recordings
            .owned_submission(&handles)
            .map_err(Error::Recording)?;
        self.prepare_submission(cpu.x[0], commands)
    }
}
