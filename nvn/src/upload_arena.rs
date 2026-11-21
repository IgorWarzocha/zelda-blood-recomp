use crate::{
    Error,
    allocation::{Buffer, Span},
    context::Context,
};
use ash::vk;
use std::mem::MaybeUninit;
use std::{
    ptr::NonNull,
    sync::{Arc, Mutex, RwLock, Weak},
};

struct Page {
    buffer: Arc<Buffer>,
    used: u64,
}

pub(crate) struct Mapped {
    pointer: NonNull<u8>,
    transfer_source: bool,
    epoch: RwLock<u64>,
}

// The mapping belongs to the Buffer. A shared epoch guard excludes reuse,
// while independent reservations may initialize disjoint bytes in parallel.
// Each reservation has one producer and is unpublished until initialization.
// Immutable reads require its publication receipt; GPU writes are never read here.
unsafe impl Send for Mapped {}
unsafe impl Sync for Mapped {}

/// Identity and epoch of a recorded immutable upload; does not retain its arena.
#[derive(Clone)]
pub struct UploadWitness {
    owner: Weak<Buffer>,
    epoch: u64,
    offset: u64,
    size: u64,
    address: u64,
}

#[derive(Debug)]
pub enum UploadMiss {
    Released,
    Locked,
    Reused { captured: u64, current: u64 },
    Outside { offset: u64, size: u64 },
}

impl UploadWitness {
    pub(crate) fn transfer(span: &Span) -> Option<Self> {
        let mapped = span.buffer.arena.get()?;
        if !mapped.transfer_source {
            return None;
        }
        Some(Self {
            owner: Arc::downgrade(&span.buffer),
            epoch: *mapped.epoch.try_read().ok()?,
            offset: span.offset,
            size: span.len,
            address: span.buffer.address + span.offset,
        })
    }

    pub fn source_address(&self) -> u64 {
        self.address
    }

    pub fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), UploadMiss> {
        let owner = self.owner.upgrade().ok_or(UploadMiss::Released)?;
        let mapped = owner.arena.get().ok_or(UploadMiss::Released)?;
        let generation = mapped.epoch.try_read().map_err(|_| UploadMiss::Locked)?;
        if *generation != self.epoch {
            return Err(UploadMiss::Reused {
                captured: self.epoch,
                current: *generation,
            });
        }
        mapped
            .read(self.offset, self.size, offset, out)
            .ok_or(UploadMiss::Outside {
                offset,
                size: self.size,
            })
    }
}

impl Mapped {
    pub(crate) fn immutable_word(span: &Span, offset: u64) -> Option<u32> {
        let mapped = span.buffer.arena.get()?;
        let _generation = mapped.epoch.try_read().ok()?;
        let mut word = [0; 4];
        mapped.read(span.offset, span.len, offset, &mut word)?;
        Some(u32::from_le_bytes(word))
    }

    fn read(&self, base: u64, size: u64, offset: u64, out: &mut [u8]) -> Option<()> {
        if offset.checked_add(out.len() as u64)? > size {
            return None;
        }
        let offset = usize::try_from(base.checked_add(offset)?).ok()?;
        // Bounds and initialization come from the captured span. The caller
        // holds the epoch lock and a live Buffer, and proved immutability.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.pointer.as_ptr().add(offset),
                out.as_mut_ptr(),
                out.len(),
            );
        }
        Some(())
    }
}

#[derive(Default)]
pub(crate) struct Uploads {
    page: Mutex<Option<Page>>,
    shader_data: bool,
}
impl Uploads {
    pub fn shader_data() -> Self {
        Self {
            shader_data: true,
            ..Self::default()
        }
    }
    pub fn capture(&self, ctx: &Arc<Context>, bytes: &[u8]) -> Result<Span, Error> {
        self.fill(
            ctx,
            bytes.len(),
            |e| e,
            |out| Ok(out.write_copy_of_slice(bytes)),
        )
    }

    pub(crate) fn fill<E>(
        &self,
        ctx: &Arc<Context>,
        len: usize,
        error: impl Fn(Error) -> E,
        fill: impl for<'a> FnOnce(&'a mut [MaybeUninit<u8>]) -> Result<&'a [u8], E>,
    ) -> Result<Span, E> {
        let span = self.reserve(ctx, len).map_err(&error)?;
        let mapped = span.buffer.arena.get().unwrap();
        let _generation = mapped.epoch.read().unwrap();
        let dst = unsafe { mapped.pointer.as_ptr().add(span.offset as usize) };
        let initialized = fill(unsafe { std::slice::from_raw_parts_mut(dst.cast(), len) })?;
        if initialized.as_ptr() != dst || initialized.len() != len {
            return Err(error(Error::Invalid("incomplete upload capture")));
        }
        drop(_generation);
        Ok(span)
    }

    pub(crate) fn reserve(&self, ctx: &Arc<Context>, len: usize) -> Result<Span, Error> {
        let n = len as u64;
        if n == 0 {
            return Err(Error::Invalid("empty native data"));
        }
        let align = 256u64
            .max(ctx.caps.limits.min_storage_buffer_offset_alignment)
            .max(ctx.caps.limits.min_uniform_buffer_offset_alignment);
        let mut slot = self
            .page
            .lock()
            .map_err(|_| Error::Invalid("native upload allocator poisoned"))?;
        if let Some(p) = slot.as_mut()
            && Arc::strong_count(&p.buffer) == 1
        {
            let mut epoch = p.buffer.arena.get().unwrap().epoch.write().unwrap();
            *epoch = epoch.checked_add(1).expect("upload epoch exhausted");
            p.used = 0;
        }
        let offset = slot
            .as_ref()
            .and_then(|p| p.used.checked_next_multiple_of(align))
            .unwrap_or(0);
        let offset = if slot
            .as_ref()
            .is_some_and(|p| offset <= p.buffer.size && n <= p.buffer.size - offset)
        {
            offset
        } else {
            let size = n.max(1024 * 1024);
            let buffer = if self.shader_data {
                Buffer::shader_data(ctx, size)
            } else {
                Buffer::new(ctx, size, true)
            }?;
            let dest = unsafe {
                ctx.vk.map_memory(
                    buffer.memory.raw,
                    0,
                    buffer.size,
                    vk::MemoryMapFlags::empty(),
                )
            }?;
            assert!(
                buffer
                    .arena
                    .set(Mapped {
                        pointer: NonNull::new(dest.cast()).expect("successful memory mapping"),
                        transfer_source: !self.shader_data,
                        epoch: RwLock::new(0),
                    })
                    .is_ok()
            );
            *slot = Some(Page { buffer, used: 0 });
            0
        };
        let p = slot.as_mut().unwrap();
        p.used = offset + n;
        Ok(Span {
            buffer: p.buffer.clone(),
            offset,
            len: n,
        })
    }
}

impl Mapped {
    pub(crate) fn initialize(span: &Span, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() as u64 != span.len {
            return Err(Error::Invalid("wrong retained shader data length"));
        }
        let mapped = span.buffer.arena.get().unwrap();
        let _generation = mapped.epoch.read().unwrap();
        // The reservation pins the page and has one producer.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                mapped.pointer.as_ptr().add(span.offset as usize),
                bytes.len(),
            )
        }
        Ok(())
    }
}
