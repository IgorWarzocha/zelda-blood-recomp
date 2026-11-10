//! CPU publication belongs before the recorded body, including internal flushes.
use super::buffer_pool::Kind;
use super::{GameRenderer, Recorded, SubmittedBatch};
use crate::Error;
use ash::vk;
use std::sync::Arc;

pub struct BufferUpload {
    pub offset: u64,
    pub bytes: Vec<u8>,
}

/// The source retains its canonical lifetime and its recorded/submitted ranges.
/// Preparation must not wait for this recording's completion or call the renderer.
pub trait BufferPublication: Send + Sync {
    /// Declared by the renderer at actual GPU use, not descriptor preparation:
    /// an internal flush while resolving other resources cannot consume it.
    fn touch(&self, offset: u64, size: u64) -> Result<(), Error>;
    fn prepare(&self, last: Recorded) -> Result<Vec<BufferUpload>, Error>;
    /// Direct canonical DMA inputs: (imported source ID, offset, size), using
    /// the same offset in this publication's destination. No CPU byte snapshot.
    fn prepare_gpu_copies(&self, _last: Recorded) -> Result<Vec<(u64, u64, u64)>, Error> {
        Ok(Vec::new())
    }
    fn submitted(&self, batch: SubmittedBatch) -> Result<(), Error>;
}

pub(super) struct PublicationUse {
    pub buffer: vk::Buffer,
    pub size: u64,
    pub source: Arc<dyn BufferPublication>,
}

impl GameRenderer {
    pub fn set_buffer_publication(
        &mut self,
        id: u64,
        source: Arc<dyn BufferPublication>,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if !self.buffers.contains_key(&id) || self.buffer_publications.contains_key(&id) {
            return Err(Error::Missing);
        }
        self.buffer_publications.insert(id, source);
        Ok(())
    }

    pub(super) fn prepare_buffer_publications(
        &mut self,
        last: Recorded,
    ) -> Result<Option<vk::CommandBuffer>, Error> {
        let sources: Vec<_> = self
            .submissions
            .recording
            .as_ref()
            .ok_or(Error::Phase)?
            .publications
            .values()
            .map(|use_| (use_.buffer, use_.size, use_.source.clone()))
            .collect();
        let mut copies = Vec::new();
        let mut direct = Vec::new();
        let mut bytes = Vec::new();
        for (target, size, source) in sources {
            for upload in source.prepare(last)? {
                if upload.bytes.is_empty() {
                    continue;
                }
                let copy_size = upload.bytes.len() as u64;
                if upload
                    .offset
                    .checked_add(copy_size)
                    .is_none_or(|end| end > size)
                {
                    return Err(Error::Memory);
                }
                let offset = bytes.len() as u64;
                bytes
                    .try_reserve(upload.bytes.len())
                    .map_err(|_| Error::Memory)?;
                bytes.extend_from_slice(&upload.bytes);
                copies.push((
                    target,
                    vk::BufferCopy::default()
                        .src_offset(offset)
                        .dst_offset(upload.offset)
                        .size(copy_size),
                ));
            }
            for (id, offset, length) in source.prepare_gpu_copies(last)? {
                let input = self.buffers.get(&id).ok_or(Error::Missing)?;
                if !input.is_imported()
                    || length == 0
                    || offset
                        .checked_add(length)
                        .is_none_or(|end| end > size || end > input.size)
                    || input.buffer == target
                {
                    return Err(Error::Memory);
                }
                direct.push((
                    input.buffer,
                    target,
                    vk::BufferCopy::default()
                        .src_offset(offset)
                        .dst_offset(offset)
                        .size(length),
                ));
                // The source owns the pin. Include it in the same physical
                // completion lifetime tracking as every body buffer access.
                self.note_buffer_uses([id]);
            }
        }
        if copies.is_empty() && direct.is_empty() {
            return Ok(None);
        }
        let staging = if bytes.is_empty() {
            None
        } else {
            Some(self.pooled_buffer(Kind::Upload, bytes.len() as u64)?)
        };
        let result = (|| {
            if let Some(staging) = &staging {
                staging.upload(&self.logical.device, 0, &bytes)?;
            }
            let command = if let Some(command) = self.submissions.free_commands.pop() {
                command
            } else {
                unsafe {
                    self.logical.device.allocate_command_buffers(
                        &vk::CommandBufferAllocateInfo::default()
                            .command_pool(self.logical.pool)
                            .level(vk::CommandBufferLevel::PRIMARY)
                            .command_buffer_count(1),
                    )
                }
                .map_err(|_| Error::Submit)?[0]
            };
            unsafe {
                self.logical
                    .device
                    .reset_command_buffer(command, vk::CommandBufferResetFlags::empty())
                    .and_then(|_| {
                        self.logical.device.begin_command_buffer(
                            command,
                            &vk::CommandBufferBeginInfo::default()
                                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                        )
                    })
                    .map_err(|_| Error::Submit)?;
            }
            super::graphics::command::memory_barrier(&self.logical.device, command);
            if let Some(staging) = &staging {
                for (target, region) in copies {
                    unsafe {
                        self.logical.device.cmd_copy_buffer(
                            command,
                            staging.buffer,
                            target,
                            &[region],
                        );
                    }
                }
            }
            for (source, target, region) in direct {
                unsafe {
                    self.logical
                        .device
                        .cmd_copy_buffer(command, source, target, &[region]);
                }
            }
            super::graphics::command::memory_barrier(&self.logical.device, command);
            unsafe { self.logical.device.end_command_buffer(command) }
                .map_err(|_| Error::Submit)?;
            Ok(command)
        })();
        // Even a failed submit keeps all source/staging ownership sticky.
        if let Some(staging) = staging {
            self.defer_buffer_recycle(Kind::Upload, staging);
        }
        result.map(Some)
    }
}
