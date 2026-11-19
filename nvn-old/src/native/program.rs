use super::{Error, Outcome, Runtime};

pub(super) struct Stage {
    pub(super) stage: shader::Stage,
    /// Immutable original NVN2 inputs, including any paired task source.
    pub(super) native: Option<std::sync::Arc<shader::native::Source>>,
}

pub(super) struct Program {
    pub(super) stages: Vec<Stage>,
}

impl Runtime {
    pub(super) fn program(&mut self, name: &str, cpu: &mut cpu::Cpu) -> Result<Outcome, Error> {
        match name {
            "nvnProgramInitialize" => {
                let mut bytes = vec![0; 0x78];
                bytes[..4].copy_from_slice(b"PROG");
                self.write(cpu.x[0], &bytes)?;
                super::lifecycle::event(|| format!("program=initialize address={:#x}", cpu.x[0]));
                cpu.x[0] = 1;
            }
            "nvnProgramFinalize" => {
                // Recorded serials retain immutable snapshots until runtime
                // shutdown. A later object at this address gets another serial.
                let serial = if super::lifecycle::enabled() {
                    self.read(cpu.x[0], 0x70)
                        .ok()
                        .map(|bytes| super::memory::u64_at(&bytes, 0x68))
                } else {
                    None
                };
                self.write(cpu.x[0], &[0; 0x78])?;
                super::lifecycle::event(|| {
                    format!(
                        "program=finalize address={:#x} serial={serial:?} catalog_removal=none",
                        cpu.x[0]
                    )
                });
            }
            "nvnProgramSetShaders" | "nvnProgramSetShadersExt" => {
                let count = cpu.x[1] as i32;
                if !(0..=6).contains(&count) || (count != 0 && cpu.x[2] == 0) {
                    cpu.x[0] = 0;
                    return Ok(Outcome::Done);
                }
                let descriptors =
                    self.shader_data(cpu.x[2], count as usize, name.ends_with("Ext"))?;
                self.set_program(cpu.x[0], &descriptors)?;
                cpu.x[0] = 1;
            }
            _ => return Err(Error::Unsupported(name.into())),
        }
        Ok(Outcome::Done)
    }
}
