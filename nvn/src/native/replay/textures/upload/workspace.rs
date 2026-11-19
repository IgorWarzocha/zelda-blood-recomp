//! Queue-ordered detile storage shared by successive canonical uploads.
use super::*;
mod source;

#[derive(Clone, Copy)]
struct Buffer {
    id: u64,
    capacity: u64,
}

#[derive(Default)]
pub(in crate::native::replay::textures) struct Workspace {
    source: Option<Buffer>,
    scratch: Option<Buffer>,
    initialized_source: source::Source,
    uploads: u64,
    reused: u64,
}

impl Executor {
    pub(super) fn texture_upload_scratch(&mut self, size: u64) -> Result<u64, Error> {
        self.texture_upload_buffer(false, size).map(|(id, _)| id)
    }

    fn texture_upload_buffer(&mut self, source: bool, size: u64) -> Result<(u64, bool), Error> {
        let old = if source {
            self.memory.cache.upload.source
        } else {
            self.memory.cache.upload.scratch
        };
        if let Some(buffer) = old.filter(|buffer| buffer.capacity >= size) {
            return Ok((buffer.id, true));
        }
        let capacity = size
            .max(4)
            .checked_next_power_of_two()
            .ok_or(Error::Argument)?;
        let id = self.id()?;
        self.gpu
            .create_buffer(id, capacity)
            .map_err(Error::Renderer)?;
        let slot = if source {
            &mut self.memory.cache.upload.source
        } else {
            &mut self.memory.cache.upload.scratch
        };
        *slot = Some(Buffer { id, capacity });
        if source {
            self.memory.cache.upload.initialized_source.invalidate();
        }
        if let Some(old) = old {
            self.gpu.destroy_buffer(old.id).map_err(Error::Renderer)?;
        }
        Ok((id, false))
    }

    pub(super) fn texture_upload_workspace(
        &mut self,
        source_bytes: u64,
        scratch_bytes: u64,
    ) -> Result<(u64, u64), Error> {
        let (source, reused_source) = self.texture_upload_buffer(true, source_bytes)?;
        let (scratch, reused_scratch) = self.texture_upload_buffer(false, scratch_bytes)?;
        let workspace = &mut self.memory.cache.upload;
        workspace.uploads += 1;
        workspace.reused += u64::from(reused_source && reused_scratch);
        if workspace.uploads.is_power_of_two() {
            eprintln!(
                "nvn: resident detile workspace uploads={} reused={} source_capacity={} scratch_capacity={}; canonical sources staged in queue order, scratch consumers retained",
                workspace.uploads,
                workspace.reused,
                workspace.source.unwrap().capacity,
                workspace.scratch.unwrap().capacity
            );
        }
        Ok((source, scratch))
    }

    pub(super) fn texture_upload_source_unchanged(
        &mut self,
        bytes: &std::sync::Arc<Vec<u8>>,
        range: &std::ops::Range<usize>,
    ) -> bool {
        self.memory
            .cache
            .upload
            .initialized_source
            .unchanged(bytes, range)
    }

    pub(super) fn remember_texture_upload_source(
        &mut self,
        bytes: &std::sync::Arc<Vec<u8>>,
        range: std::ops::Range<usize>,
    ) {
        self.memory
            .cache
            .upload
            .initialized_source
            .remember(bytes, range);
    }
}
