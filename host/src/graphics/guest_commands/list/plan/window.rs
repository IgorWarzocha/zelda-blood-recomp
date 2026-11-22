//! Ordered operand capture followed by jobs that own their complete invocation.
use super::*;

const WINDOW: usize = 32;

#[derive(Default)]
pub(super) struct Window {
    entries: Vec<Entry>,
    draws: usize,
}

enum Entry {
    Draw {
        invocation: render::DrawInvocation,
        stages: [bool; 4],
    },
    Samples {
        samples: nvn::Samples,
        destination: Option<nvn::PhysicalSlice>,
    },
    Barrier {
        barrier: nvn::Barrier,
        standalone: bool,
    },
}

impl Window {
    pub(super) fn capture(
        &mut self,
        site: &render::DrawTemplate,
        draw: Draw,
        operands: &LaunchOperands<'_>,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        output: &mut Output<'_>,
        cursor: &mut Cursor,
    ) -> Result<(), BootFault> {
        native.requirements.contextual();
        native.requirements.modes(owner.modes)?;
        if let Some(invocation) = owner.render.capture_template(
            site,
            draw,
            operands,
            owner.shaders,
            owner.resources,
            owner.device,
            owner.recording_pool,
        )? {
            let stages = invocation.stages.each_ref().map(Option::is_some);
            self.entries.push(Entry::Draw { invocation, stages });
            self.draws += 1;
        }
        if self.draws >= WINDOW {
            self.drain(owner, native, pending, output, cursor)?;
        }
        Ok(())
    }

    pub(super) fn samples(
        &mut self,
        destination: Option<&nvn::PhysicalSlice>,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        output: &mut Output<'_>,
        cursor: &mut Cursor,
    ) -> Result<(), BootFault> {
        let Some(samples) = owner.samples else {
            // An earlier draw's packet/recording failure wins over this missing
            // capability, just as it did before the sample operation was typed.
            self.drain(owner, native, pending, output, cursor)?;
            return Err(fault("NVN samples passed needs precise occlusion queries"));
        };
        native.requirements.contextual();
        self.entries.push(Entry::Samples {
            samples: samples.clone(),
            destination: destination.cloned(),
        });
        if self.entries.len() >= 128 {
            self.drain(owner, native, pending, output, cursor)?;
        }
        Ok(())
    }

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
        let stages = entries
            .iter_mut()
            .filter_map(|entry| match entry {
                Entry::Draw { invocation, .. } => Some(invocation),
                Entry::Barrier { .. } | Entry::Samples { .. } => None,
            })
            .flat_map(|invocation| invocation.stages.iter_mut().filter_map(Option::take))
            .collect();
        let mut completed = owner
            .shaders
            .materialize_invocations(owner.device, owner.resources, stages, owner.recording_pool)?
            .into_iter();
        for entry in entries.drain(..) {
            if pending.as_ref().is_some_and(|r| r.native_commands() >= 128) {
                native.flush(owner, pending)?;
                output.ready(native, cursor, owner)?;
            }
            match entry {
                Entry::Samples {
                    samples,
                    destination,
                } => {
                    // Append the original reset/report between its draws. The
                    // exact destination write remains in this native operation;
                    // physical encoding resolves it before an actual observer.
                    // Recording this operation never grants CPU byte authority.
                    let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
                    owner
                        .device
                        .record(recording, |record| match &destination {
                            Some(destination) => samples.report(record, destination),
                            None => samples.reset(record),
                        })
                        .map_err(fault)?;
                }
                Entry::Barrier {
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
                Entry::Draw {
                    invocation,
                    stages: required,
                } => {
                    let mut stages = [None, None, None, None];
                    for (slot, required) in required.into_iter().enumerate() {
                        if required {
                            stages[slot] = Some(
                                completed
                                    .next()
                                    .expect("one result per admitted stage invocation")?,
                            );
                        }
                    }
                    let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
                    let scene = owner.render.record_invocation(
                        invocation,
                        stages,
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
