//! Reclassify changed source words without rebuilding unchanged typed entries.
use super::*;
use crate::native::fast_map::FastMap;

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
        let mut handles: Option<FastMap<u32, Option<u32>>> = None;
        let mut proofs: Option<FastMap<u32, inventory::HandleProof>> = None;
        let mut prepared_views = HashMap::new();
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
            let next = if let Some(index) = handles.as_ref().unwrap_or(&old.handles).get(&handle) {
                index.unwrap_or(u32::MAX)
            } else {
                // Unknown in-range words need an exact slot witness even when
                // currently unregistered: a later registration can make that
                // same immutable word valid without changing source bytes.
                let id = handle & 0xfffff;
                if id >= pool.count {
                    u32::MAX
                } else {
                    if handles.as_ref().unwrap_or(&old.handles).len() >= 8192 {
                        // Bound historical hole metadata; ordinary rebuilding
                        // compacts to the exact current source inventory.
                        return Ok(None);
                    }
                    let (entry, proof) =
                        self.classify_bindless_handle(runtime, r, handle, &mut prepared_views)?;
                    if entry.is_some() {
                        // A genuine newly valid handle changes native count;
                        // use the ordinary compact typed builder, not padding.
                        return Ok(None);
                    }
                    handles
                        .get_or_insert_with(|| (*old.handles).clone())
                        .insert(handle, None);
                    if proof.has_dependencies() {
                        proofs
                            .get_or_insert_with(|| (*old.proofs).clone())
                            .insert(handle, proof);
                    }
                    u32::MAX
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
            pools: old.pools,
            map,
            entries: old.entries.clone(),
            word_indices,
            handles: handles.map(Arc::new).unwrap_or_else(|| old.handles.clone()),
            proofs: proofs.map(Arc::new).unwrap_or_else(|| old.proofs.clone()),
            _leases: old._leases.clone(),
        })))
    }
}
