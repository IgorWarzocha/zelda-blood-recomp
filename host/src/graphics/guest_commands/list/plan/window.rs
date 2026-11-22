//! Capture in guest order, admit independent jobs, and record the ready prefix.
use super::*;
use std::collections::VecDeque;

const WINDOW: usize = 32;
const ENTRIES: usize = 128;

#[derive(Default)]
pub(super) struct Window {
    entries: VecDeque<Entry>,
    draws: usize,
    counts: Counts,
}

#[derive(Default)]
struct Counts {
    admitted: usize,
    recorded: usize,
    ready_recorded: usize,
    capacity_waits: usize,
    cut_waits: usize,
    peak_inflight: usize,
}

#[derive(Clone, Copy)]
enum Readiness {
    Poll,
    Capacity,
    Cut,
}

enum Entry {
    Draw {
        invocation: render::DrawInvocation,
        stages: [bool; 4],
        packets: guest_shaders::StagePackets,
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
        if let Some(mut invocation) = owner.render.capture_template(
            site,
            draw,
            operands,
            owner.shaders,
            owner.resources,
            owner.device,
            owner.recording_pool,
        )? {
            let stages = invocation.stages.each_ref().map(Option::is_some);
            let inputs = invocation
                .stages
                .iter_mut()
                .filter_map(Option::take)
                .collect();
            let packets = owner.shaders.stream_invocations(
                owner.device,
                owner.resources,
                inputs,
                owner.recording_pool,
            )?;
            self.entries.push_back(Entry::Draw {
                invocation,
                stages,
                packets,
            });
            self.draws += 1;
            self.counts.admitted += 1;
            self.counts.peak_inflight = self.counts.peak_inflight.max(self.draws);
        }
        self.progress(owner, native, pending, output, cursor)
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
            self.drain(owner, native, pending, output, cursor)?;
            return Err(fault("NVN samples passed needs precise occlusion queries"));
        };
        native.requirements.contextual();
        self.entries.push_back(Entry::Samples {
            samples: samples.clone(),
            destination: destination.cloned(),
        });
        self.progress(owner, native, pending, output, cursor)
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
        self.entries.push_back(Entry::Barrier {
            barrier,
            standalone,
        });
        self.progress(owner, native, pending, output, cursor)?;
        Ok(true)
    }

    fn progress(
        &mut self,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        output: &mut Output<'_>,
        cursor: &mut Cursor,
    ) -> Result<(), BootFault> {
        let result = (|| {
            while self.step(Readiness::Poll, owner, native, pending, output, cursor)? {}
            // Capacity bounds retained inputs, not the permission to start jobs.
            // Wait only until capacity is available, then resume ordered capture.
            while self.draws >= WINDOW || self.entries.len() >= ENTRIES {
                if !self.step(Readiness::Capacity, owner, native, pending, output, cursor)? {
                    break;
                }
            }
            while self.step(Readiness::Poll, owner, native, pending, output, cursor)? {}
            Ok(())
        })();
        self.finish_failed(result, owner)
    }

    pub(super) fn drain(
        &mut self,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        output: &mut Output<'_>,
        cursor: &mut Cursor,
    ) -> Result<(), BootFault> {
        let result = (|| {
            // A semantic cut must observe every earlier invocation. Later jobs
            // can still finish while this consumer records each original draw.
            while self.step(Readiness::Cut, owner, native, pending, output, cursor)? {}
            Ok(())
        })();
        self.finish_failed(result, owner)
    }

    fn step(
        &mut self,
        readiness: Readiness,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        output: &mut Output<'_>,
        cursor: &mut Cursor,
    ) -> Result<bool, BootFault> {
        let Some(front) = self.entries.front_mut() else {
            return Ok(false);
        };
        let stage_ready = match front {
            Entry::Draw { packets, .. } => packets.ready(),
            Entry::Samples { .. } | Entry::Barrier { .. } => true,
        };
        if !stage_ready {
            match readiness {
                Readiness::Poll => return Ok(false),
                Readiness::Capacity => self.counts.capacity_waits += 1,
                Readiness::Cut => self.counts.cut_waits += 1,
            }
        }
        // Keep a failing pre-entry seal attached to the queued receipt so the
        // failure cleanup still finishes every accepted material owner.
        if pending.as_ref().is_some_and(|r| r.native_commands() >= 128) {
            native.flush(owner, pending)?;
            output.ready(native, cursor, owner)?;
        }
        match self.entries.pop_front().unwrap() {
            Entry::Samples {
                samples,
                destination,
            } => {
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
                mut packets,
            } => {
                self.draws -= 1;
                let result = (|| {
                    let mut stages = [None, None, None, None];
                    for (slot, required) in required.into_iter().enumerate() {
                        if required {
                            stages[slot] = Some(
                                packets
                                    .next(owner.shaders, owner.device)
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
                    native.after_draw(scene, owner, pending)
                })();
                // A draw owns all its stage receipts. Finish accounting even
                // when its first stage or subsequent recording reports a fault.
                let finished = packets.finish(owner.shaders, owner.device);
                result.and(finished)?;
                self.counts.recorded += 1;
                self.counts.ready_recorded += usize::from(stage_ready);
            }
        }
        output.ready(native, cursor, owner)?;
        Ok(true)
    }

    fn finish_failed(
        &mut self,
        result: Result<(), BootFault>,
        owner: &mut Realize<'_>,
    ) -> Result<(), BootFault> {
        if result.is_err() {
            self.finish_unrecorded(owner);
        }
        result
    }

    pub(super) fn finish_unrecorded(&mut self, owner: &mut Realize<'_>) {
        // No later draw escapes the original failure. Its admitted jobs still
        // finish under their own inputs before this reservation closes.
        for entry in self.entries.drain(..) {
            if let Entry::Draw { mut packets, .. } = entry {
                let _ = packets.finish(owner.shaders, owner.device);
            }
        }
        self.draws = 0;
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if self.counts.admitted == 0 {
            return;
        }
        let c = &self.counts;
        platform::frame_trace::event(
            "nvn_draw_window",
            format_args!(
                "admitted={} recorded={} ready_recorded={} capacity_waits={} cut_waits={} peak_inflight={} unrecorded={}",
                c.admitted,
                c.recorded,
                c.ready_recorded,
                c.capacity_waits,
                c.cut_waits,
                c.peak_inflight,
                c.admitted - c.recorded,
            ),
        );
    }
}
