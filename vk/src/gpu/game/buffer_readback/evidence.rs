//! Explicit immutable-source annotations and same-recording transfer evidence.
use super::*;
use ash::vk::Handle;

/// The caller promises this exact word is immutable throughout GPU use. Never
/// annotate a writable fault counter, guest input, or arbitrary snapshot byte.
#[derive(Clone, Copy, Debug)]
pub struct BufferReadbackCookie {
    pub request_index: usize,
    /// Byte offset relative to the annotated request's source range.
    pub byte_offset: u64,
    pub expected: u32,
}

#[derive(Clone, Debug)]
pub struct BufferReadbackCookieFacts {
    pub byte_offset: u64,
    pub expected: u32,
    /// None when the source is not a private CPU-mapped snapshot.
    pub observed: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct BufferReadbackSourceFacts {
    pub request: BufferReadback,
    pub source_buffer: u64,
    pub source_memory: u64,
    pub device_address: u64,
    pub source_size: u64,
    pub snapshot: bool,
    pub cookie: Option<BufferReadbackCookieFacts>,
}

#[derive(Clone, Debug)]
pub struct BufferReadbackEvidence {
    pub recorded: Recorded,
    pub submitted: Option<Submitted>,
    pub recording_command_buffer: u64,
    pub submitted_command_buffer: Option<u64>,
    pub publication_prologue: Option<u64>,
    pub queue: u64,
    pub command_pool: u64,
    pub staging_buffer: u64,
    pub staging_memory: u64,
    pub staging_policy: &'static str,
    pub marker_offset: u64,
    pub marker_expected: u64,
    pub marker_observed: Option<u64>,
    pub sources: Vec<BufferReadbackSourceFacts>,
}

impl BufferReadbackTicket {
    /// Host-only inspection after the same completion proof as `with_ranges`.
    /// No new submission, download, polling loop, or completion wait is added.
    pub fn evidence(&self, completed: &Completed) -> Result<Option<BufferReadbackEvidence>, Error> {
        let Some(mut facts) = self.evidence.clone() else {
            return Ok(None);
        };
        if !completed.covers(self.submitted) {
            return Err(Error::Phase);
        }
        let owner = &self.storage.lifetime;
        if owner.faulted.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::Device);
        }
        let guard = self.storage.buffer.lock().map_err(|_| Error::Device)?;
        let buffer = guard.as_ref().ok_or(Error::Missing)?;
        facts.marker_observed = Some(buffer.with_mapped_bytes_range(
            &owner.logical.device,
            facts.marker_offset,
            8,
            |bytes| u64::from_le_bytes(bytes.try_into().unwrap()),
        )?);
        Ok(Some(facts))
    }
}

impl GameRenderer {
    pub(super) fn readback_source_facts(
        &self,
        requests: &[BufferReadback],
        cookies: &[BufferReadbackCookie],
    ) -> Result<Vec<BufferReadbackSourceFacts>, Error> {
        for cookie in cookies {
            let request = requests.get(cookie.request_index).ok_or(Error::Memory)?;
            if cookie
                .byte_offset
                .checked_add(4)
                .is_none_or(|end| end > request.size)
                || (request.offset + cookie.byte_offset) % 4 != 0
                || cookies
                    .iter()
                    .filter(|c| c.request_index == cookie.request_index)
                    .count()
                    != 1
            {
                return Err(Error::Memory);
            }
        }
        requests
            .iter()
            .enumerate()
            .map(|(index, request)| {
                let buffer = self.buffers.get(&request.buffer).ok_or(Error::Missing)?;
                let cookie = cookies
                    .iter()
                    .find(|c| c.request_index == index)
                    .map(|hint| {
                        let observed = if buffer.is_snapshot() {
                            // Snapshot creation keeps a coherent mapping. The explicit
                            // annotation excludes the adjacent GPU-writable header.
                            Some(buffer.with_mapped_bytes_range(
                                &self.logical.device,
                                request.offset + hint.byte_offset,
                                4,
                                |bytes| u32::from_le_bytes(bytes.try_into().unwrap()),
                            )?)
                        } else {
                            None
                        };
                        Ok::<_, Error>(BufferReadbackCookieFacts {
                            byte_offset: hint.byte_offset,
                            expected: hint.expected,
                            observed,
                        })
                    })
                    .transpose()?;
                let device_address = if buffer.is_snapshot() && self.logical.buffer_device_address {
                    unsafe {
                        self.logical.device.get_buffer_device_address(
                            &vk::BufferDeviceAddressInfo::default().buffer(buffer.buffer),
                        )
                    }
                } else {
                    0
                };
                Ok(BufferReadbackSourceFacts {
                    request: *request,
                    source_buffer: buffer.buffer.as_raw(),
                    source_memory: buffer.memory.as_raw(),
                    device_address,
                    source_size: buffer.size,
                    snapshot: buffer.is_snapshot(),
                    cookie,
                })
            })
            .collect()
    }
}

pub(super) fn marker() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    0x5242_0000_0000_0000 | NEXT.fetch_add(1, Ordering::Relaxed)
}
