//! Static shape is retained by the exact input group. Every recorder still
//! admits its original live mapping incarnations and ordered logical effects.
use super::super::{Origin, PhysicalUse};
use crate::hazards::{Scope, Use, Uses};
use crate::{BufferAccess, Error, Recorder, context::Context, map::Mapping};
use ash::vk::{AccessFlags2 as A, PipelineStageFlags2 as P};
use std::{collections::HashSet, sync::Arc};

pub(crate) struct Plan {
    context: Arc<Context>,
    mappings: Box<[Arc<Mapping>]>,
    uploads: Box<[Arc<crate::program::shader_data::Receipt>]>,
    logical: Box<[BufferAccess]>,
    pub uses: Box<[Use]>,
    pub operands: usize,
    pub shader_writes: bool,
}

impl Plan {
    pub(super) fn new(rows: &[PhysicalUse]) -> Option<Self> {
        let context = rows.first()?.range.span.buffer.ctx.clone();
        let mut mappings = Vec::new();
        let mut uploads = Vec::new();
        let mut seen_maps = HashSet::new();
        let mut seen_uploads = HashSet::new();
        let mut logical = crate::footprint::Footprint::default();
        let mut uses = Uses::default();
        let mut operands = 0;
        let mut shader_writes = false;
        for input in rows {
            let slice = &input.range;
            // Invalid static inputs retain the original row-by-row path so a
            // later static fault cannot overtake an earlier stale mapping.
            if !Arc::ptr_eq(&context, &slice.span.buffer.ctx) || input.write && !slice.writable {
                return None;
            }
            if let Origin::Prepared(upload) = &slice.origin
                && seen_uploads.insert(Arc::as_ptr(upload) as usize)
            {
                uploads.push(upload.clone());
            }
            if let [first, ..] = slice.origin.mappings() {
                for mapping in slice.origin.mappings() {
                    if seen_maps.insert(Arc::as_ptr(mapping) as usize) {
                        mappings.push(mapping.clone());
                    }
                }
                let start = first.guest_at(slice.span.offset)?;
                let end = start.checked_add(slice.size())?;
                logical.use_operand(start, end, true, input.write, false, None);
            }
            if !(slice.is_private_data() && !slice.writable && !input.write) {
                operands += 1;
                shader_writes |= input.write;
                uses.add(
                    &slice.span,
                    Scope::new(
                        P::ALL_COMMANDS,
                        A::SHADER_READ
                            | A::UNIFORM_READ
                            | if input.write {
                                A::SHADER_WRITE
                            } else {
                                A::empty()
                            },
                        input.write,
                    ),
                );
            }
        }
        Some(Self {
            context,
            mappings: mappings.into_boxed_slice(),
            uploads: uploads.into_boxed_slice(),
            logical: logical.seal().0.into_boxed_slice(),
            uses: uses.finish().into_boxed_slice(),
            operands,
            shader_writes,
        })
    }

    pub(crate) fn admit(&self, recorder: &mut Recorder<'_>) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.context, recorder.ctx) {
            return Err(Error::WrongDevice);
        }
        for upload in &self.uploads {
            recorder.admit_upload(upload);
        }
        for mapping in &self.mappings {
            recorder.admit_mapping(mapping)?;
        }
        for access in &self.logical {
            let end = access.address + access.size;
            if let Some(journal) = &mut recorder.detached {
                journal
                    .uses
                    .push((access.address, end, access.read, access.write, false, None));
            } else {
                recorder.footprint.use_operand(
                    access.address,
                    end,
                    access.read,
                    access.write,
                    false,
                    None,
                );
            }
        }
        Ok(())
    }

    pub(super) fn reserved_bytes(rows: &[PhysicalUse]) -> usize {
        std::mem::size_of::<Self>()
            + rows.len()
                * (2 * std::mem::size_of::<BufferAccess>()
                    + 2 * std::mem::size_of::<Use>()
                    + std::mem::size_of::<Arc<crate::program::shader_data::Receipt>>())
            + rows
                .iter()
                .map(|row| row.range.origin.mappings().len() * std::mem::size_of::<Arc<Mapping>>())
                .sum::<usize>()
    }
}
