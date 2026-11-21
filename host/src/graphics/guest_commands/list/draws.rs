//! Bound the ordered capture window, then fan out owned stage packets and
//! replay completed draws at their original native recording positions.
use super::*;

const WINDOW: usize = 32;

#[derive(Default)]
pub(super) struct Draws {
    entries: Vec<Entry>,
    draws: usize,
}

enum Entry {
    Draw {
        draw: render::Captured,
        context: Context,
        stages: [bool; 4],
    },
    Barrier {
        standalone: bool,
    },
}

impl Draws {
    pub(super) fn push(
        &mut self,
        draw: Draw,
        context: &Context,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        output: &mut Output<'_>,
        cursor: &mut Cursor,
    ) -> Result<(), BootFault> {
        native.requirements.contextual();
        native.requirements.modes(owner.modes)?;
        let captured = owner.render.capture(
            draw,
            &context.graphics,
            &context.registers,
            owner.shaders,
            owner.resources,
            owner.device,
            owner.recording_pool,
        );
        match captured {
            Ok(Some(draw)) => {
                let stages = draw.stages.each_ref().map(Option::is_some);
                self.entries.push(Entry::Draw {
                    draw,
                    context: context.clone(),
                    stages,
                });
                self.draws += 1;
            }
            Ok(None) => {}
            Err(error) => {
                // Earlier packet failures retain precedence over a later
                // capture failure, and completed prefixes keep their place.
                self.drain(owner, native, pending, output, cursor)?;
                return Err(error);
            }
        }
        if self.draws >= WINDOW {
            self.drain(owner, native, pending, output, cursor)?;
        }
        Ok(())
    }

    /// A GPU barrier has no guest CPU operand acquisition. Keep its original
    /// position while independent, already captured native products finish.
    pub(super) fn barrier(
        &mut self,
        standalone: bool,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        output: &mut Output<'_>,
        cursor: &mut Cursor,
    ) -> Result<bool, BootFault> {
        if self.entries.is_empty() {
            return Ok(false);
        }
        self.entries.push(Entry::Barrier { standalone });
        if self.entries.len() >= 128 {
            self.drain(owner, native, pending, output, cursor)?;
        }
        Ok(true)
    }

    pub(super) fn drain(
        &mut self,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        output: &mut Output<'_>,
        cursor: &mut Cursor,
    ) -> Result<(), BootFault> {
        if self.entries.is_empty() {
            return Ok(());
        }
        let mut entries = std::mem::take(&mut self.entries);
        self.draws = 0;
        let requests = entries
            .iter_mut()
            .filter_map(|entry| match entry {
                Entry::Draw { draw, .. } => Some(draw),
                Entry::Barrier { .. } => None,
            })
            .flat_map(|draw| draw.stages.iter_mut().filter_map(Option::take))
            .collect();
        let mut completed = owner
            .shaders
            .materialize_packets(
                owner.device,
                owner.resources,
                requests,
                owner.recording_pool,
            )?
            .into_iter();
        for entry in entries.drain(..) {
            if pending.as_ref().is_some_and(|r| r.native_commands() >= 128) {
                native.flush(owner, pending)?;
                output.ready(native, cursor, owner)?;
            }
            match entry {
                Entry::Barrier { standalone } => {
                    if pending.is_none() && standalone {
                        native
                            .programs
                            .push(owner.device.barrier_program().map_err(fault)?);
                    } else {
                        pending
                            .get_or_insert_with(|| owner.device.begin_recording())
                            .barrier();
                    }
                }
                Entry::Draw {
                    draw,
                    context,
                    stages: required,
                } => {
                    let mut stages = [None, None, None, None];
                    for (slot, required) in required.into_iter().enumerate() {
                        if required {
                            stages[slot] =
                                Some(completed.next().expect("one result per admitted stage")?);
                        }
                    }
                    let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
                    let scene = owner.render.record_captured(
                        draw,
                        stages,
                        &context.graphics,
                        &context.registers,
                        owner.modes,
                        owner.resources,
                        owner.device,
                        recording,
                        &mut native.requirements,
                        owner.scene_enabled,
                        owner.samples,
                    )?;
                    native.after_draw(scene, owner, pending)?;
                }
            }
            output.ready(native, cursor, owner)?;
        }
        self.entries = entries;
        Ok(())
    }
}
