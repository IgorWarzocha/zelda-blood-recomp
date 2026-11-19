//! Canonical conflict evidence for an admitted image writer.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native::replay::textures) fn capture_missing_texture_writer_baseline(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        storage: u64,
        size: u64,
        stamp: Option<&::memory::CpuWriteStamp>,
    ) -> Result<(), Error> {
        if self.memory.images[&serial].canonical_bytes != 0 {
            return Ok(());
        }
        let bytes = self
            .capture_texture_source(runtime, storage, size, Default::default())?
            .bytes;
        if let Some(stamp) = stamp {
            // Reusing a GPU image does not permit a fresh CPU baseline to
            // acknowledge stores that raced the snapshot read. A new
            // observation, not cached page coverage, validates the source.
            if !runtime
                .shared
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged(stamp)
                .map_err(|_| Error::Argument)?
            {
                return Err(Error::ConcurrentWrite {
                    address: storage,
                    size: bytes.len(),
                }
                .context(format!(
                    "texture writer baseline recapture changed serial={serial}"
                )));
            }
        }
        let native = self.memory.images.get_mut(&serial).unwrap();
        native.canonical_bytes = bytes.len() as u64;
        self.memory.cache.canonical_bytes += native.canonical_bytes;
        native
            .shadow
            .lock()
            .map_err(|_| Error::Argument)?
            .replace(bytes, native.image_generation);
        Ok(())
    }
}
