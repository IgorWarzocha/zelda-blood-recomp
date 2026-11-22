//! Capture in guest order, admit independent jobs, and record the ready prefix.
mod draw;
use super::*;
use crate::graphics::guest_commands::predicate::Condition;
use draw::{Captured, Conditional};
use std::collections::VecDeque;

const WINDOW: usize = 128;
const ENTRIES: usize = 512;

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
    conditionals: usize,
    conditional_failures: usize,
}

#[derive(Clone, Copy)]
enum Readiness {
    Poll,
    Capacity,
    Cut,
}

enum Entry {
    Draw(Captured),
    Conditional(Conditional),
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
        if let Some(draw) = Captured::capture(site, draw, operands, owner, native)? {
            self.admitted();
            self.entries.push_back(Entry::Draw(draw));
        }
        self.progress(owner, native, pending, output, cursor)
    }

    pub(super) fn conditional(
        &mut self,
        site: &render::DrawTemplate,
        draw: Draw,
        operands: &LaunchOperands<'_>,
        test: Condition,
        reference: bool,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        output: &mut Output<'_>,
        cursor: &mut Cursor,
    ) -> Result<(), BootFault> {
        let body = Conditional::capture(site, draw, operands, test, reference, owner);
        if body.has_draw() {
            self.admitted();
        }
        self.counts.conditionals += 1;
        self.entries.push_back(Entry::Conditional(body));
        self.progress(owner, native, pending, output, cursor)
    }

    fn admitted(&mut self) {
        self.draws += 1;
        self.counts.admitted += 1;
        self.counts.peak_inflight = self.counts.peak_inflight.max(self.draws);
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
            Entry::Draw(draw) => draw.ready(),
            Entry::Conditional(body) => body.ready(),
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
        if matches!(front, Entry::Conditional(_))
            || pending.as_ref().is_some_and(|r| r.native_commands() >= 128)
        {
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
            Entry::Draw(draw) => {
                self.draws -= 1;
                draw.record(owner, native, pending)?;
                self.counts.recorded += 1;
                self.counts.ready_recorded += usize::from(stage_ready);
            }
            Entry::Conditional(body) => {
                self.draws -= usize::from(body.has_draw());
                let (recorded, failed) = body.record(owner, native)?;
                self.counts.recorded += usize::from(recorded);
                self.counts.ready_recorded += usize::from(recorded && stage_ready);
                self.counts.conditional_failures += usize::from(failed);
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
            match entry {
                Entry::Draw(draw) => draw.finish(owner),
                Entry::Conditional(body) => body.finish(owner),
                Entry::Samples { .. } | Entry::Barrier { .. } => {}
            }
        }
        self.draws = 0;
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if self.counts.admitted == 0 && self.counts.conditionals == 0 {
            return;
        }
        let c = &self.counts;
        platform::frame_trace::event(
            "nvn_draw_window",
            format_args!(
                "admitted={} recorded={} ready_recorded={} capacity_waits={} cut_waits={} peak_inflight={} unrecorded={} conditionals={} conditional_failures={}",
                c.admitted,
                c.recorded,
                c.ready_recorded,
                c.capacity_waits,
                c.cut_waits,
                c.peak_inflight,
                c.admitted - c.recorded,
                c.conditionals,
                c.conditional_failures,
            ),
        );
    }
}
