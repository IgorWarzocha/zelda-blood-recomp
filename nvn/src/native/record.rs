use super::{Error, Outcome, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn record_command(&mut self, name: &str, x: &[u64; 32]) -> Result<bool, Error> {
        let a = |n: usize| x[n] as i32;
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
            _ => match self
                .record_counter(name, x)?
                .or(self.record_transfer(name, x)?)
                .or(self.record_texture(name, x)?)
                .or(self.event_record(name, x)?)
            {
                Some(body) => body,
                None => return Ok(false),
            },
        };
        let prepare = match &body {
            Body::BindProgram(binding) => Some(binding.program.value()),
            _ => None,
        };
        self.commands.with(x[0], |command| {
            if !command.is_recording() {
                return Err(Error::Recording(crate::RecordError::NotRecording));
            }
            command.emit(body);
            Ok(())
        })?;
        // Guest preload constructs whole catalogues. Prepare only after an
        // actual recorded bind, outside the command owner and before submit.
        if let Some(serial) = prepare {
            let program = self.programs.get(&serial).expect("recorded program retained");
            for stage in &program.stages {
                if let Some(source) = &stage.native {
                    source.queue_analysis();
                }
            }
        }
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
