use super::{Error, Executor, Range};

impl Executor {
    pub(super) fn driver_bank(&self, stage: usize) -> Result<Vec<u8>, Error> {
        let mut bytes = vec![0; 0x1000];
        for (index, range) in self.active.ubos[stage][..16].iter().enumerate() {
            put_range(&mut bytes, 0x210 + index * 16, *range)?;
        }
        for (index, range) in self.active.ssbos[stage].iter().enumerate() {
            put_range(
                &mut bytes,
                (match stage {
                    0 => 0x110,
                    1 => 0x510,
                    2 => 0x410,
                    6 => 0x670,
                    7 => 0x770,
                    _ => 0x310,
                }) + index * 16,
                *range,
            )?;
        }
        self.mesh_driver(stage, &mut bytes);
        Ok(bytes)
    }
}

fn put_range(bytes: &mut [u8], at: usize, range: Range) -> Result<(), Error> {
    bytes[at..at + 8].copy_from_slice(&range.address.to_le_bytes());
    bytes[at + 8..at + 12].copy_from_slice(
        &u32::try_from(range.size)
            .map_err(|_| Error::Argument)?
            .to_le_bytes(),
    );
    Ok(())
}
pub(super) fn nvn_stage(stage: shader::Stage) -> usize {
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
