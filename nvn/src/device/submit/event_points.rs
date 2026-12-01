//! A signal command owns an actual timeline value even when unrelated ready
//! commands follow in the same vkQueueSubmit2 call. The final receipt alone
//! retires all Programs and allocation/query owners.
use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::device) struct Cuts {
    rows: Vec<Cut>,
    shaders: usize,
    trailing_aux: usize,
}

enum Kind {
    Event(u64),
    Host(Arc<crate::host_observation::Point>),
}

struct Cut {
    kind: Kind,
    after: usize,
    shaders: usize,
}

impl Cuts {
    pub(in crate::device) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn begin_program(&mut self, shaders: bool) {
        self.shaders += usize::from(shaders);
    }

    pub(super) fn set_trailing_aux(&mut self, commands: usize) {
        self.trailing_aux = commands;
    }

    pub(super) fn record_event(&mut self, address: u64, after: usize) {
        self.rows.push(Cut {
            kind: Kind::Event(address),
            after,
            shaders: self.shaders,
        });
    }

    pub(super) fn record_host(&mut self, point: Arc<crate::host_observation::Point>, after: usize) {
        self.rows.push(Cut {
            kind: Kind::Host(point),
            after,
            shaders: self.shaders,
        });
    }

    pub(in crate::device) fn offset(&mut self, commands: usize) {
        for row in &mut self.rows {
            row.after += commands;
        }
    }

    pub(in crate::device) fn shift_through(
        &mut self,
        cursor: &mut usize,
        before: usize,
        inserted: usize,
    ) {
        while let Some(row) = self.rows.get_mut(*cursor).filter(|row| row.after <= before) {
            row.after += inserted;
            *cursor += 1;
        }
    }

    pub(super) fn tail_shaders(&self, shaders: bool) -> bool {
        shaders
            && self
                .rows
                .iter()
                .rev()
                .find(|row| matches!(&row.kind, Kind::Event(_)))
                .is_none_or(|last| last.shaders < self.shaders || self.shaders == 0)
    }

    pub(super) fn prepare<'a, 'b>(
        self,
        device: &mut Device,
        buffers: &mut Cow<'a, [vk::CommandBufferSubmitInfo<'b>]>,
    ) -> Result<Prepared, Error> {
        let mut result = Prepared {
            points: Vec::new(),
            insertions: Vec::new(),
            trailing_aux: self.trailing_aux,
        };
        if self.rows.is_empty() {
            return Ok(result);
        }
        let mut at = 0;
        let mut shaders = 0;
        let mut commands = Vec::new();
        for (index, cut) in self.rows.into_iter().enumerate() {
            if cut.after <= at || cut.after > buffers.len() {
                return Err(Error::Invalid("event signal command position"));
            }
            at = cut.after;
            // The fault bank is cumulative. Lend the preceding immutable
            // snapshot when no additional guest shader ran before this signal.
            let is_event = matches!(&cut.kind, Kind::Event(_));
            let snapshot = if is_event && cut.shaders > shaders {
                let snapshot = device
                    .faults
                    .prepare(&device.preparation.0.fault, Vec::new())?;
                commands.push(
                    vk::CommandBufferSubmitInfo::default().command_buffer(snapshot.command()),
                );
                result.insertions.push(at);
                Some(snapshot)
            } else {
                None
            };
            if is_event {
                shaders = cut.shaders;
            }
            result.points.push(Point {
                kind: cut.kind,
                after: at + commands.len(),
                value: device.submitted + index as u64 + 1,
                snapshot,
            });
        }
        if !commands.is_empty() {
            // Host points are already recorded in the original sequence.
            // Only a newly inserted guest-event snapshot changes the chain.
            let mut output = Vec::with_capacity(buffers.len() + commands.len());
            let mut at = 0;
            for (&after, command) in result.insertions.iter().zip(commands) {
                output.extend_from_slice(&buffers[at..after]);
                output.push(command);
                at = after;
            }
            output.extend_from_slice(&buffers[at..]);
            *buffers = Cow::Owned(output);
        }
        Ok(result)
    }
}

#[derive(Default)]
pub(super) struct Prepared {
    points: Vec<Point>,
    insertions: Vec<usize>,
    trailing_aux: usize,
}

struct Point {
    kind: Kind,
    after: usize,
    value: u64,
    snapshot: Option<crate::fault::Prepared>,
}

impl Prepared {
    pub(super) fn adjust_waits<'a, 'b>(
        &self,
        waits: &'a [(usize, vk::SemaphoreSubmitInfo<'b>)],
    ) -> Cow<'a, [(usize, vk::SemaphoreSubmitInfo<'b>)]> {
        if self.insertions.is_empty() {
            return Cow::Borrowed(waits);
        }
        Cow::Owned(
            waits
                .iter()
                .map(|&(at, wait)| {
                    (
                        at + self.insertions.partition_point(|&inserted| inserted <= at),
                        wait,
                    )
                })
                .collect(),
        )
    }

    pub(super) fn finish_positions(
        &mut self,
        epoch: usize,
        end: usize,
        has_tail_snapshot: bool,
        last_wait_at: Option<usize>,
        tail: u64,
    ) {
        for point in &mut self.points {
            point.after += epoch;
        }
        // If there is no later operation (only trailing host-visibility auxiliary CBs
        // after an event signal, with no wait crossing that boundary), the final
        // submission signal itself is the event point. Avoid a separate submit.
        if let Some(last) = self.points.last_mut() {
            let wait_after = last_wait_at.is_some_and(|at| at >= last.after);
            let at_end = last.after == end
                || (!has_tail_snapshot
                    && matches!(last.kind, Kind::Event(_))
                    && last.after + self.trailing_aux == end);
            if at_end && !wait_after {
                last.after = end;
                last.value = tail;
            }
        }
    }

    pub(super) fn signals(
        &self,
        timeline: &Timeline,
        tail: u64,
    ) -> Vec<(usize, vk::SemaphoreSubmitInfo<'static>)> {
        self.points
            .iter()
            .filter(|p| p.value != tail)
            .map(|p| {
                (
                    p.after,
                    vk::SemaphoreSubmitInfo::default()
                        .semaphore(timeline.semaphore)
                        .value(p.value)
                        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
                )
            })
            .collect()
    }

    pub(super) fn cancel(self, faults: &mut Faults, lost: bool) {
        for point in self.points {
            if let Some(snapshot) = point.snapshot {
                faults.cancel(snapshot, lost);
            }
        }
    }

    pub(super) fn accept(
        self,
        timeline: &Arc<Timeline>,
        faults: &mut Faults,
        tail: u64,
        trace_accepted_ns: u64,
    ) -> Option<Arc<BTreeMap<u64, Submission>>> {
        if self.points.is_empty() {
            return None;
        }
        let mut receipts = BTreeMap::new();
        for point in self.points {
            if let Some(snapshot) = point.snapshot {
                faults.accept(point.value, snapshot);
            }
            let address = match point.kind {
                Kind::Event(address) => address,
                Kind::Host(host) => {
                    host.accept_signal(point.value);
                    continue;
                }
            };
            let receipt = Submission {
                timeline: timeline.clone(),
                value: point.value,
                trace_accepted_ns,
                verdict: faults.last.clone(),
                released_timestamps: None,
                event_points: None,
                host_points: None,
            };
            platform::frame_trace::event(
                "nvn_event_producer_point",
                format_args!(
                    "batch={tail} producer={} physical={} after_command={}",
                    point.value, address, point.after
                ),
            );
            receipts.insert(address, receipt);
        }
        (!receipts.is_empty()).then(|| Arc::new(receipts))
    }
}
