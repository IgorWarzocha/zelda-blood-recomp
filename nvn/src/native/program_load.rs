use super::{Error, Runtime};
use super::{
    memory::u64_at,
    program::{Program, Stage},
};

impl Runtime {
    pub(super) fn set_program(&mut self, address: u64, descriptors: &[u8]) -> Result<(), Error> {
        let count = descriptors.len() / 16;
        if descriptors.len() % 16 != 0 || count > 6 {
            return Err(Error::Argument);
        }
        let mut raw_stages = Vec::with_capacity(count);
        for (index, descriptor) in descriptors.chunks_exact(16).enumerate() {
            let code_address = u64_at(descriptor, 0);
            let control_address = u64_at(descriptor, 8);
            let context = |error: Error| {
                error.context(format!(
                    "program stage {index}, code={code_address:#x}, control={control_address:#x}"
                ))
            };
            let head = self.read(control_address, 0x48).map_err(context)?;
            let native = shader::ampere::is_native(&head);
            let size = if native {
                match u32::from_le_bytes(head[0x30..0x34].try_into().unwrap()) {
                    0 => 0xd8,
                    size => size as usize,
                }
            } else {
                shader::CONTROL_BYTES
            };
            if size < 0xb7 || size > 0x10000 {
                return Err(context(
                    Error::Argument.context(format!("control size {size:#x}")),
                ));
            }
            let control = self.read(control_address, size).map_err(context)?;
            let at = if native { 0x38 } else { 0x704 };
            let mut length = u32::from_le_bytes(control[at..at + 4].try_into().unwrap()) as usize;
            if native {
                length = length
                    .max(u32::from_le_bytes(control[0x44..0x48].try_into().unwrap()) as usize);
            }
            if length == 0 || length > 0x400000 {
                return Err(context(
                    Error::Argument.context(format!("code size {length:#x}")),
                ));
            }
            raw_stages.push((control, self.read(code_address, length).map_err(context)?));
        }
        let tasks: Vec<_> = raw_stages
            .iter()
            .filter(|(control, _)| shader::ampere::native_kind(control) == Some(6))
            .collect();
        if tasks.len() > 1 {
            return Err(Error::Argument);
        }
        let mut stages = Vec::with_capacity(count);
        for (index, (control, code)) in raw_stages.iter().enumerate() {
            let native = shader::ampere::is_native(control).then(|| {
                let task = tasks
                    .first()
                    .filter(|_| shader::ampere::native_kind(control) == Some(7))
                    .map(|(control, code)| {
                        std::sync::Arc::new(shader::native::Source::new(control, code, None))
                    });
                std::sync::Arc::new(shader::native::Source::new(control, code, task))
            });
            let stage = if let Some(source) = &native {
                let info = source.info().map_err(|error| {
                    Error::Unsupported(format!("native program stage {index}: {error:?}"))
                })?;
                super::replay::native_shader::portable_stage(info.stage)
            } else {
                match u32::from_le_bytes(control[0x714..0x718].try_into().unwrap()) {
                    0 => shader::Stage::Vertex,
                    1 => shader::Stage::Fragment,
                    2 => shader::Stage::Geometry,
                    3 => shader::Stage::TessControl,
                    4 => shader::Stage::TessEval,
                    5 => shader::Stage::Compute,
                    6 => shader::Stage::Task,
                    7 => shader::Stage::Mesh,
                    _ => return Err(Error::Argument),
                }
            };
            if stages.iter().any(|old: &Stage| old.stage == stage) {
                return Err(Error::Argument);
            }
            stages.push(Stage {
                stage,
                control: control.clone(),
                code: code.clone(),
                native,
            });
        }
        self.next_program = self.next_program.checked_add(1).ok_or(Error::Argument)?;
        let serial = self.next_program;
        let mut object = vec![0; 0x78];
        object[..4].copy_from_slice(b"PROG");
        object[4..8].copy_from_slice(&(count as u32).to_le_bytes());
        object[8..8 + descriptors.len()].copy_from_slice(descriptors);
        object[0x68..0x70].copy_from_slice(&serial.to_le_bytes());
        self.write(address, &object)?;
        self.programs.insert(serial, Program { stages });
        Ok(())
    }
}
