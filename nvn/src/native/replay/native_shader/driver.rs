//! Raw NVN2 constant-bank layouts. Graphics offsets are guest ABI, not translator reflection.
use super::*;

impl Executor {
    pub(super) fn native_driver_for_dispatch(
        &self,
        info: n::ProgramInfo,
        groups: Option<[u32; 3]>,
    ) -> Result<Vec<u8>, Error> {
        let mut data = self.native_driver(info)?;
        if let Some(groups) = groups {
            if info.stage != n::Stage::Compute {
                return Err(Error::Argument);
            }
            // Direct launch geometry is immutable CPU input to this arena.
            // Indirect dispatches retain their ordered GPU argument copy.
            for (index, group) in groups.into_iter().enumerate() {
                let at = 4 + index * 4;
                data[at..at + 4].copy_from_slice(&group.to_le_bytes());
            }
        }
        Ok(data)
    }

    pub(super) fn native_driver(&self, info: n::ProgramInfo) -> Result<Vec<u8>, Error> {
        // Fixed native graphics C0 offsets are read directly by original SASS
        // (fragment SSBO roots at 0x510, UBO roots at 0x210). Only compute uses
        // the root-count-dependent NVN2 table described by its control block.
        if info.stage != n::Stage::Compute {
            return self.driver_bank(info.stage.nvn_index());
        }
        let layout = info.driver;
        let stage = info.stage.nvn_index();
        if layout.roots.iter().any(|&n| n > 64)
            || layout.uniform_buffers > 16
            || layout.storage_buffers > 16
            || layout.textures > 128
            || layout.images > 32
        {
            return Err(Error::Argument);
        }
        let end =
            layout.texture_start() as usize + usize::from(layout.textures + layout.images) * 8;
        if end > 0x800 {
            return Err(Error::Argument);
        }
        let mut out = vec![0; 0x800];
        let mut at = 16;
        for (root, &count) in self.roots[stage].iter().zip(&layout.roots) {
            for &word in &root[..usize::from(count)] {
                out[at..at + 4].copy_from_slice(&word.to_le_bytes());
                at += 4;
            }
            at = at.div_ceil(16) * 16;
        }
        for ranges in [
            &self.ubos[stage][..usize::from(layout.uniform_buffers)],
            &self.ssbos[stage][..usize::from(layout.storage_buffers)],
        ] {
            for range in ranges {
                out[at..at + 8].copy_from_slice(&range.address.to_le_bytes());
                out[at + 8..at + 12].copy_from_slice(
                    &u32::try_from(range.size)
                        .map_err(|_| Error::Argument)?
                        .to_le_bytes(),
                );
                at += 16;
            }
        }
        for handles in [
            &self.images.textures[stage][..usize::from(layout.textures)],
            &self.images.images[stage][..usize::from(layout.images)],
        ] {
            for handle in handles {
                out[at..at + 8].copy_from_slice(&handle.to_le_bytes());
                at += 8;
            }
        }
        self.mesh_driver(stage, &mut out);
        Ok(out)
    }

    pub(super) fn native_texture_bank(&self, stage: usize) -> Vec<u8> {
        let mut out = vec![0; 0x568];
        for (offset, handles) in [
            (0x20, &self.images.textures[stage][..32]),
            (0x120, &self.images.images[stage][..9]),
            (0x168, &self.images.samplers[stage][..128]),
        ] {
            for (index, handle) in handles.iter().enumerate() {
                let at = offset + index * 8;
                out[at..at + 8].copy_from_slice(&handle.to_le_bytes());
            }
        }
        out
    }
}
