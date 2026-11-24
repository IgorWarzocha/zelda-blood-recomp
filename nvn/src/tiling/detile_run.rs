//! Independent full detiles share one conversion/copy boundary.
use super::{Target, Transfer, record::buffer, region::SCRATCH, workspace::Workspace};
use ash::vk;
use std::sync::Arc;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

const MAX_TRANSFERS: usize = 32;
const GENERAL: A = A::from_raw(A::MEMORY_READ.as_raw() | A::MEMORY_WRITE.as_raw());
const COMPUTE: P = P::COMPUTE_SHADER;
const COPY: P = P::COPY;
const ALL: P = P::ALL_COMMANDS;
const SR: A = A::SHADER_STORAGE_READ;
const SW: A = A::SHADER_STORAGE_WRITE;
const CR: A = A::TRANSFER_READ;
const CW: A = A::TRANSFER_WRITE;

pub(crate) struct DetileRun<'a> {
    workspace: &'a Arc<Workspace>,
    members: Vec<(&'a Transfer, u64)>,
    end: u64,
}

impl<'a> DetileRun<'a> {
    pub(crate) fn start(first: &'a Transfer, second: &'a Transfer) -> Option<Self> {
        let end = u64::from(single_full(first)?.size).next_multiple_of(4);
        let second_offset = end.next_multiple_of(second.copy_alignment);
        let end = (second_offset + u64::from(single_full(second)?.size)).next_multiple_of(4);
        if end > SCRATCH
            || !Arc::ptr_eq(&first.workspace, &second.workspace)
            || Arc::ptr_eq(&first.image.0, &second.image.0)
        {
            return None;
        }
        let mut members = Vec::with_capacity(8);
        members.extend([(first, 0), (second, second_offset)]);
        Some(Self {
            workspace: &first.workspace,
            members,
            end,
        })
    }

    pub(crate) fn push(&mut self, transfer: &'a Transfer) -> bool {
        let Some(chunk) = single_full(transfer) else {
            return false;
        };
        if self.members.len() == MAX_TRANSFERS || !Arc::ptr_eq(&transfer.workspace, self.workspace)
        {
            return false;
        }
        let offset = self.end.next_multiple_of(transfer.copy_alignment);
        let end = (offset + u64::from(chunk.size)).next_multiple_of(4);
        if end > SCRATCH
            || self
                .members
                .iter()
                .any(|(member, _)| Arc::ptr_eq(&transfer.image.0, &member.image.0))
        {
            return false;
        }
        self.members.push((transfer, offset));
        self.end = end;
        true
    }

    pub(crate) fn len(&self) -> usize {
        self.members.len()
    }

    pub(crate) fn transfers(&self) -> impl Iterator<Item = &'a Transfer> + '_ {
        self.members.iter().map(|&(transfer, _)| transfer)
    }

    pub(crate) fn record(&self, cmd: vk::CommandBuffer) {
        let scratch = &self.workspace.scratch;
        let d = &scratch.ctx.vk;
        let mut raw = Vec::with_capacity(self.len() + 1);
        let mut images = Vec::with_capacity(self.len());
        for transfer in self.transfers() {
            raw.extend(transfer.raw_barriers().map(|barrier| {
                barrier
                    .src_stage_mask(ALL)
                    .src_access_mask(GENERAL)
                    .dst_stage_mask(COMPUTE)
                    // The buffer ledger remembers stage-wide read visibility.
                    .dst_access_mask(A::MEMORY_READ)
            }));
            images.push(
                transfer
                    .image_barrier()
                    .src_stage_mask(ALL)
                    .src_access_mask(GENERAL)
                    .dst_stage_mask(COPY)
                    .dst_access_mask(CW),
            );
        }
        let dense = buffer(scratch.handle, 0, self.end);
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
        self.workspace.bind_pipeline(cmd);
        for &(transfer, offset) in &self.members {
            let chunk = &transfer.chunks[0];
            self.workspace.addresses(
                cmd,
                &[chunk.raw_address, scratch.address + offset, 0],
                [0; 2],
            );
            self.workspace.dispatch(cmd, chunk.push, chunk.size);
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
        for &(transfer, offset) in &self.members {
            let Target::Copy(mut copy) = transfer.chunks[0].target else {
                unreachable!()
            };
            copy.buffer_offset = offset;
            unsafe {
                d.cmd_copy_buffer_to_image(
                    cmd,
                    scratch.handle,
                    transfer.image.0.handle,
                    vk::ImageLayout::GENERAL,
                    &[copy],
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
}

fn single_full(transfer: &Transfer) -> Option<&super::Dispatch> {
    let [chunk] = transfer.chunks.as_slice() else {
        return None;
    };
    (!transfer.reverse && !chunk.masked && matches!(chunk.target, Target::Copy(_))).then_some(chunk)
}
