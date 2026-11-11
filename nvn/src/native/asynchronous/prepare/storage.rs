//! A binding is not a consumer: overwritten/inactive slots can already be dead.
use super::*;
use crate::{native::replay::Range, record::BindProgram};

fn stage_index(stage: shader::Stage) -> usize {
    match stage {
        shader::Stage::Vertex => 0,
        shader::Stage::Fragment => 1,
        shader::Stage::Geometry => 2,
        shader::Stage::TessControl => 3,
        shader::Stage::TessEval => 4,
        shader::Stage::Compute => 5,
        shader::Stage::Task => 6,
        shader::Stage::Mesh => 7,
    }
}

impl Runtime {
    pub(super) fn capture_program_binding(
        &self,
        programs: &mut [Option<u64>; 8],
        binding: &BindProgram,
    ) -> Result<(), Error> {
        if binding.stages < 0 || binding.stages & !0xff != 0 {
            return Err(Error::Argument);
        }
        let serial = binding.program.value();
        let program = self.programs.get(&serial).ok_or(Error::Object(serial))?;
        for (index, slot) in programs.iter_mut().enumerate() {
            if binding.stages & (1 << index) != 0 {
                *slot = program
                    .stages
                    .iter()
                    .any(|s| stage_index(s.stage) == index)
                    .then_some(serial);
            }
        }
        Ok(())
    }

    pub(super) fn capture_storage_consumers(
        &self,
        command: &Body,
        programs: &[Option<u64>; 8],
        bindings: &[[Range; 16]; 8],
        ranges: &mut Vec<Range>,
    ) -> Result<(), Error> {
        let compute = match command {
            Body::Dispatch(d) if d.x > 0 && d.y > 0 && d.z > 0 => true,
            Body::DispatchInd(_) => true,
            Body::Draw(d) if d.count > 0 => false,
            Body::DrawIdx(d) if d.count > 0 => false,
            Body::DrawIdxInd(_) | Body::DrawMesh(_) | Body::DrawMeshInd(_) => false,
            _ => return Ok(()),
        };
        for (index, serial) in programs.iter().enumerate() {
            if (index == 5) != compute {
                continue;
            }
            let Some(serial) = serial else {
                continue;
            };
            let program = self.programs.get(serial).ok_or(Error::Object(*serial))?;
            let stage = program
                .stages
                .iter()
                .find(|s| stage_index(s.stage) == index)
                .ok_or(Error::Argument)?;
            let count = if let Some(source) = &stage.native {
                let info = source.info().map_err(|error| {
                    Error::Unsupported(format!("native queued storage layout: {error:?}"))
                })?;
                if info.stage == shader::native::Stage::Compute {
                    usize::from(info.driver.storage_buffers)
                } else {
                    16
                }
            } else if stage.control.get(0x860..0x864) == Some(b"DKC1") {
                // This is a declared table capacity, not proof each candidate
                // executes. Graphics has no equivalent pretranslation mask.
                usize::from(*stage.control.get(0x866).ok_or(Error::Argument)?)
            } else {
                16
            };
            if count > 16 {
                return Err(Error::Argument);
            }
            ranges.extend_from_slice(&bindings[index][..count]);
        }
        Ok(())
    }
}
