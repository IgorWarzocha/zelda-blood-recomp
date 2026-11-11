//! Bounded pending identities span recorder and completion loans, not GPU lifetime.
#![allow(dead_code)]
use super::*;
use std::{
    collections::VecDeque,
    fmt::{self, Write},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

const ENTRIES: usize = 4096;
const TEXT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
pub(in crate::native::replay) struct GraphicsLaunch {
    pipeline: u64,
    primitive: i32,
    indexed: bool,
    // None means actual GPU-owned arguments, not a zero-sized draw.
    cpu_count_instances_first_first_instance: Option<[u32; 4]>,
    cpu_vertex_offset: Option<i32>,
    indirect_buffer_offset: Option<(u64, u64)>,
    mesh: Option<Mesh>,
}

#[derive(Debug)]
enum Mesh {
    Direct([u32; 3]),
    Indirect {
        buffer: u64,
        offset: u64,
        count: u32,
        stride: u32,
    },
    IndirectCount {
        buffer: u64,
        offset: u64,
        count_buffer: u64,
        count_offset: u64,
        max_count: u32,
        stride: u32,
    },
}

impl GraphicsLaunch {
    pub(in crate::native::replay) fn new(
        packet: &vk::graphics::DrawPacket<'_>,
        primitive: i32,
        mesh: Option<vk::graphics::MeshDispatch>,
    ) -> Self {
        use vk::graphics::MeshDispatch as M;
        Self {
            pipeline: packet.pipeline,
            primitive,
            indexed: packet.index.is_some(),
            cpu_count_instances_first_first_instance: (packet.indirect.is_none() && mesh.is_none())
                .then_some([
                    packet.count,
                    packet.instances,
                    packet.first,
                    packet.first_instance,
                ]),
            cpu_vertex_offset: (packet.indirect.is_none() && mesh.is_none())
                .then_some(packet.vertex_offset),
            indirect_buffer_offset: packet.indirect.map(|args| (args.buffer, args.offset)),
            mesh: mesh.map(|dispatch| match dispatch {
                M::Direct(groups) => Mesh::Direct(groups),
                M::Indirect {
                    buffer,
                    offset,
                    count,
                    stride,
                } => Mesh::Indirect {
                    buffer,
                    offset,
                    count,
                    stride,
                },
                M::IndirectCount {
                    buffer,
                    offset,
                    count_buffer,
                    count_offset,
                    max_count,
                    stride,
                } => Mesh::IndirectCount {
                    buffer,
                    offset,
                    count_buffer,
                    count_offset,
                    max_count,
                    stride,
                },
            }),
        }
    }
}

impl Check {
    pub(in crate::native::replay) fn graphics_launch(&mut self, launch: Arc<GraphicsLaunch>) {
        self.graphics_launch = Some(launch);
    }
}

pub(in crate::native) struct Pending {
    stage: Stage,
    source: CacheKey,
    original_native: bool,
    after_operation_recorded: Option<vk::Recorded>,
    submitted: OnceLock<(vk::Submitted, (u64, Option<u64>))>,
    context: Option<super::native::PendingFacts>,
    graphics: Option<Arc<GraphicsLaunch>>,
    complete: AtomicBool,
}

impl fmt::Debug for Pending {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("PendingStage")
            .field("stage", &self.stage)
            .field("source", &self.source)
            .field("original_native", &self.original_native)
            .field("after_operation_recorded", &self.after_operation_recorded)
            .field("submitted", &self.submitted.get())
            .field("native", &self.context)
            .field("graphics", &self.graphics)
            .finish()
    }
}

impl Pending {
    pub(super) fn new(check: &Check, after_operation_recorded: Option<vk::Recorded>) -> Self {
        Self {
            stage: check.stage,
            source: check.key,
            original_native: check.direct_native,
            after_operation_recorded,
            submitted: OnceLock::new(),
            context: check
                .native_context
                .as_ref()
                .map(|context| context.pending_facts()),
            graphics: check.graphics_launch.clone(),
            complete: AtomicBool::new(false),
        }
    }

    pub(super) fn bind(&self, batch: vk::SubmittedBatch) -> Result<(), Error> {
        self.submitted
            .set((batch.submitted(), batch.command_buffers()))
            .map_err(|_| Error::Argument)
    }

    pub(super) fn complete(&self) {
        self.complete.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(in crate::native) struct PendingSources {
    entries: VecDeque<(u64, Arc<Pending>)>,
    sequence: u64,
    omitted_pending_at_eviction_total: u64,
}

impl PendingSources {
    pub(in crate::native) fn register<'a>(
        &mut self,
        entries: impl Iterator<Item = &'a Arc<Pending>>,
    ) {
        for entry in entries {
            while self
                .entries
                .front()
                .is_some_and(|(_, pending)| pending.complete.load(Ordering::Acquire))
            {
                self.entries.pop_front();
            }
            if self.entries.len() == ENTRIES {
                self.entries
                    .retain(|(_, pending)| !pending.complete.load(Ordering::Acquire));
                if self.entries.len() == ENTRIES {
                    self.entries.pop_front();
                    self.omitted_pending_at_eviction_total =
                        self.omitted_pending_at_eviction_total.saturating_add(1);
                }
            }
            self.sequence = self.sequence.saturating_add(1);
            self.entries.push_back((self.sequence, entry.clone()));
        }
    }

    pub(in crate::native) fn annotate(&self, error: Error) -> Error {
        let mut text = Bounded {
            text: String::new(),
            truncated: false,
        };
        let _ = writeln!(
            text,
            "immutable_pending_source_ledger (pending candidates, NOT identified hang culprits): last_sequence={} omitted_pending_at_eviction_total={}",
            self.sequence, self.omitted_pending_at_eviction_total
        );
        let mut included = 0;
        for (sequence, pending) in &self.entries {
            if pending.complete.load(Ordering::Acquire) {
                continue;
            }
            let _ = writeln!(text, "sequence={sequence} {pending:x?}");
            included += 1;
        }
        error.context(format!("{}\nledger_pending_entries={included} text_truncated={} text_limit={TEXT_BYTES}; identities use existing host recording facts; GPU-owned counts remain unknown", text.text, text.truncated))
    }
}

struct Bounded {
    text: String,
    truncated: bool,
}

impl Write for Bounded {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let remaining = TEXT_BYTES.saturating_sub(self.text.len());
        let mut end = text.len().min(remaining);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.text.push_str(&text[..end]);
        self.truncated |= end < text.len();
        Ok(())
    }
}
