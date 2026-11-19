//! Exact physical/layout aliases retain one native image and its dirty owner.
use super::*;
use crate::native::DeviceSession;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(in crate::native::replay::textures) struct Admission {
    pub owner: Option<u64>,
    pub checked: Option<(Arc<crate::native::texture::Texture>, bool)>,
}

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
    pub(in crate::native::replay::textures) fn texture_definition(
        &self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Option<Arc<crate::native::texture::Texture>> {
        // Texture serials are never rebound. Semantic retirement removes its
        // native allocation and memberships before removing the definition.
        self.memory
            .images
            .get(&serial)
            .map(|texture| texture.definition.clone())
            .or_else(|| runtime.shared.textures.get(&serial))
    }

    pub(in crate::native::replay::textures) fn track_exact_texture_source(
        &mut self,
        serial: u64,
        backing: Span,
    ) {
        self.memory.cache.source_backings.insert(
            serial,
            backing,
            &self.memory.images[&serial].definition,
        );
    }

    pub(in crate::native::replay::textures) fn track_exact_texture_resident(
        &mut self,
        serial: u64,
        backing: Span,
    ) {
        self.memory
            .backings
            .insert(serial, backing, &self.memory.images[&serial].definition);
    }

    pub(in crate::native::replay::textures) fn texture_alias_blocked(
        &self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> bool {
        self.audit.enabled()
            || runtime.frame_dump.is_some()
            || self.operation_textures.view_prepared(serial)
            || self.image_consumers.pinned(serial)
            || self.memory.images.get(&serial).is_some_and(|t| {
                t.progress.pending() || t.resident.as_ref().is_some_and(|r| !r.dirty.is_empty())
            })
    }

    /// The backing index only locates candidates; current source proofs and
    /// resident ownership still decide whether their contents may be shared.
    pub(in crate::native::replay::textures) fn shared_texture_owner(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<Option<u64>, Error> {
        self.texture_owner_admission(runtime, serial)
            .map(|admission| admission.owner)
    }

    /// The source verdict belongs only to this uninterrupted view admission.
    /// Never retain it over allocation, a renderer loan or a guest operation.
    pub(in crate::native::replay::textures) fn texture_owner_admission(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<Admission, Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "texture-owner-admission",
            "owner-mapping-gates",
        );
        let existing = self.operation_textures.owner(serial);
        if existing != serial {
            return Ok(Admission {
                owner: Some(existing),
                ..Admission::default()
            });
        }
        if self.texture_alias_blocked(runtime, serial) {
            return Ok(Admission::default());
        }
        let target = self
            .texture_definition(runtime, serial)
            .ok_or(Error::Object(serial))?;
        let size = target.layout.size;
        let spans = target.spans(runtime, size)?;
        let spans = &spans[..];
        timing.resource(serial, size);
        runtime.counter_span_dependency(spans)?;
        self.memory.pools.ensure_healthy(runtime)?;
        timing.advance("source-proof");
        let mut search = super::super::source::AliasSource::new(spans);
        if self.reuse_sampled_source_spans(runtime, serial, &mut search)? {
            return Ok(Admission {
                checked: Some((target, true)),
                ..Admission::default()
            });
        }
        timing.advance("alias-search");
        let owner =
            self.shared_texture_owner_after_source(runtime, serial, &target, size, &mut search)?;
        Ok(Admission {
            owner,
            checked: owner.is_none().then_some((target, false)),
        })
    }

    /// The target was just rejected in this same source search; inspect alias
    /// candidates without remapping or revalidating the target a second time.
    pub(in crate::native::replay::textures) fn shared_texture_owner_after_source(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        target: &crate::native::texture::Texture,
        size: u64,
        search: &mut super::super::source::AliasSource<'_>,
    ) -> Result<Option<u64>, Error> {
        let existing = self.operation_textures.owner(serial);
        if existing != serial {
            return Ok(Some(existing));
        }
        if self.texture_alias_blocked(runtime, serial) {
            return Ok(None);
        }
        let spans = search.spans();
        let [backing] = spans else {
            return Ok(None);
        };
        let residents = self.memory.backings.exact(*backing, target);
        let sources = self.memory.cache.source_backings.exact(*backing, target);
        let residents = residents.as_deref().map_or(&[][..], Vec::as_slice);
        let sources = sources.as_deref().map_or(&[][..], Vec::as_slice);
        for owner in ordered_union(residents, sources) {
            if owner == serial || self.image_consumers.pinned(owner) {
                continue;
            }
            let Some(texture) = self.memory.images.get(&owner) else {
                continue;
            };
            if texture.progress.pending() {
                continue;
            }
            let source = &texture.definition;
            let owner_backing = match &texture.resident {
                Some(resident) if resident.overwritten.is_empty() => Some(resident.backing),
                Some(_) => None,
                None => texture.source_backing(),
            };
            let Some(owner_backing) = owner_backing else {
                continue;
            };
            if backing.serial != owner_backing.serial
                || backing.offset != owner_backing.offset
                || backing.size != owner_backing.size
            {
                continue;
            }
            let resident = texture.resident.is_some();
            if resident {
                return Ok(Some(owner));
            }
            // Equal guest addresses share the target's live mapping lookup.
            // Other addresses still resolve independently: view preparation
            // uses the owner's definition, not merely its historical proof.
            if source.storage != target.storage {
                let current = source.spans(runtime, size)?;
                runtime.counter_span_dependency(&current)?;
                let [current] = &current[..] else {
                    continue;
                };
                if (
                    current.serial,
                    current.offset,
                    current.size,
                    current.storage_size,
                    current.cpu_address,
                ) != (
                    backing.serial,
                    backing.offset,
                    backing.size,
                    backing.storage_size,
                    backing.cpu_address,
                ) {
                    continue;
                }
            }
            if self.reuse_sampled_source_spans(runtime, owner, search)? {
                return Ok(Some(owner));
            }
        }
        Ok(None)
    }

    pub(in crate::native::replay::textures) fn activate_shared_texture_owner(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        owner: u64,
    ) -> Result<(), Error> {
        if self.operation_textures.owner(serial) == owner {
            return Ok(());
        }
        self.protect_texture(owner);
        let replaced = self.memory.images.contains_key(&serial);
        if replaced {
            runtime.track_resident_texture(serial, None)?;
            self.retire_texture(serial)?;
        }
        self.operation_textures.share(serial, owner);
        static SHARES: AtomicU64 = AtomicU64::new(0);
        static REPLACED: AtomicU64 = AtomicU64::new(0);
        let count = SHARES.fetch_add(1, Ordering::Relaxed) + 1;
        if replaced {
            REPLACED.fetch_add(1, Ordering::Relaxed);
        }
        if count.is_power_of_two() {
            eprintln!(
                "nvn: persistent exact image owner reuse={count} replaced_allocations={}; canonical owner and physical lifetime retained",
                REPLACED.load(Ordering::Relaxed)
            );
        }
        Ok(())
    }

    pub(super) fn adopt_texture_alias(
        &mut self,
        runtime: &DeviceSession,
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
            || self.memory.images.get(&serial).is_some_and(|t| {
                t.progress.pending() || t.resident.as_ref().is_some_and(|r| !r.dirty.is_empty())
            })
        {
            return Ok(false);
        }
        let old = self.texture_definition(runtime, owner).ok_or_else(|| {
            Error::Object(owner).context(format!(
                "image alias owner logical definition missing: owner={owner} target={serial} native_owner_present={}",
                self.memory.images.contains_key(&owner),
            ))
        })?;
        let new = self
            .texture_definition(runtime, serial)
            .ok_or(Error::Object(serial))?;
        let resident = self.memory.images[&owner]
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
        let Some(resident) = self.memory.images[&owner].resident.as_ref() else {
            return Ok(false);
        };
        let dirty = !resident.dirty.is_empty();
        let lease = runtime.shared.texture_owners.lease(dirty.then_some(serial));
        // Retire only the stale destination allocation; Vulkan defers actual
        // destruction through its recorded/submitted physical users.
        self.retire_texture(serial)?;
        runtime.track_resident_texture(serial, dirty.then_some(*backing))?;
        runtime.track_resident_texture(owner, None)?;
        let mut texture = self
            .memory
            .images
            .remove(&owner)
            .ok_or(Error::Object(owner))?;
        self.transfer_texture_residency(owner, serial);
        self.memory.cache.inactive.transfer(owner, serial);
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
        texture.definition = new;
        self.memory.images.insert(serial, texture);
        self.memory.backings.remove(&owner);
        self.memory.cache.source_backings.remove(&owner);
        self.track_exact_texture_resident(serial, *backing);
        static ADOPTIONS: AtomicU64 = AtomicU64::new(0);
        let count = ADOPTIONS.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() && count <= 65536 {
            eprintln!(
                "nvn: native image alias adoptions={count} owner={owner} target={serial} bytes={} dirty={dirty}; unprepared destination may adopt, protected owner fixed, same GPU image, no canonical roundtrip",
                backing.size
            );
        }
        Ok(true)
    }
}

fn ordered_union<'a>(residents: &'a [u64], sources: &'a [u64]) -> impl Iterator<Item = u64> + 'a {
    let mut residents = residents.iter().copied().peekable();
    let mut sources = sources.iter().copied().peekable();
    std::iter::from_fn(move || match (residents.peek(), sources.peek()) {
        (Some(a), Some(b)) if a == b => {
            sources.next();
            residents.next()
        }
        (Some(a), Some(b)) if a > b => sources.next(),
        (None, _) => sources.next(),
        _ => residents.next(),
    })
}
