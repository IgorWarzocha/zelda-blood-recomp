//! A signal command owns an actual timeline value even when unrelated ready
//! commands follow in the same vkQueueSubmit2 call. The final receipt alone
//! retires all Programs and allocation/query owners.
use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::device) struct Cuts {
    rows: Vec<Cut>,
    trailing_aux: usize,
}

enum Kind {
    Event(u64),
    Host(Arc<crate::host_observation::Point>),
}

struct Cut {
    kind: Kind,
    after: usize,
}

impl Cuts {
    pub(in crate::device) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn begin_program(&mut self, _shaders: bool) {}

    pub(super) fn set_trailing_aux(&mut self, commands: usize) {
        self.trailing_aux = commands;
    }

    pub(super) fn record_event(&mut self, address: u64, after: usize) {
        self.rows.push(Cut {
            kind: Kind::Event(address),
            after,
        });
    }

    pub(super) fn record_host(&mut self, point: Arc<crate::host_observation::Point>, after: usize) {
        self.rows.push(Cut {
            kind: Kind::Host(point),
            after,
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
        // Interior GPU-to-GPU event signals share the batch tail timeline
        // receipt and do not insert per-event fault snapshots, so the single
        // tail snapshot covers all shaders in the batch.
        shaders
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
        for (index, cut) in self.rows.into_iter().enumerate() {
            if cut.after <= at || cut.after > buffers.len() {
                return Err(Error::Invalid("event signal command position"));
            }
            at = cut.after;
            // Suppress unobserved interior VkSubmitInfo2 splits and per-event
            // fault snapshots for GPU-to-GPU events on timeline=1; they inherit
            // the batch's tail timeline receipt and tail fault verdict. Host
            // observation points retain their exact interior timeline cut.
            result.points.push(Point {
                kind: cut.kind,
                after: at,
                value: device.submitted + index as u64 + 1,
                snapshot: None,
            });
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
            if matches!(point.kind, Kind::Event(_)) {
                // GPU-to-GPU event signals on timeline=1 bind to the batch's
                // tail timeline receipt instead of splitting VkSubmitInfo2.
                point.after = end;
                point.value = tail;
            }
        }
        // If a trailing host observation point sits at the end with no wait
        // crossing that boundary, collapse it onto the final submission signal.
        if let Some(last) = self
            .points
            .iter_mut()
            .rev()
            .find(|p| matches!(p.kind, Kind::Host(_)))
        {
            let wait_after = last_wait_at.is_some_and(|at| at >= last.after);
            let at_end =
                last.after == end || (!has_tail_snapshot && last.after + self.trailing_aux == end);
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
