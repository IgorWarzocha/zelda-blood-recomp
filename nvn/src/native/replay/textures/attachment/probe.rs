//! Sparse attachment alias candidates during the existing bounded phase capture.
//! Metadata observations never grant contents, ownership or feedback semantics.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(in crate::native::replay::textures) struct Probe {
    number: u64,
    elapsed_ms: u128,
    requested: AttachedTexture,
    owner: u64,
    image: u64,
    generation: u64,
    backing: crate::native::virtual_pool::Span,
    description: layout::TexDesc,
    swizzle: [u8; 4],
    owner_prepared: bool,
    owner_protected: bool,
    owner_residency_pinned: bool,
    target_image: Option<u64>,
    attachment_usage_expected: bool,
}

impl Executor {
    pub(in crate::native::replay::textures) fn probe_attachment_alias(
        &self,
        runtime: &Runtime,
        requested: AttachedTexture,
        attachment: bool,
    ) -> Option<Box<Probe>> {
        let serial = requested.serial.value();
        if !attachment || self.operation_textures.owner(serial) != serial {
            return None;
        }
        let elapsed = crate::native::replay::phase_profile::event_diagnostic_elapsed()?;
        static ARMED: std::sync::Once = std::sync::Once::new();
        ARMED.call_once(|| eprintln!("nvn: attachment alias probe active; existing bounded phase capture, metadata-only candidates, first eight then powers of two; no source admission or ownership change"));
        if self.texture_alias_blocked(runtime, serial) {
            return None;
        }
        let target = runtime.textures.get(&serial)?;
        let geometry = layout::layout(&target.desc).ok()?;
        let spans = runtime
            .pool_catalog()
            .ok()?
            .spans(target.storage, geometry.size)
            .ok()?;
        let [backing] = spans.as_slice() else {
            return None;
        };
        // Match only resident candidates of the skipped shared-owner route.
        // No source/CPU proof is evaluated and no resident is refreshed here.
        let owner = self
            .texture_residents
            .exact_physical(*backing)
            .filter(|&owner| {
                if owner == serial || self.image_consumers.pinned(owner) {
                    return false;
                }
                let Some(native) = self.textures.get(&owner) else {
                    return false;
                };
                let Some(source) = runtime.textures.get(&owner) else {
                    return false;
                };
                !native.progress.pending()
                    && native.resident.as_ref().is_some_and(|resident| {
                        resident.overwritten.is_empty()
                            && resident.backing.serial == backing.serial
                            && resident.backing.offset == backing.offset
                            && resident.backing.size == backing.size
                    })
                    && target.desc.format == source.desc.format
                    && target.swizzle == source.swizzle
                    && resident::same_layout(&target.desc, &source.desc).is_ok_and(|same| same)
            })
            .min()?;
        static CANDIDATES: AtomicU64 = AtomicU64::new(0);
        let number = CANDIDATES.fetch_add(1, Relaxed) + 1;
        // Eight examples, then logarithmic receipts; no per-view event stream.
        if number > 8 && !number.is_power_of_two() {
            return None;
        }
        let native = self.textures.get(&owner)?;
        let info = layout::format_info(target.desc.format).ok()?;
        let compressed = info.block.width != 1 || info.block.height != 1;
        let astc = (0x79..=0x94).contains(&target.desc.format);
        Some(Box::new(Probe {
            number,
            elapsed_ms: elapsed.as_millis(),
            requested,
            owner,
            image: native.id,
            generation: native.generation(),
            backing: *backing,
            description: target.desc,
            swizzle: target.swizzle,
            owner_prepared: self.operation_textures.view_prepared(owner),
            owner_protected: self.operation_textures.contains(&owner),
            owner_residency_pinned: self.operation_textures.residency_pinned(owner),
            target_image: self.textures.get(&serial).map(|texture| texture.id),
            attachment_usage_expected: info.depth
                || info.stencil
                || !compressed
                || (!astc && info.block.width == 4 && info.block.height == 4),
        }))
    }

    pub(in crate::native::replay::textures) fn observe_attachment_alias(
        &self,
        probe: Option<Box<Probe>>,
        result: &Result<(u64, v::Format, v::Extent3D), Error>,
    ) {
        let Some(probe) = probe else { return };
        let serial = probe.requested.serial.value();
        let actual_owner = self.operation_textures.owner(serial);
        let actual_image = self.textures.get(&actual_owner).map(|texture| texture.id);
        let original_owner_image = self.textures.get(&probe.owner).map(|texture| texture.id);
        eprintln!(
            "nvn: attachment alias candidate={} elapsed_ms={} command={:?} requested={:?} candidate_owner={} candidate_image={} candidate_generation={} backing={:?} definition={:?} swizzle={:?} candidate_prepared={} candidate_protected={} candidate_residency_pinned={} target_image_before={:?} allocation_attachment_usage_expected={} result_ok={} actual_owner={actual_owner} actual_image={actual_image:?} candidate_owner_image_after={original_owner_image:?} same_native_image={}; exact resident backing/layout/format/swizzle, shared-owner route excluded for attachment; current source proofs, actual Vulkan usage, sampled feedback and clear/load/store ordering are not certified; metadata-only observation",
            probe.number,
            probe.elapsed_ms,
            self.command_cursor,
            probe.requested,
            probe.owner,
            probe.image,
            probe.generation,
            probe.backing,
            probe.description,
            probe.swizzle,
            probe.owner_prepared,
            probe.owner_protected,
            probe.owner_residency_pinned,
            probe.target_image,
            probe.attachment_usage_expected,
            result.is_ok(),
            actual_image == Some(probe.image),
        );
    }
}
