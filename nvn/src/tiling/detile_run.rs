//! Seed-free imports share one conversion/copy boundary.
use super::{Dispatch, Target, Transfer, record::buffer, workspace::Workspace};
use ash::vk;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

const GENERAL: A = A::from_raw(A::MEMORY_READ.as_raw() | A::MEMORY_WRITE.as_raw());
const COMPUTE: P = P::COMPUTE_SHADER;
const COPY: P = P::COPY;
const ALL: P = P::ALL_COMMANDS;
const SR: A = A::SHADER_STORAGE_READ;
const SW: A = A::SHADER_STORAGE_WRITE;
const CR: A = A::TRANSFER_READ;
const CW: A = A::TRANSFER_WRITE;

struct Member<'a> {
    transfer: &'a Transfer,
    offset: u64,
    shared: bool,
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

fn copy(chunk: &Dispatch) -> vk::BufferImageCopy {
    match chunk.target {
        Target::Copy(copy) => copy,
        Target::Encoded { .. } => unreachable!(),
    }
}
