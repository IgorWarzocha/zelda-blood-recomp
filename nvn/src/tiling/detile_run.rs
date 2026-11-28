//! Seed-free imports share one conversion/copy boundary.
use super::{Dispatch, Target, Transfer, record::buffer, region::SCRATCH, workspace::Workspace};
use ash::vk;
use std::sync::Arc;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

const MAX_TRANSFERS: usize = 32;
const MAX_REGIONS: usize = 128;
const GENERAL: A = A::from_raw(A::MEMORY_READ.as_raw() | A::MEMORY_WRITE.as_raw());
const COMPUTE: P = P::COMPUTE_SHADER;
const COPY: P = P::COPY;
const ALL: P = P::ALL_COMMANDS;
const SR: A = A::SHADER_STORAGE_READ;
const SW: A = A::SHADER_STORAGE_WRITE;
const CR: A = A::TRANSFER_READ;
const CW: A = A::TRANSFER_WRITE;

pub(crate) const WORK_NAMES: [&str; 5] = [
    "detile_runs",
    "detile_grouped",
    "detile_cohort_regions",
    "detile_cohort_shared_conversions",
    "detile_cohort_shared_bytes",
];
pub(crate) type Work = [u64; WORK_NAMES.len()];

struct Member<'a> {
    transfer: &'a Transfer,
    offset: u64,
    shared: bool,
}

pub(crate) struct DetileRun<'a> {
    workspace: &'a Arc<Workspace>,
    members: Vec<Member<'a>>,
    end: u64,
    regions: usize,
}

impl<'a> DetileRun<'a> {
    pub(crate) fn start(first: &'a Transfer, second: &'a Transfer) -> Option<Self> {
        let end = footprint(first)?;
        footprint(second)?;
        if !independent(first, second) {
            return None;
        }
        let mut run = Self {
            workspace: &first.workspace,
            members: Vec::with_capacity(8),
            end,
            regions: first.chunks.len(),
        };
        run.members.push(Member {
            transfer: first,
            offset: 0,
            shared: false,
        });
        run.push(second).then_some(run)
    }

    pub(crate) fn push(&mut self, transfer: &'a Transfer) -> bool {
        let Some(size) = footprint(transfer) else {
            return false;
        };
        if self.members.len() == MAX_TRANSFERS
            || self.regions + transfer.chunks.len() > MAX_REGIONS
            || !Arc::ptr_eq(&transfer.workspace, self.workspace)
            || self
                .members
                .iter()
                .any(|m| Arc::ptr_eq(&transfer.image.0, &m.transfer.image.0))
        {
            return false;
        }
        let source = self
            .members
            .iter()
            .find(|m| !m.shared && same_conversion(m.transfer, transfer));
        let (offset, shared) = if let Some(m) = source {
            (m.offset, true)
        } else {
            let offset = self.end.next_multiple_of(transfer.copy_alignment);
            let end = offset + size;
            if end > SCRATCH {
                return false;
            }
            self.end = end;
            (offset, false)
        };
        self.members.push(Member {
            transfer,
            offset,
            shared,
        });
        self.regions += transfer.chunks.len();
        true
    }

    pub(crate) fn len(&self) -> usize {
        self.members.len()
    }

    pub(crate) fn transfers(&self) -> impl Iterator<Item = (&'a Transfer, bool)> + '_ {
        self.members.iter().map(|m| (m.transfer, !m.shared))
    }

    pub(crate) fn record(&self, cmd: vk::CommandBuffer, work: &mut Work) {
        encode(self.workspace, &self.members, self.end, cmd);
        work[0] += 1;
        work[1] += self.len() as u64;
        work[2] += self.regions as u64;
        for member in self.members.iter().filter(|m| m.shared) {
            work[3] += member.transfer.chunks.len() as u64;
            work[4] += member
                .transfer
                .chunks
                .iter()
                .map(|c| u64::from(c.size))
                .sum::<u64>();
        }
    }
}

pub(super) fn record_packed(transfer: &Transfer, cmd: vk::CommandBuffer) {
    encode(
        &transfer.workspace,
        &[Member {
            transfer,
            offset: 0,
            shared: false,
        }],
        transfer.packed_end.next_multiple_of(4),
        cmd,
    );
}

fn encode(workspace: &Workspace, members: &[Member<'_>], end: u64, cmd: vk::CommandBuffer) {
    let scratch = &workspace.scratch;
    let d = &scratch.ctx.vk;
    let mut raw = Vec::with_capacity(members.len() + 1);
    let mut images = Vec::with_capacity(members.len());
    for member in members {
        let transfer = member.transfer;
        if !member.shared {
            raw.extend(transfer.raw_barriers().map(|barrier| {
                barrier
                    .src_stage_mask(ALL)
                    .src_access_mask(GENERAL)
                    .dst_stage_mask(COMPUTE)
                    // The buffer ledger remembers stage-wide read visibility.
                    .dst_access_mask(A::MEMORY_READ)
            }));
        }
        let mut prior = None;
        for chunk in &transfer.chunks {
            let r = chunk.region;
            let subresource = (r.aspects, r.level, r.layer);
            if prior.replace(subresource) == Some(subresource) {
                continue;
            }
            images.push(
                transfer
                    .image_barrier_for(r)
                    .src_stage_mask(ALL)
                    .src_access_mask(GENERAL)
                    .dst_stage_mask(COPY)
                    .dst_access_mask(CW),
            );
        }
    }
    let dense = buffer(scratch.handle, 0, end);
    raw.push(
        dense
            .src_stage_mask(COPY | COMPUTE)
            .src_access_mask(CR | CW | SR | SW)
            .dst_stage_mask(COMPUTE)
            .dst_access_mask(SW),
    );
    unsafe {
        d.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default()
                .buffer_memory_barriers(&raw)
                .image_memory_barriers(&images),
        );
    }
    workspace.bind_pipeline(cmd);
    for member in members.iter().filter(|m| !m.shared) {
        for chunk in &member.transfer.chunks {
            workspace.addresses(
                cmd,
                &[
                    chunk.raw_address,
                    scratch.address + member.offset + copy(chunk).buffer_offset,
                    0,
                ],
                [0; 2],
            );
            workspace.dispatch(cmd, chunk.push, chunk.size);
        }
    }
    let ready = [dense
        .src_stage_mask(COMPUTE)
        .src_access_mask(SW)
        .dst_stage_mask(COPY)
        .dst_access_mask(CR)];
    unsafe {
        d.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().buffer_memory_barriers(&ready),
        );
    }
    let mut regions = Vec::new();
    for member in members {
        let shifted = |c| {
            let mut copy = copy(c);
            copy.buffer_offset += member.offset;
            copy
        };
        let single;
        let copies = if let [chunk] = member.transfer.chunks.as_slice() {
            single = [shifted(chunk)];
            &single[..]
        } else {
            regions.clear();
            regions.extend(member.transfer.chunks.iter().map(shifted));
            &regions[..]
        };
        unsafe {
            d.cmd_copy_buffer_to_image(
                cmd,
                scratch.handle,
                member.transfer.image.0.handle,
                vk::ImageLayout::GENERAL,
                copies,
            );
        }
    }
    raw.pop();
    for before in &mut raw {
        before.src_stage_mask = COMPUTE;
        before.src_access_mask = SR;
        before.dst_stage_mask = ALL;
        before.dst_access_mask = GENERAL;
    }
    for before in &mut images {
        before.src_stage_mask = COPY;
        before.src_access_mask = CW;
        before.dst_stage_mask = ALL;
        before.dst_access_mask = GENERAL;
    }
    unsafe {
        d.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default()
                .buffer_memory_barriers(&raw)
                .image_memory_barriers(&images),
        );
    }
}

fn footprint(transfer: &Transfer) -> Option<u64> {
    if transfer.reverse || transfer._mask.is_some() || transfer.image.0.astc.is_some() {
        return None;
    }
    let end = match transfer.chunks.as_slice() {
        [chunk] => u64::from(chunk.size),
        _ if transfer.packed_end != 0 => transfer.packed_end,
        _ => return None,
    };
    Some(end.next_multiple_of(4))
}

fn independent(a: &Transfer, b: &Transfer) -> bool {
    Arc::ptr_eq(&a.workspace, &b.workspace) && !Arc::ptr_eq(&a.image.0, &b.image.0)
}

fn copy(chunk: &Dispatch) -> vk::BufferImageCopy {
    match chunk.target {
        Target::Copy(copy) => copy,
        Target::Encoded { .. } => unreachable!(),
    }
}

// Consecutive imports cannot mutate raw backing. Share only the exact same
// shader reads and dense product, never just a repeated rectangle or address.
fn same_conversion(a: &Transfer, b: &Transfer) -> bool {
    Arc::ptr_eq(&a.raw.buffer, &b.raw.buffer)
        && a.raw.offset == b.raw.offset
        && a.raw.len == b.raw.len
        && a.copy_alignment == b.copy_alignment
        && a.chunks.len() == b.chunks.len()
        && footprint(a) == footprint(b)
        && a.chunks.iter().zip(&b.chunks).all(|(a, b)| {
            a.raw_address == b.raw_address
                && a.size == b.size
                && a.push == b.push
                && copy(a).buffer_offset == copy(b).buffer_offset
        })
        && a.raw_runs == b.raw_runs
}
