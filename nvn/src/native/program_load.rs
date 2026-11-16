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
            if !shader::ampere::is_native(&head) {
                return Err(context(Error::Unsupported(
                    "program requires an original Ampere control block".into(),
                )));
            }
            let size = match u32::from_le_bytes(head[0x30..0x34].try_into().unwrap()) {
                0 => 0xd8,
                size => size as usize,
            };
            if size < 0xb7 || size > 0x10000 {
                return Err(context(
                    Error::Argument.context(format!("control size {size:#x}")),
                ));
            }
            let control = self.read(control_address, size).map_err(context)?;
            let mut length = u32::from_le_bytes(control[0x38..0x3c].try_into().unwrap()) as usize;
            length =
                length.max(u32::from_le_bytes(control[0x44..0x48].try_into().unwrap()) as usize);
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
                    .map(|(control, code)| shader::native::Source::shared(control, code, None));
                shader::native::Source::shared(control, code, task)
            });
            let source = native.as_ref().ok_or_else(|| {
                Error::Unsupported("program requires an original Ampere source".into())
            })?;
            let info = source.info().map_err(|error| {
                Error::Unsupported(format!("native program stage {index}: {error:?}"))
            })?;
            let stage = super::replay::native_shader::portable_stage(info.stage);
            if stages.iter().any(|old: &Stage| old.stage == stage) {
                return Err(Error::Argument);
            }
            stages.push(Stage { stage, native });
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
        let program = self.programs.get(&serial).ok_or(Error::Object(serial))?;
        if let Some(preparation) = self.program_preparation.as_mut() {
            for source in program
                .stages
                .iter()
                .filter_map(|stage| stage.native.as_ref())
            {
                preparation.register(source);
            }
        }
        super::lifecycle::event(|| {
            format!(
                "program=set address={address:#x} serial={serial} stages={:?}",
                program
                    .stages
                    .iter()
                    .filter_map(|stage| stage
                        .native
                        .as_ref()
                        .map(|source| (stage.stage, source.identity())))
                    .collect::<Vec<_>>()
            )
        });
        Ok(())
    }
}
