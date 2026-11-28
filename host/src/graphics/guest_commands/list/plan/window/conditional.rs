//! Keep setter markers in the original recording until a real prefix seal.
use super::*;
use crate::graphics::{guest_memory::IssuePlan, native_backend::Preparation};

impl Window {
    pub(super) fn flush_pending_with(&mut self, owner: &Realize<'_>) -> Result<(), BootFault> {
        self.finish_pending(owner.device, |native, pending, inherited_gates| {
            if inherited_gates {
                native.flush_conditional(owner, pending)
            } else {
                native.flush(owner, pending).map(|()| None)
            }
        })
    }

    pub(super) fn flush_pending_ready(&mut self, device: &Preparation) -> Result<(), BootFault> {
        self.finish_pending(device, |native, pending, _| {
            native.flush_ready(device, pending).map(|()| None)
        })
    }

    fn finish_pending(
        &mut self,
        device: &Preparation,
        finish: impl FnOnce(
            &mut Native,
            &mut Option<nvn::Recording>,
            bool,
        ) -> Result<Option<IssuePlan>, BootFault>,
    ) -> Result<(), BootFault> {
        self.pending_has_unconditional = false;
        if let Some(recording) = &mut self.pending {
            recording.join_predicate_pieces().map_err(fault)?;
        }
        let at = self.native.span.programs.len();
        let gates = std::mem::take(&mut self.pending_gates);
        let setters = std::mem::take(&mut self.pending_setters);
        let input_plan = if setters.is_empty() {
            finish(&mut self.native, &mut self.pending, !gates.is_empty())?
        } else {
            self.native
                .flush_predicate_template(device, &mut self.pending)?;
            None
        };
        if self.native.span.programs.len() == at {
            for (_, test) in setters {
                self.native.point(at, &Point::SetRenderCondition(test));
            }
        } else if !gates.is_empty() || !setters.is_empty() {
            self.native.requirements.contextual();
            self.native.point(
                at,
                &Point::ConditionalBatch {
                    gates: gates.into(),
                    setters: setters.into(),
                    input_plan,
                },
            );
        }
        Ok(())
    }
}
