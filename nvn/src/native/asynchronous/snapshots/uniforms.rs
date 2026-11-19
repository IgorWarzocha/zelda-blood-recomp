//! Imported CPU shader inputs: capture, ordered invalidation and packet ownership.
use super::*;
mod geometry;
mod mapped;
pub(in crate::native) use mapped::InputGeometry;
mod selection;

impl Runtime {
    pub(in crate::native) fn queued_native_input_cut(
        &self,
    ) -> Result<Option<NativeInputCut>, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok(visibility.active.as_ref().map(input_cut))
    }

    pub(in crate::native) fn queued_buffer_declarations(&self) -> Option<Arc<Declarations>> {
        self.asynchronous
            .visibility
            .lock()
            .ok()?
            .active
            .as_ref()?
            .declarations
            .clone()
    }

    pub(in crate::native) fn queued_buffer_cut(
        &self,
    ) -> Result<(Option<NativeInputCut>, Option<Arc<Declarations>>), Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok(match visibility.active.as_ref() {
            Some(packet) => (Some(input_cut(packet)), packet.declarations.clone()),
            None => (None, None),
        })
    }

    // A coarse proof of unchanged queued values, not new CPU authority.
    // Mutations advance visibility.epoch; renewal advances cpu_epoch;
    // historical target materialization only appends packet ranges.
    pub(in crate::native) fn queued_input_revision(
        &self,
    ) -> Result<Option<(u64, u64, u64, usize)>, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok(visibility.active.as_ref().map(|packet| {
            (
                packet.ticket,
                packet.cpu_epoch,
                visibility.epoch,
                packet.ranges.len(),
            )
        }))
    }

    pub(in crate::native::asynchronous) fn capture_uniforms(
        &mut self,
        ranges: Vec<crate::native::constant_window::Capture>,
        storage: Vec<crate::native::replay::Range>,
        fixed: Vec<crate::native::replay::Range>,
        root_storage: Vec<crate::native::replay::Range>,
    ) -> Result<(Packet, u64, Declarations), Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let mut packet = Packet {
            ticket: 0,
            epoch: visibility.epoch,
            applied_epoch: visibility.epoch,
            cpu_epoch: visibility.cpu_epoch,
            native_input_lifetime: Default::default(),
            ranges: Vec::new(),
            index: index::Index::default(),
            declarations: None,
            missing_storage: Default::default(),
            native_roots: roots::Roots::default(),
            target_checkpoint: None,
        };
        drop(visibility);
        let (mapped, declarations) =
            geometry::prepare(self, &mut packet, ranges, storage, fixed, root_storage)?;
        let mut observation = ::memory::CpuWriteObservation::default();
        let mut read_bytes = 0;
        for geometry::Capture { spans, kinds } in mapped {
            for span in spans? {
                span.cpu_address.ok_or(Error::Argument)?;
                let (mut captured, fresh) = self.capture_tagged_sources(
                    span,
                    &mut observation,
                    "cpu-input-capture",
                    kinds,
                )?;
                read_bytes += fresh;
                if kinds == geometry::UNIFORM {
                    for snapshot in &mut captured {
                        snapshot.cpu_changed.clear();
                    }
                }
                packet.ranges.extend(captured);
            }
        }
        packet.index = index::Index::build(&packet.ranges);
        Ok((packet, read_bytes, declarations))
    }

    pub(in crate::native) fn uniform_read(
        &self,
        address: u64,
        size: usize,
    ) -> Result<Vec<u8>, Error> {
        let mut bytes = self.gpu_read(address, size)?;
        for part in self.captured_input_parts(address, size as u64)? {
            let start = usize::try_from(part.output.start).map_err(|_| Error::Argument)?;
            let end = usize::try_from(part.output.end).map_err(|_| Error::Argument)?;
            bytes[start..end].copy_from_slice(&part.bytes[part.offset..part.offset + end - start]);
        }
        Ok(bytes)
    }

    /// Interval metadata only: even a completely invalidated 9.5 MiB storage
    /// capture takes O(snapshot/cut count), never O(descriptor bytes).
    pub(in crate::native) fn captured_input_parts(
        &self,
        address: u64,
        size: u64,
    ) -> Result<Vec<CapturedInputPart>, Error> {
        self.captured_input_parts_with_coverage(address, size)
            .map(|v| v.0)
    }

    pub(in crate::native) fn captured_input_parts_with_coverage(
        &self,
        address: u64,
        size: u64,
    ) -> Result<(Vec<CapturedInputPart>, bool), Error> {
        let spans = self.gpu_spans(address, size)?;
        self.captured_input_parts_in_spans(&spans, None, None)
    }

    fn captured_input_parts_in_spans(
        &self,
        spans: &[crate::native::virtual_pool::Span],
        owners: Option<&[std::ops::Range<u64>]>,
        mapping: Option<u64>,
    ) -> Result<(Vec<CapturedInputPart>, bool), Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let mut parts = Vec::new();
        let mut covered = false;
        let Some(packet) = &visibility.active else {
            return Ok((parts, covered));
        };
        let mut base = 0u64;
        let mut prepared = (0, 0);
        for span in spans {
            let mut visit = |i: usize| {
                covered |= selection::append_snapshot(
                    &mut parts,
                    &packet.ranges[i],
                    *span,
                    base,
                    owners.unwrap_or_default(),
                );
            };
            let members = mapping.and_then(|mapping| {
                packet
                    .declarations
                    .as_ref()?
                    .members(packet, mapping, *span)
            });
            if let Some(members) = members {
                prepared.0 += 1;
                prepared.1 += members.len() as u64;
                for &index in members {
                    visit(index);
                }
            } else if owners.is_some() {
                // A plan rejects overlapping surviving CPU fragments, so
                // capture order cannot affect its final sorted input.
                packet
                    .index
                    .visit_overlapping(span.serial, span.offset, span.size, &mut visit);
            } else {
                // Raw overlay readers still retain the original capture
                // indices and the pre-invalidation coverage bit.
                for i in packet
                    .index
                    .overlapping(span.serial, span.offset, span.size)
                {
                    visit(i);
                }
            }
            base += span.size;
        }
        drop(visibility);
        declarations::observe_members(prepared.0, prepared.1);
        parts.sort_unstable_by_key(|p| p.output.start);
        Ok((parts, covered))
    }
}

fn input_cut(packet: &Packet) -> NativeInputCut {
    NativeInputCut {
        key: (packet.ticket, packet.cpu_epoch),
        lifetime: Arc::downgrade(&packet.native_input_lifetime),
    }
}
