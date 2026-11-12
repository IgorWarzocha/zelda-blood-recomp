//! Exact physical/layout aliases retain one native image and its dirty owner.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

fn same_storage(a: &Span, b: &Span) -> bool {
    a.size == b.size
        && ((a.serial == b.serial && a.offset == b.offset)
            || a.cpu_address
                .zip(b.cpu_address)
                .is_some_and(|(a, b)| a == b))
}

fn same_layout(a: &layout::TexDesc, b: &layout::TexDesc) -> Result<bool, Error> {
    // Compare every address/layout input, not just dimensions or byte count.
    if (
        a.target, a.flags, a.samples, a.width, a.height, a.depth, a.levels, a.stride, a.packaged,
    ) != (
        b.target, b.flags, b.samples, b.width, b.height, b.depth, b.levels, b.stride, b.packaged,
    ) {
        return Ok(false);
    }
    if a.format == b.format {
        // Identical depth/converted formats retain the same representation;
        // only reinterpretation needs the native color-class checks below.
        return Ok(true);
    }
    let a = layout::format_info(a.format).map_err(texture_error)?;
    let b = layout::format_info(b.format).map_err(texture_error)?;
    // Decoded/converted formats are not a bit-preserving native image alias.
    // Keep depth/stencil and compressed reinterpretations on canonical bytes.
    Ok(a.block.width == 1
        && a.block.height == 1
        && b.block.width == 1
        && b.block.height == 1
        && a.block.bytes == b.block.bytes
        && !a.depth
        && !a.stencil
        && !b.depth
        && !b.stencil
        && !a.expand_rgb
        && !b.expand_rgb
        && a.conversion == layout::Conversion::None
        && b.conversion == layout::Conversion::None
        && g::compatible_texture_view_formats(a.format).contains(&b.format))
}

impl Executor {
    /// Share only within the current command; the established resident remains
    /// the sole native/canonical owner and retains all of its physical users.
    pub(in crate::native::replay::textures) fn shared_texture_owner(
        &self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<Option<u64>, Error> {
        let existing = self.operation_textures.owner(serial);
        if existing != serial {
            return Ok(Some(existing));
        }
        if self.audit.enabled()
            || runtime.frame_dump.is_some()
            || self.textures.contains_key(&serial)
        {
            return Ok(None);
        }
        let target = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let size = layout::layout(&target.desc).map_err(texture_error)?.size;
        let spans = runtime.gpu_spans(target.storage, size)?;
        runtime.counter_span_dependency(&spans)?;
        let [backing] = spans.as_slice() else {
            return Ok(None);
        };
        for owner in self.texture_residents.overlapping(&spans) {
            if owner == serial
                || !self.operation_textures.view_prepared(owner)
                || self.image_consumers.pinned(owner)
            {
                continue;
            }
            let texture = &self.textures[&owner];
            let Some(resident) = &texture.resident else {
                continue;
            };
            let source = runtime.textures.get(&owner).ok_or(Error::Object(owner))?;
            if !texture.progress.pending()
                && resident.overwritten.is_empty()
                && backing.serial == resident.backing.serial
                && backing.offset == resident.backing.offset
                && backing.size == resident.backing.size
                && target.desc.format == source.desc.format
                && target.swizzle == source.swizzle
                && same_layout(&target.desc, &source.desc)?
            {
                return Ok(Some(owner));
            }
        }
        Ok(None)
    }

    pub(super) fn adopt_texture_alias(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        owner: u64,
        spans: &[Span],
    ) -> Result<bool, Error> {
        let [backing] = spans else { return Ok(false) };
        // A future catalogue member needs residency protection, not a fixed
        // destination allocation. Once its view is prepared, identity is fixed.
        // Keep protected owners fixed: a later candidate may still need them.
        if self.image_consumers.pinned(owner)
            || self.image_consumers.pinned(serial)
            || self.operation_textures.contains(&owner)
            || self.operation_textures.view_prepared(serial)
            || self.textures.get(&serial).is_some_and(|t| {
                t.progress.pending() || t.resident.as_ref().is_some_and(|r| !r.dirty.is_empty())
            })
        {
            return Ok(false);
        }
        let old = runtime.textures.get(&owner).ok_or(Error::Object(owner))?;
        let new = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let resident = self.textures[&owner]
            .resident
            .as_ref()
            .ok_or(Error::Argument)?;
        if !resident.overwritten.is_empty() {
            return Ok(false);
        }
        if !same_storage(backing, &resident.backing) || !same_layout(&old.desc, &new.desc)? {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!(
                "nvn: native image alias canonical fallback: owner={owner} source={:?} target={serial} description={:?}; requires exact full backing/layout and native color format class",
                old.desc, new.desc
            ));
            return Ok(false);
        }
        // Native CPU stores still invalidate or conflict with this owner.
        // Sharing an image does not acknowledge unseen CPU source mutations.
        self.refresh_mapped_owner(runtime, owner)?;
        let Some(resident) = self.textures[&owner].resident.as_ref() else {
            return Ok(false);
        };
        let dirty = !resident.dirty.is_empty();
        let lease = runtime.texture_owners.lease(dirty.then_some(serial));
        // Retire only the stale destination allocation; Vulkan defers actual
        // destruction through its recorded/submitted physical users.
        self.retire_texture(serial)?;
        runtime.track_resident_texture(serial, dirty.then_some(*backing))?;
        runtime.track_resident_texture(owner, None)?;
        let mut texture = self.textures.remove(&owner).ok_or(Error::Object(owner))?;
        self.texture_cache.inactive.remove(owner);
        let resident = texture.resident.as_mut().ok_or(Error::Argument)?;
        resident.backing = *backing;
        resident._dirty_lease = lease;
        for attached in resident
            .dirty
            .iter_mut()
            .chain(&mut resident.pending_writes)
        {
            attached.serial = crate::record::TextureSerial::new(serial);
        }
        // The proof names the former pool wrapper. Dirty native bytes remain
        // resident; a later clean CPU source consumer obtains a fresh proof.
        texture.source = None;
        let used_at = texture.used_at;
        self.textures.insert(serial, texture);
        self.touch_texture(serial, used_at);
        self.texture_residents.remove(&owner);
        self.texture_residents.insert(serial, *backing);
        static ADOPTIONS: AtomicU64 = AtomicU64::new(0);
        let count = ADOPTIONS.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() && count <= 65536 {
            eprintln!(
                "nvn: EXPERIMENT native image alias adoptions={count} owner={owner} target={serial} bytes={} dirty={dirty}; unprepared destination may adopt, protected owner fixed, same GPU image, no canonical roundtrip",
                backing.size
            );
        }
        Ok(true)
    }
}
