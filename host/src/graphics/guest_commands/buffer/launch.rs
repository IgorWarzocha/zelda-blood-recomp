//! Independent launch capture uses only the original recorder and SDK operands.
use super::{BootFault, Buffer, Call, Launch, Part, Recorder, fault};
use crate::graphics::guest_commands::{clear::Clear, compute::Dispatch, draw_args::Draw};
use std::sync::Arc;

pub(super) enum Kind {
    Clear,
    Dispatch,
    Draw,
}

/// Decode before charging, then preserve the existing no-effect refill retry.
/// A successful result counts an appended launch, never an attempted callback.
pub(super) fn record(
    buffer: &mut Buffer,
    call: &mut Call<'_>,
    name: &str,
) -> Result<Option<Kind>, BootFault> {
    let (operation, bytes, kind) = if let Some(clear) = Clear::decode(call, name)? {
        (Launch::Clear(clear), 32, Kind::Clear)
    } else if let Some(dispatch) = Dispatch::decode(call, name)? {
        (Launch::Dispatch(dispatch), 16, Kind::Dispatch)
    } else if let Some(draw) = Draw::decode(call, name)? {
        (Launch::Draw(draw), 32, Kind::Draw)
    } else {
        return Err(fault(("unsupported NVN recorder launch", name)));
    };
    if !buffer.can_charge(bytes) {
        buffer.refill_command(call, bytes)?;
        return Ok(None);
    }
    buffer.charge(bytes)?;
    buffer.launch(operation)?;
    Ok(Some(kind))
}

impl Recorder {
    /// These are the original checks before ClearColor consumes its CPU words.
    /// A closed recording still reaches the operand read before command charge.
    pub(in crate::graphics) fn clear_color_operand(
        &mut self,
        cpu: &cpu::Cpu,
    ) -> Result<u64, BootFault> {
        self.buffer(cpu.x[0])?;
        Clear::color_slot(cpu.x[1])?;
        Ok(cpu.x[2])
    }
}

impl Buffer {
    pub(super) fn launch(&mut self, operation: Launch) -> Result<(), BootFault> {
        self.seal_chunk()?;
        self.settle_scalars();
        self.list()?;
        let site = if matches!(operation, Launch::Draw(_)) {
            let ordinal = self.next_draw_site;
            if ordinal == self.draw_sites.len() {
                self.draw_sites
                    .push(Arc::new(super::super::render::DrawTemplate::default()));
            }
            self.next_draw_site += 1;
            Some(self.draw_sites[ordinal].clone())
        } else {
            None
        };
        let compute_site = if matches!(operation, Launch::Dispatch(_)) {
            let ordinal = self.next_compute_site;
            if ordinal == self.compute_sites.len() {
                self.compute_sites
                    .push(Arc::new(super::super::compute::Template::default()));
            }
            self.next_compute_site += 1;
            Some(self.compute_sites[ordinal].clone())
        } else {
            None
        };
        let draft = self.list()?;
        draft.has_draw |= site.is_some();
        draft.parts.push(Part::Launch {
            operation,
            prefix: draft.context.clone(),
            site,
            compute_site,
        });
        Ok(())
    }
}
