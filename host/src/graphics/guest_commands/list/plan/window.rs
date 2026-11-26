//! Capture in guest order, admit independent stage work, and publish the
//! ordered prefix before parking on its first unresolved receipt.
use super::*;
use crate::graphics::guest_commands::predicate::Condition;
use crate::graphics::guest_shaders::StagePackets;
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Window {
    pub native: Native,
    pub pending: Option<nvn::Recording>,
    retention: Option<Cursor>,
    entries: VecDeque<Entry>,
    launches: usize,
    admitted: usize,
    recorded: usize,
    compute: usize,
    waits: usize,
    capacity_waits: usize,
    operation_seals: usize,
    peak_launches: usize,
    peak_entries: usize,
}

enum Entry {
    Draw(render::DrawInvocation),
    Conditional {
        test: Condition,
        reference: bool,
        draw: Result<Option<render::DrawInvocation>, BootFault>,
    },
    Dispatch(compute::CapturedDispatch),
    Samples(nvn::Samples, Option<nvn::PhysicalSlice>),
    Barrier(nvn::Barrier, bool),
}

impl Entry {
    fn launch(&self) -> bool {
        match self {
            Self::Draw(_) | Self::Dispatch(_) => true,
            Self::Conditional { draw, .. } => matches!(draw, Ok(Some(_))),
            _ => false,
        }
    }

    fn packets(&mut self) -> Option<&mut StagePackets> {
        match self {
            Self::Draw(draw)
            | Self::Conditional {
                draw: Ok(Some(draw)),
                ..
            } => Some(&mut draw.packets),
            Self::Dispatch(dispatch) => Some(&mut dispatch.packets),
            _ => None,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Draw(_) => "draw-stage-packets",
            Self::Conditional { .. } => "conditional-stage-packets",
            Self::Dispatch(_) => "dispatch-stage-packet",
            _ => "native",
        }
    }
}

impl Window {
    pub(super) fn new(retain: bool) -> Self {
        let mut window = Self {
            retention: retain.then(Cursor::default),
            ..Default::default()
        };
        if !retain {
            // These proofs are used only to requalify cached list variants;
            // Programs retain the actual per-operation resource owners.
            window.native.requirements.stream();
        }
        window
    }

    pub(super) fn include_child(&mut self, child: &Native) -> Result<(), BootFault> {
        if let Some(cursor) = self.retention.as_mut() {
            self.native.append(child)?;
            cursor.advance(&self.native);
        } else {
            // A streamed child already transferred its native operations to
            // the reservation. Keep its structural result, not another list.
            self.native.engine = child.engine.or(self.native.engine);
            self.native.unstable |= child.unstable;
            self.native.requirements.include(&child.requirements)?;
        }
        Ok(())
    }

    fn push(&mut self, entry: Entry) {
        self.launches += usize::from(entry.launch());
        self.admitted += usize::from(entry.launch());
        self.compute += usize::from(matches!(entry, Entry::Dispatch(_)));
        self.entries.push_back(entry);
        self.peak_launches = self.peak_launches.max(self.launches);
        self.peak_entries = self.peak_entries.max(self.entries.len());
    }

    pub(super) async fn capture_draw(
        &mut self,
        site: &Arc<render::DrawTemplate>,
        draw: Draw,
        operands: &LaunchOperands<'_>,
        condition: Option<Condition>,
        reference: bool,
        runtime: &mut Realization<'_>,
    ) -> Result<(), BootFault> {
        let entry = if let Some(test) = condition {
            Some(Entry::Conditional {
                test,
                reference,
                draw: site.capture_invocation(draw, operands, runtime).await,
            })
        } else {
            self.native.requirements.contextual();
            self.native.requirements.modes(runtime.modes)?;
            site.capture_invocation(draw, operands, runtime)
                .await?
                .map(Entry::Draw)
        };
        if let Some(entry) = entry {
            self.push(entry);
        }
        Ok(())
    }

    pub(super) async fn capture_dispatch(
        &mut self,
        site: &compute::Template,
        dispatch: Dispatch,
        operands: &LaunchOperands<'_>,
        runtime: &mut Realization<'_>,
    ) -> Result<(), BootFault> {
        self.native.requirements.contextual();
        let dispatch = site.capture(dispatch, operands, runtime).await?;
        self.push(Entry::Dispatch(dispatch));
        Ok(())
    }

    pub(super) fn samples(
        &mut self,
        samples: nvn::Samples,
        destination: Option<nvn::PhysicalSlice>,
    ) {
        self.native.requirements.contextual();
        self.push(Entry::Samples(samples, destination));
    }

    pub(super) fn barrier(&mut self, barrier: nvn::Barrier, standalone: bool) {
        self.push(Entry::Barrier(barrier, standalone));
    }

    pub(super) fn seal(&mut self, runtime: &mut Realization<'_>) -> Result<(), BootFault> {
        runtime.run(|owner| self.native.flush(owner, &mut self.pending))
    }

    pub(super) fn publish(&mut self, output: &mut Output<'_>) -> Result<(), BootFault> {
        if let Some(cursor) = &mut self.retention {
            output.lend_prefix(&self.native, cursor)
        } else {
            output.move_prefix(&mut self.native)
        }
    }

    pub(super) async fn advance(
        &mut self,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
        drain: bool,
    ) -> Result<(), BootFault> {
        let capacity = nvn::CommandCapacity::current();
        loop {
            if self
                .pending
                .as_ref()
                .is_some_and(|r| r.native_commands() >= capacity.source_operations)
            {
                self.operation_seals += 1;
                self.seal(runtime)?;
            }
            let full = self.launches >= capacity.launch_window
                || self.entries.len() >= capacity.entry_window;
            let Some(head) = self.entries.front_mut() else {
                break;
            };
            if runtime.preempt() {
                yield_owner().await;
            }
            if head.packets().is_some_and(|packets| !packets.ready()) {
                if !drain && !full {
                    break;
                }
                // Do not hold an earlier partial recording, even below the
                // normal seal size, behind a different producer's receipt.
                let kind = head.kind();
                let prefix_ops = self
                    .pending
                    .as_ref()
                    .map_or(0, nvn::Recording::native_commands);
                self.native.flush_ready(runtime.device, &mut self.pending)?;
                self.publish(output)?;
                self.waits += 1;
                self.capacity_waits += usize::from(!drain);
                let _wait = platform::frame_trace::Span::begin(
                    "nvn_realization_wait",
                    format_args!(
                        "queue_identity={} reservation={} reason={kind} cut={drain} prefix_ops={prefix_ops} pending_entries={}",
                        runtime.queue,
                        runtime.reservation,
                        self.entries.len()
                    ),
                );
                self.entries
                    .front_mut()
                    .unwrap()
                    .packets()
                    .expect("pending stage packets")
                    .wait_ready(runtime.recording_pool, runtime.wait_reservation())
                    .await;
            }
            if matches!(self.entries.front(), Some(Entry::Conditional { .. })) {
                self.seal(runtime)?;
            }
            self.publish(output)?;
            let head = self.entries.pop_front().unwrap();
            self.launches -= usize::from(head.launch());
            runtime.run(|owner| self.record(head, owner))?;
        }
        self.publish(output)
    }

    fn record(&mut self, entry: Entry, owner: &mut Realize<'_>) -> Result<(), BootFault> {
        let recording = &mut self.pending;
        let native = &mut self.native;
        match entry {
            Entry::Draw(draw) => {
                draw.record(owner, native, recording)?;
                self.recorded += 1;
            }
            Entry::Conditional {
                test,
                reference,
                draw,
            } => {
                let recorded =
                    native.conditional(test, reference, owner, |native, owner, pending| {
                        let draw = draw?;
                        native.requirements.contextual();
                        native.requirements.modes(owner.modes)?;
                        if let Some(draw) = draw {
                            draw.record(owner, native, pending)?;
                            Ok(true)
                        } else {
                            Ok(false)
                        }
                    })?;
                self.recorded += usize::from(recorded);
            }
            Entry::Dispatch(compute::CapturedDispatch {
                dispatch,
                packets,
                plan,
                argument_probe,
            }) => {
                // Only StagePacket preparation moved ahead. Binding the live
                // indirect slice, driver words and dispatch stay at this cut.
                let [Some(packet), None, None, None] =
                    packets.results(owner.shaders, owner.device)?
                else {
                    unreachable!("one stage packet per captured dispatch");
                };
                let marker = dispatch.record_prepared(
                    &plan,
                    packet,
                    owner.shaders,
                    owner.device,
                    recording.get_or_insert_with(|| owner.device.begin_recording()),
                    &mut native.requirements,
                    owner.scene_enabled,
                    argument_probe.as_ref(),
                )?;
                if let Some(marker) = marker {
                    native.flush(owner, recording)?;
                    native.point(native.programs.len(), &Point::Scene(marker));
                }
                self.recorded += 1;
            }
            Entry::Samples(samples, destination) => {
                let recording = recording.get_or_insert_with(|| owner.device.begin_recording());
                owner
                    .device
                    .record(recording, |r| match &destination {
                        Some(destination) => samples.report(r, destination),
                        None => samples.reset(r),
                    })
                    .map_err(fault)?;
            }
            Entry::Barrier(barrier, standalone) => {
                if recording.is_none() && standalone {
                    native.programs.push(
                        owner
                            .device
                            .barrier_program_scoped(barrier)
                            .map_err(fault)?,
                    );
                } else {
                    recording
                        .get_or_insert_with(|| owner.device.begin_recording())
                        .barrier_scoped(barrier);
                }
            }
        }
        Ok(())
    }

    pub(super) async fn finish_unrecorded(&mut self, runtime: &mut Realization<'_>) {
        while let Some(mut entry) = self.entries.pop_front() {
            if runtime.preempt() {
                yield_owner().await;
            }
            if let Some(packets) = entry.packets() {
                packets
                    .wait_ready(runtime.recording_pool, runtime.wait_reservation())
                    .await;
            }
            let packets = match entry {
                Entry::Draw(draw)
                | Entry::Conditional {
                    draw: Ok(Some(draw)),
                    ..
                } => draw.packets,
                Entry::Dispatch(dispatch) => dispatch.packets,
                _ => continue,
            };
            runtime.run(|owner| {
                let _ = packets.finish(owner.shaders, owner.device);
            });
        }
    }

    pub(super) fn report(&self, queue: u32) {
        if self.admitted != 0 {
            platform::frame_trace::event(
                "nvn_command_window",
                format_args!(
                    "queue_identity={queue} admitted={} compute={} recorded={} waits={} capacity_waits={} operation_seals={} peak_launches={} peak_entries={} peak_entry_slot_bytes={}",
                    self.admitted,
                    self.compute,
                    self.recorded,
                    self.waits,
                    self.capacity_waits,
                    self.operation_seals,
                    self.peak_launches,
                    self.peak_entries,
                    self.entries.capacity() * std::mem::size_of::<Entry>(),
                ),
            );
        }
    }
}
