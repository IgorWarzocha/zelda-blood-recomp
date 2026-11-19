//! A binding is not a consumer: overwritten/inactive slots can already be dead.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::Range;
mod selection;
pub(super) use selection::Selection;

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

impl DeviceSession {
    pub(super) fn capture_program_binding(
        &self,
        programs: &mut [Option<u64>; 8],
        serial: u64,
        stages: u8,
    ) -> Result<(), Error> {
        let program = self
            .shared
            .programs
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        for (index, slot) in programs.iter_mut().enumerate() {
            if stages & (1 << index) != 0 {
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
        compute: bool,
        programs: &[Option<u64>; 8],
        bindings: &[[Range; 16]; 8],
        selection: &mut Selection,
        ranges: &mut Vec<Range>,
    ) -> Result<(), Error> {
        for (index, serial) in programs.iter().enumerate() {
            if (index == 5) != compute {
                continue;
            }
            let Some(serial) = serial else {
                continue;
            };
            let program = self
                .shared
                .programs
                .get(serial)
                .ok_or(Error::Object(*serial))?;
            let stage = program
                .stages
                .iter()
                .find(|s| stage_index(s.stage) == index)
                .ok_or(Error::Argument)?;
            let source = stage.native.as_ref().ok_or_else(|| {
                Error::Unsupported("queued storage requires an original Ampere source".into())
            })?;
            let info = source.info().map_err(|error| {
                Error::Unsupported(format!("native queued storage layout: {error:?}"))
            })?;
            let count = if info.stage == shader::native::Stage::Compute {
                usize::from(info.driver.storage_buffers)
            } else {
                16
            };
            if count > 16 {
                return Err(Error::Argument);
            }
            selection.select(index, count, &bindings[index], ranges);
        }
        Ok(())
    }
}
