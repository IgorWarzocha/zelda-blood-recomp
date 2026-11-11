//! A private readonly view must not split a same-operation writable alias.
use super::{Candidate, Error, Executor, Range, Runtime};
use crate::native::virtual_pool::Span;

fn spans(runtime: &Runtime, range: Range) -> Result<Vec<Span>, Error> {
    if range.size == 0 {
        Ok(vec![runtime.gpu_contiguous(range.address)?])
    } else {
        runtime.gpu_spans(range.address, range.size)
    }
}

fn overlaps(a: &Span, b: &Span) -> bool {
    (a.serial == b.serial
        && a.offset < b.offset.saturating_add(b.size)
        && b.offset < a.offset.saturating_add(a.size))
        || a.cpu_address.zip(b.cpu_address).is_some_and(|(a0, b0)| {
            a0 < b0.saturating_add(b.size) && b0 < a0.saturating_add(a.size)
        })
}

impl Executor {
    pub(in crate::native::replay) fn writable_storage_alias(
        &self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
        candidates: &[Candidate],
        range: Range,
    ) -> Result<Option<(&'static str, u64)>, Error> {
        let target = spans(runtime, range)?;
        for (resource, candidate) in shader.storage_buffers.iter().zip(candidates) {
            if resource.flags & shader::SSBO_WRITTEN == 0
                || super::storage_fault::is_buffer(resource)
            {
                continue;
            }
            let Candidate::Available(other) = *candidate else {
                // An unresolved writable alternative is not proof of disjoint
                // storage. Retain the visible canonical path for this command.
                return Ok(Some((
                    "unresolved-storage-binding",
                    u64::from(resource.binding),
                )));
            };
            if other.address != 0
                && spans(runtime, other)?
                    .iter()
                    .any(|b| target.iter().any(|a| overlaps(a, b)))
            {
                return Ok(Some(("storage-binding", u64::from(resource.binding))));
            }
        }
        let mut textures = Vec::new();
        for resource in &shader.images {
            for element in 0..resource.count.max(1) {
                if let super::super::images::ResolvedImage::Registered(attached, _) =
                    self.resolved_image(runtime, shader, resource, element, true)?
                {
                    textures.push((attached.serial.value(), "storage-image-serial"));
                }
            }
        }
        if shader.stage != shader::Stage::Compute {
            textures.extend(
                self.graphics
                    .attachment_serials()
                    .map(|serial| (serial, "attachment-serial")),
            );
        }
        textures.sort_unstable_by_key(|entry| entry.0);
        textures.dedup_by_key(|entry| entry.0);
        for (serial, kind) in textures {
            let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
            // Conservatively cover every subresource of a writable image; a
            // readonly snapshot is optional, splitting an alias is incorrect.
            let size = crate::native::texture_layout::layout(&texture.desc)
                .map_err(|error| Error::Unsupported(format!("storage alias layout: {error:?}")))?
                .size;
            let other = spans(
                runtime,
                Range {
                    address: texture.storage,
                    size,
                },
            )?;
            if other.iter().any(|b| target.iter().any(|a| overlaps(a, b))) {
                return Ok(Some((kind, serial)));
            }
        }
        Ok(None)
    }
}
