use super::storage::Candidate;
use super::{Error, Executor, Range, Runtime, storage_fault};
use shader::C0Layout;

mod readonly_alias;

impl Executor {
    pub(super) fn c0(&self, layout: C0Layout, stage: usize) -> Result<Vec<u8>, Error> {
        if layout.ubos > 16
            || layout.ssbos > 16
            || layout.images > 32
            || layout.textures > 128
            || layout.roots.iter().any(|&n| n > 64)
        {
            return Err(Error::Argument);
        }
        let end = root_end(layout)
            + usize::from(layout.ubos + layout.ssbos) * 16
            + usize::from(layout.textures + layout.images) * 8;
        if end > 0x800 {
            return Err(Error::Argument);
        }
        let mut bytes = vec![0; 0x800];
        let mut at = 0x10;
        for (root, &count) in self.roots[stage].iter().zip(&layout.roots) {
            for &word in &root[..usize::from(count)] {
                bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
                at += 4;
            }
            at = (at + 15) & !15;
        }
        for array in [
            &self.ubos[stage][..usize::from(layout.ubos)],
            &self.ssbos[stage][..usize::from(layout.ssbos)],
        ] {
            for range in array {
                put_range(&mut bytes, at, *range)?;
                at += 16;
            }
        }
        self.mesh_driver(stage, &mut bytes);
        Ok(bytes)
    }

    pub(super) fn driver_bank(&self, stage: usize) -> Result<Vec<u8>, Error> {
        let mut bytes = vec![0; 0x1000];
        for (index, range) in self.ubos[stage][..16].iter().enumerate() {
            put_range(&mut bytes, 0x210 + index * 16, *range)?;
        }
        for (index, range) in self.ssbos[stage].iter().enumerate() {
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

pub(super) fn root_end(layout: C0Layout) -> usize {
    0x10 + layout
        .roots
        .iter()
        .map(|&n| ((usize::from(n) + 3) & !3) * 4)
        .sum::<usize>()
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
