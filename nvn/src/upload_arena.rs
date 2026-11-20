use crate::{
    Error,
    allocation::{Buffer, Span},
    context::Context,
};
use ash::vk;
use std::mem::MaybeUninit;
use std::{
    ptr::NonNull,
    sync::{Arc, Mutex},
};

struct Page {
    buffer: Arc<Buffer>,
    mapped: NonNull<u8>,
    used: u64,
}
// Access to the bump cursor and CPU writes is exclusive under Uploads' mutex;
// only previously unexposed bytes can be granted, even when the GPU is still reading this page.
unsafe impl Send for Page {}
impl Drop for Page {
    fn drop(&mut self) {
        unsafe { self.buffer.ctx.vk.unmap_memory(self.buffer.memory.raw) }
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
        let n = len as u64;
        if n == 0 {
            return Err(error(Error::Invalid("empty native data")));
        }
        let align = 256u64
            .max(ctx.caps.limits.min_storage_buffer_offset_alignment)
            .max(ctx.caps.limits.min_uniform_buffer_offset_alignment);
        let mut slot = self
            .page
            .lock()
            .map_err(|_| error(Error::Invalid("native upload allocator poisoned")))?;
        if let Some(p) = slot.as_mut()
            && Arc::strong_count(&p.buffer) == 1
        {
            p.used = 0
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
            }
            .map_err(&error)?;
            let dest = unsafe {
                ctx.vk.map_memory(
                    buffer.memory.raw,
                    0,
                    buffer.size,
                    vk::MemoryMapFlags::empty(),
                )
            }
            .map_err(|e| error(e.into()))?;
            *slot = Some(Page {
                buffer,
                mapped: NonNull::new(dest.cast()).expect("successful memory mapping"),
                used: 0,
            });
            0
        };
        let p = slot.as_mut().unwrap();
        // This range is not issued until the producer initialized all of it.
        let dst = unsafe { p.mapped.as_ptr().add(offset as usize) };
        let initialized = fill(unsafe { std::slice::from_raw_parts_mut(dst.cast(), len) })?;
        if initialized.as_ptr() != dst || initialized.len() != len {
            return Err(error(Error::Invalid("incomplete upload capture")));
        }
        p.used = offset + n;
        Ok(Span {
            buffer: p.buffer.clone(),
            offset,
            len: n,
        })
    }
}
