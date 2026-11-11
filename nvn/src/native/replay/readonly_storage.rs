//! Queue-owned CPU storage inputs must not follow later native guest stores.
use super::{Error, Executor, Range, Runtime};
use std::{collections::VecDeque, sync::Arc};

const CACHE_BYTES: usize = 128 * 1024 * 1024;

struct Entry {
    // Strong identity witness: a new capture can never reuse this allocation.
    bytes: Arc<Vec<u8>>,
    buffer: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: VecDeque<Entry>,
    bytes: usize,
}

impl Executor {
    /// Only readonly, non-writable-aliased descriptors may use private storage.
    /// None means this packet captured no eligible bytes: preserve the actual
    /// canonical GPU owner and ordinary descriptor path, not invented contents.
    pub(super) fn readonly_storage_snapshot(
        &mut self,
        runtime: &Runtime,
        mut range: Range,
        transients: &mut Vec<u64>,
    ) -> Result<Option<(u64, u64, u64)>, Error> {
        if range.size == 0 {
            range.size = runtime.gpu_contiguous(range.address)?.size;
        }
        let spans = runtime.gpu_spans(range.address, range.size)?;
        // Frozen canonical releases are still GPU-owned until publication.
        // Do not let an apparently valid frontend capture override them.
        let mut owned = false;
        for pool in self.pools.values() {
            owned |= pool.shadow.pending_epoch(&spans)?.is_some();
        }
        if !owned {
            if let Some((bytes, offset)) =
                runtime.captured_storage_source(range.address, range.size)?
            {
                let cache = &mut self.readonly_storage;
                if let Some(index) = cache
                    .entries
                    .iter()
                    .position(|e| Arc::ptr_eq(&e.bytes, &bytes))
                {
                    let entry = cache.entries.remove(index).ok_or(Error::Argument)?;
                    let buffer = entry.buffer;
                    cache.entries.push_back(entry);
                    return Ok(Some((buffer, offset as u64, range.size)));
                }
                if bytes.len() > CACHE_BYTES {
                    let end = offset
                        .checked_add(usize::try_from(range.size).map_err(|_| Error::Argument)?)
                        .ok_or(Error::Argument)?;
                    return self.transient(&bytes[offset..end], transients).map(Some);
                }
                while self.readonly_storage.bytes + bytes.len() > CACHE_BYTES {
                    let entry = self
                        .readonly_storage
                        .entries
                        .pop_front()
                        .ok_or(Error::Argument)?;
                    self.readonly_storage.bytes -= entry.bytes.len();
                    // Another descriptor in this same operation may already
                    // name it but not be recorded yet. Retire with this body's
                    // transients, then Vulkan retains all physical consumers.
                    transients.push(entry.buffer);
                }
                let buffer = self.id()?;
                self.gpu
                    .create_snapshot_buffer(buffer, &bytes)
                    .map_err(Error::Renderer)?;
                self.readonly_storage.bytes += bytes.len();
                self.readonly_storage
                    .entries
                    .push_back(Entry { bytes, buffer });
                static REPORT: std::sync::Once = std::sync::Once::new();
                REPORT.call_once(|| eprintln!("nvn: readonly imported storage uses immutable queue captures; native snapshot reuse bounded to 128 MiB; GPU-written bytes retain ordered owners"));
                return Ok(Some((buffer, offset as u64, range.size)));
            }
        }
        // The ordinary uniform composer already overlays only uncovered runs
        // from the real ordered GPU owner. It also applies exact writer masks.
        let size = usize::try_from(range.size).map_err(|_| Error::Argument)?;
        let (_, mut captured) = runtime.captured_uniform(range.address, size)?;
        self.mask_gpu_uniform_capture(&spans, &mut captured)?;
        if !captured.iter().any(|v| *v) {
            return Ok(None);
        }
        self.gpu_uniform(runtime, range, size, transients).map(Some)
    }
}
