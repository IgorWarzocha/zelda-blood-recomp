//! Immutable destination-word schedules preserve every unowned tiled byte.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Schedule {
    pub first: u32,
    pub count: u32,
    pub words: u32,
}

/// An immutable table already copied into a caller-retained private workspace.
/// Source image pixels are copied later; this plan is not content authority.
pub struct TextureRetileWords {
    source: u64,
    allocation: u64,
    target: u64,
    offset: u64,
    parameters: TextureDetile,
    written: Vec<(u64, u64)>,
    schedule: Schedule,
}

impl GameRenderer {
    /// Linear image bytes and every interval table share one descriptor extent.
    pub fn texture_retile_buffer_limit(&self) -> u64 {
        u64::from(self.adapter.limits.max_storage_buffer_range)
    }

    /// `written` contains only complete aligned texel words of this mip/layer.
    /// The caller proves coverage against its immutable layout plan and retains
    /// the private workspace. Place all tables beyond its largest image payload
    /// and prepare them before the first pool store: ordinary upload admission
    /// may seal a prefix, while a logical ownership transfer must remain whole.
    pub fn prepare_retile_texture_words(
        &mut self,
        source: u64,
        allocation: u64,
        target: u64,
        offset: u64,
        p: TextureDetile,
        written: Vec<(u64, u64)>,
        table_offset: u64,
    ) -> Result<Option<TextureRetileWords>, Error> {
        if !self.direct_retile_target(allocation, target, offset, &p, &written)? {
            return Ok(None);
        }
        let linear_bytes = u64::from(p.row_bytes)
            .checked_mul(u64::from(p.rows))
            .and_then(|v| v.checked_mul(u64::from(p.slices)))
            .ok_or(Error::Memory)?;
        if p.output_row != p.row_bytes
            || linear_bytes == 0
            || linear_bytes > u64::from(u32::MAX) - 3
        {
            return Err(Error::Unsupported);
        }
        if table_offset < linear_bytes || table_offset % 4 != 0 {
            return Err(Error::Unsupported);
        }
        let first = u32::try_from(table_offset / 4).map_err(|_| Error::Unsupported)?;
        let count = u32::try_from(written.len()).map_err(|_| Error::Unsupported)?;
        let source_bytes = table_offset
            .checked_add(u64::from(count) * 8)
            .ok_or(Error::Memory)?;
        if source_bytes > u64::from(self.adapter.limits.max_storage_buffer_range) {
            return Ok(None);
        }
        let src = self.buffers.get(&source).ok_or(Error::Missing)?;
        if source == target
            || src.is_imported()
            || src.is_sparse()
            || src.is_snapshot()
            || self.buffer_publications.contains_key(&source)
            || source_bytes > src.size
        {
            return Err(Error::Unsupported);
        }
        let alignment = self
            .adapter
            .limits
            .min_storage_buffer_offset_alignment
            .max(4);
        let aligned = offset / alignment * alignment;
        let mut words = 0u32;
        let mut table = Vec::with_capacity(written.len() * 8);
        for &(at, size) in &written {
            words = words
                .checked_add(u32::try_from(size / 4).map_err(|_| Error::Unsupported)?)
                .ok_or(Error::Unsupported)?;
            // Table destinations are relative to the aligned descriptor, not
            // the guest allocation. The shared push base is mip_base + delta:
            // (at - aligned) - (mip_base + delta) = (at - offset) - mip_base.
            // The inverse receives the original mip-relative byte address,
            // while dst[destination] includes the descriptor delta once.
            let destination = u32::try_from((at - aligned) / 4).map_err(|_| Error::Unsupported)?;
            table.extend_from_slice(&destination.to_le_bytes());
            table.extend_from_slice(&words.to_le_bytes());
        }
        if u64::from(words) * 4 > linear_bytes {
            return Err(Error::Unsupported);
        }
        for &(at, size) in &written {
            self.ensure_buffer_resident(target, at, size)?;
        }
        // Upload pages capture immutable CPU-owned table bytes and retire with
        // their real body. The workspace tail is not mapped/rewritten by CPU;
        // its COPY writer precedes this COMPUTE reader in the normal ledger.
        self.update_buffer(source, table_offset, &table)?;
        Ok(Some(TextureRetileWords {
            source,
            allocation,
            target,
            offset,
            parameters: p,
            written,
            schedule: Schedule {
                first,
                count,
                words,
            },
        }))
    }

    /// Record after the source mip's real image-to-linear copy. Preparing every
    /// table beforehand keeps upload-prefix submission outside these pool writes.
    pub fn retile_texture_buffer_words(
        &mut self,
        prepared: TextureRetileWords,
    ) -> Result<(), Error> {
        let TextureRetileWords {
            source,
            allocation,
            target,
            offset,
            parameters,
            written,
            schedule,
        } = prepared;
        self.detile_texture_buffer_at(
            source,
            0,
            allocation,
            target,
            offset,
            Some(&written),
            Some(schedule),
            &parameters,
        )?;
        if let Some(publication) = self.buffer_publications.get(&target) {
            publication.overwrite_ranges(&written)?;
        }
        Ok(())
    }
}
