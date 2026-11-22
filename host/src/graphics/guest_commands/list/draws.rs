//! Plan immutable sources across a bounded draw window, acquire resource inputs
//! in guest order, then return native products to their original positions.
use super::*;

const WINDOW: usize = 32;

#[derive(Default)]
pub(super) struct Draws {
    entries: Vec<Entry>,
    draws: usize,
}

enum Entry {
    Draw {
        draw: Draw,
        context: Context,
    },
    Barrier {
        barrier: nvn::Barrier,
        standalone: bool,
    },
}

enum Captured {
    Draw {
        draw: render::Captured,
        context: Context,
        stages: [bool; 4],
    },
    Barrier {
        barrier: nvn::Barrier,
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
        if !draw.empty() && context.graphics.render_enable != Some(false) {
            self.entries.push(Entry::Draw {
                draw,
                context: context.clone(),
            });
            self.draws += 1;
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
        barrier: nvn::Barrier,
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
        self.entries.push(Entry::Barrier {
            barrier,
            standalone,
        });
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
        let mut planning = Vec::new();
        for entry in &entries {
            if let Entry::Draw { draw, context } = entry {
                planning.extend(render::planning_requests(
                    *draw,
                    &context.graphics,
                    &context.registers,
                    owner.shaders,
                ));
            }
        }
        let mut plans = owner.shaders.plan_sources(planning, owner.recording_pool)?;
        let mut captured = Vec::with_capacity(entries.len());
        let mut failure = None;
        for entry in entries.drain(..) {
            match entry {
                Entry::Barrier {
                    barrier,
                    standalone,
                } => captured.push(Captured::Barrier {
                    barrier,
                    standalone,
                }),
                Entry::Draw { draw, context } => match owner.render.capture(
                    draw,
                    &context.graphics,
                    &context.registers,
                    owner.shaders,
                    owner.resources,
                    owner.device,
                    owner.recording_pool,
                    Some(&mut plans),
                ) {
                    Ok(Some(draw)) => {
                        let stages = draw.stages.each_ref().map(Option::is_some);
                        captured.push(Captured::Draw {
                            draw,
                            context,
                            stages,
                        });
                    }
                    Ok(None) => {}
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                },
            }
        }
        drop(plans);
        // Earlier packet failures retain precedence over a later capture
        // failure. Only this already captured prefix can be published.
        let requests = captured
            .iter_mut()
            .filter_map(|entry| match entry {
                Captured::Draw { draw, .. } => Some(draw),
                Captured::Barrier { .. } => None,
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
        for entry in captured {
            if pending.as_ref().is_some_and(|r| r.native_commands() >= 128) {
                native.flush(owner, pending)?;
                output.ready(native, cursor, owner)?;
            }
            match entry {
                Captured::Barrier {
                    barrier,
                    standalone,
                } => {
                    if pending.is_none() && standalone {
                        native.programs.push(
                            owner
                                .device
                                .barrier_program_scoped(barrier)
                                .map_err(fault)?,
                        );
                    } else {
                        pending
                            .get_or_insert_with(|| owner.device.begin_recording())
                            .barrier_scoped(barrier);
                    }
                }
                Captured::Draw {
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
        failure.map_or(Ok(()), Err)
    }
}
