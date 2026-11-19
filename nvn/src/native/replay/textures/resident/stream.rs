//! Only a device-only resident writer can defer row bookkeeping until after
//! a generated draw pair. A canonical/prefix snapshot would observe one row.
use super::*;

impl Executor {
    pub(in crate::native::replay) fn stream_attachment_spans(
        &self,
        runtime: &Runtime,
        attachments: &[AttachedTexture],
    ) -> Result<Option<Vec<Span>>, Error> {
        let mut writes = Vec::with_capacity(attachments.len());
        for attached in attachments {
            let serial = attached.serial.value();
            if self.operation_textures.owner(serial) != serial {
                return Ok(None);
            }
            let Some(texture) = runtime.textures.get(&serial) else {
                return Ok(None);
            };
            let Some(native) = self.textures.get(&serial) else {
                return Ok(None);
            };
            let Some(resident) = native.resident.as_ref() else {
                return Ok(None);
            };
            if resident.backing.cpu_address.is_some()
                || resident.prefix_snapshot
                || resident.force_snapshot
                || !resident.overwritten.is_empty()
                || native.progress.pending()
                || texture.desc.target == 2
                || self.image_consumers.pinned(serial)
            {
                return Ok(None);
            }
            let spans = runtime.gpu_spans(texture.storage, texture.layout.size)?;
            let [current] = spans.as_slice() else {
                return Ok(None);
            };
            let original = resident.backing;
            if current.cpu_address.is_some()
                || (current.serial, current.offset, current.size)
                    != (original.serial, original.offset, original.size)
                || writes.iter().any(|other| span_overlaps(current, other))
            {
                return Ok(None);
            }
            writes.push(*current);
        }
        Ok(Some(writes))
    }
}
