//! Reclassify changed source words without rebuilding unchanged typed entries.
use super::*;

impl Executor {
    pub(super) fn refresh_bindless_table(
        &mut self,
        runtime: &Runtime,
        r: &shader::Resource,
        old: &Table,
        source: Arc<Source>,
    ) -> Result<Option<Arc<Table>>, Error> {
        if source.bytes.len() != old.source.bytes.len() {
            return Ok(None);
        }
        let pool = self.images.texture_pool.ok_or(Error::Argument)?;
        let mut changed = 0u64;
        let mut indices: Option<Vec<u32>> = None;
        let delta = source
            .delta
            .as_ref()
            .filter(|(previous, _)| previous.ptr_eq(&Arc::downgrade(&old.source)));
        let words: Box<dyn Iterator<Item = usize> + '_> = if let Some((_, words)) = delta {
            Box::new(words.iter().map(|&word| word as usize))
        } else if old.source.bytes == source.bytes {
            Box::new(std::iter::empty())
        } else {
            Box::new(0..source.bytes.len() / 4)
        };
        for word in words {
            let before = &old.source.bytes[word * 4..word * 4 + 4];
            let after = &source.bytes[word * 4..word * 4 + 4];
            if before == after
                || ((word as u32).wrapping_mul(4) & r.native_byte_mask) != r.native_byte_residue
            {
                continue;
            }
            let handle = u32::from_le_bytes(after.try_into().unwrap());
            let next = if let Some(index) = old.handles.get(&handle) {
                index.unwrap_or(u32::MAX)
            } else {
                // Prove a real hole, rather than accepting changed bytes on
                // faith. Unknown potentially valid handles take the full
                // typed resolver, including all sampler/format checks.
                let id = handle & 0xfffff;
                if id >= pool.count
                    || (handle != 0 && runtime.texture_descriptor(pool, id)?.is_none())
                {
                    u32::MAX
                } else {
                    return Ok(None);
                }
            };
            if next != old.word_indices[word] {
                indices.get_or_insert_with(|| old.word_indices.to_vec())[word] = next;
                changed += 1;
            }
        }
        let (map, word_indices) = if let Some(indices) = indices {
            let count = u32::try_from(indices.iter().filter(|&&i| i != u32::MAX).count())
                .map_err(|_| Error::Argument)?;
            let mut bytes = Vec::with_capacity((1 + count as usize * 2) * 4);
            bytes.extend_from_slice(&count.to_le_bytes());
            for (word, &index) in indices.iter().enumerate() {
                if index == u32::MAX {
                    continue;
                }
                bytes.extend_from_slice(
                    &u32::try_from(word)
                        .map_err(|_| Error::Argument)?
                        .to_le_bytes(),
                );
                bytes.extend_from_slice(&index.to_le_bytes());
            }
            let id = self.id()?;
            self.gpu
                .create_snapshot_buffer(id, &bytes)
                .map_err(Error::Renderer)?;
            (
                Arc::new(NativeMap {
                    id,
                    bytes: bytes.len() as u64,
                }),
                indices.into(),
            )
        } else {
            self.bindless.map_reuses += 1;
            (old.map.clone(), old.word_indices.clone())
        };
        self.bindless.refreshes += 1;
        if self.bindless.refreshes.is_power_of_two() {
            eprintln!(
                "nvn: native bindless incremental_refreshes={} immutable_map_reuses={} changed_word_classes={changed} retained_descriptors={} shared_source_delta_words={:?}; current immutable source and live texture coherence retained",
                self.bindless.refreshes,
                self.bindless.map_reuses,
                old.entries.len(),
                delta.map(|(_, words)| words.len())
            );
        }
        Ok(Some(Arc::new(Table {
            source,
            epoch: old.epoch,
            pools: old.pools,
            map,
            entries: old.entries.clone(),
            word_indices,
            handles: old.handles.clone(),
            _leases: old._leases.clone(),
        })))
    }
}
