//! Exact physical, CPU-write and ordered GPU-mutation proofs for private sources.
use super::*;

impl Executor {
    pub(super) fn bindless_source(
        &mut self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<Arc<Source>, Error> {
        if range.address == 0 || range.size == 0 || range.address & 3 != 0 || range.size & 3 != 0 {
            return Err(Error::Unsupported(
                "native bindless table requires a bounded source range".into(),
            ));
        }
        self.sync_source_observation(runtime);
        let spans = runtime.gpu_spans(range.address, range.size)?;
        runtime.counter_span_dependency(&spans)?;
        let [backing] = spans.as_slice() else {
            return Err(Error::Unsupported(
                "native bindless table crosses physical mappings".into(),
            ));
        };
        let backing = *backing;
        let version =
            runtime.texture_source_version(backing.serial, backing.offset, backing.size)?;
        let key = (range.address, range.size);
        self.bindless.clock = self.bindless.clock.checked_add(1).ok_or(Error::Argument)?;
        self.bindless.source_uses.insert(key, self.bindless.clock);
        let mut memory = if backing.cpu_address.is_some() {
            Some(runtime.memory.lock().map_err(|_| Error::Argument)?)
        } else {
            None
        };
        if let Some(old) = self.bindless.sources.get(&key) {
            let b = old.backing;
            if (b.serial, b.offset, b.size, b.storage_size, b.cpu_address)
                == (
                    backing.serial,
                    backing.offset,
                    backing.size,
                    backing.storage_size,
                    backing.cpu_address,
                )
                && old.version == version
                && match (&mut memory, &old.stamp) {
                    (None, None) => true,
                    (Some(memory), Some(stamp)) => memory
                        .cpu_write_unchanged_observed(stamp, &mut self.source_observation)
                        .map_err(|e| {
                            Error::Unsupported(format!("native table source observation: {e:?}"))
                        })?,
                    _ => false,
                }
            {
                self.bindless.hits += 1;
                if self.bindless.hits.is_power_of_two() {
                    eprintln!(
                        "nvn: native bindless immutable_source_hits={} source_readbacks={} source_bytes={}",
                        self.bindless.hits, self.bindless.reads, range.size
                    );
                }
                return Ok(old.clone());
            }
        }
        let stamp = match (&mut memory, backing.cpu_address) {
            (Some(memory), Some(address)) => memory
                .cpu_write_stamp_observed(
                    ::memory::GuestAddr::new(address),
                    range.size,
                    &mut self.source_observation,
                )
                .map_err(|e| Error::Unsupported(format!("native table source stamp: {e:?}")))?,
            _ => None,
        };
        if backing.cpu_address.is_some() && stamp.is_none() {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| {
                eprintln!(
                    "nvn: native bindless source eager refresh: CPU write coverage unavailable"
                )
            });
        }
        drop(memory);
        let lead = range.address % u64::from(self.storage_alignment).max(1);
        let size = range.size.checked_add(lead).ok_or(Error::Argument)?;
        let (source, offset, _) = self.range(
            runtime,
            Range {
                address: range.address - lead,
                size,
            },
        )?;
        let id = self.id()?;
        self.gpu.create_buffer(id, size).map_err(Error::Renderer)?;
        self.gpu
            .copy_buffer(source, offset, id, 0, size)
            .map_err(Error::Renderer)?;
        // This is a genuine descriptor-construction consumer boundary, not CPU
        // rendering. The shader reads this exact same immutable private copy.
        let bytes = self
            .gpu
            .download_range(id, lead, range.size)
            .map_err(Error::Renderer)?;
        let delta = self.bindless.sources.get(&key).and_then(|old| {
            if old.bytes.len() != bytes.len() {
                return None;
            }
            let mut words = Vec::new();
            // Dense mutations keep the bounded ordinary comparison path;
            // do not retain another full source-sized index allocation.
            let limit = bytes.len() / 32;
            for (block, (before, after)) in old.bytes.chunks(256).zip(bytes.chunks(256)).enumerate()
            {
                // Slice equality vectorizes unchanged blocks. Inspect individual
                // words only inside changed blocks, once for all typed views.
                if before == after {
                    continue;
                }
                for (word, (before, after)) in before
                    .chunks_exact(4)
                    .zip(after.chunks_exact(4))
                    .enumerate()
                {
                    if before != after {
                        words.push(u32::try_from(block * 64 + word).ok()?);
                        if words.len() > limit {
                            return None;
                        }
                    }
                }
            }
            Some((Arc::downgrade(old), words))
        });
        let source = Arc::new(Source {
            range,
            backing,
            version,
            stamp,
            buffer: id,
            lead,
            bytes,
            delta,
        });
        if let Some(old) = self.bindless.sources.insert(key, source.clone()) {
            self.bindless.retired_sources.push(old);
        }
        self.bindless.reads += 1;
        if self.bindless.reads.is_power_of_two() {
            eprintln!(
                "nvn: native bindless descriptor source_readbacks={} immutable_source_hits={} source_bytes={}",
                self.bindless.reads, self.bindless.hits, range.size
            );
        }
        Ok(source)
    }
}
