use std::sync::Arc;
use std::sync::atomic::Ordering;

use kernel::{EventId, HandleObject};

use crate::{Buffer, Error, Handle, Request, Response, Service, ServiceContext, write_out};

use super::{Shared, audio_error, u32_arg, u64_arg};

#[derive(Debug)]
pub(super) struct Device {
    shared: Arc<Shared>,
    change: Option<(kernel::Handle, EventId)>,
}

impl Device {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            change: None,
        }
    }

    fn event(&mut self, rs: &mut Response, cx: &mut ServiceContext<'_>) -> Result<(), Error> {
        let id = if let Some((_, id)) = self.change {
            id
        } else {
            let owner =
                kernel::Handle::from_raw(cx.kernel.readable_event(false).map_err(Error::Kernel)?);
            let Some(HandleObject::Event { id, .. }) = cx
                .kernel
                .handles
                .get(owner)
                .map_err(Error::Kernel)?
                .copied()
            else {
                return Err(Error::Fatal("audio device event missing"));
            };
            self.change = Some((owner, id));
            id
        };
        rs.copy.handles[0] = Handle(cx.kernel.copy_readable_event(id).map_err(Error::Kernel)?);
        rs.copy.len = 1;
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if let Some((owner, _)) = self.change.take() {
            (self.shared.close)(owner);
        }
    }
}

impl Service for Device {
    fn dispatch(
        &mut self,
        rq: &Request<'_>,
        rs: &mut Response,
        cx: &mut ServiceContext<'_>,
    ) -> Result<(), Error> {
        match rq.command {
            0 | 6 | 14 => {
                let (buffer, pointer) = output(rq);
                let count: i32 = if buffer.size >= 0x100 { 1 } else { 0 };
                if count != 0 {
                    name(buffer, pointer, rs, cx)?;
                }
                write_out(rs, &count.to_le_bytes())
            }
            1 | 7 => {
                let volume = f32::from_bits(u32_arg(rq, 0)?);
                let volume = if volume.is_finite() { volume } else { 0.0 };
                let mut renderers = self
                    .shared
                    .renderers
                    .lock()
                    .map_err(|_| Error::Fatal("audio renderer list poisoned"))?;
                renderers.retain(|weak| weak.strong_count() != 0);
                for runtime in renderers.iter().filter_map(|weak| weak.upgrade()) {
                    runtime.set_volume(volume).map_err(audio_error)?;
                }
                self.shared
                    .volume
                    .store(volume.to_bits(), Ordering::Release);
                Ok(())
            }
            2 | 8 => write_out(
                rs,
                &self.shared.volume.load(Ordering::Acquire).to_le_bytes(),
            ),
            3 | 10 | 13 => {
                let (buffer, pointer) = output(rq);
                name(buffer, pointer, rs, cx)
            }
            5 => write_out(rs, &2i32.to_le_bytes()),
            15 | 17 => {
                u64_arg(rq, 0)?;
                self.event(rs, cx)
            }
            4 | 11 | 12 => self.event(rs, cx),
            16 | 18 => {
                u64_arg(rq, 0)?;
                Ok(())
            }
            19 => {
                crate::read_arg(rq, 0, 1)?;
                Ok(())
            }
            20 | 21 => write_out(rs, &[0]),
            _ => Err(Error::Unimplemented),
        }
    }
}

fn output(rq: &Request<'_>) -> (Buffer, bool) {
    let pointer =
        (rq.b.len == 0 || rq.b.buffers[0].size == 0) && rq.c.len != 0 && rq.c.buffers[0].size != 0;
    if pointer {
        (rq.c.buffers[0], true)
    } else {
        (
            if rq.b.len != 0 {
                rq.b.buffers[0]
            } else {
                Buffer::default()
            },
            false,
        )
    }
}

fn name(
    buffer: Buffer,
    pointer: bool,
    rs: &mut Response,
    cx: &mut ServiceContext<'_>,
) -> Result<(), Error> {
    if buffer.size == 0 {
        return Ok(());
    }
    let size = usize::try_from(buffer.size).map_err(|_| Error::ResourceLimit)?;
    if size > 1024 * 1024 {
        return Err(Error::Malformed("audio device name buffer exceeds limit"));
    }
    let mut bytes = vec![0; size];
    let name = b"AudioTvOutput\0";
    let count = size.min(name.len());
    bytes[..count].copy_from_slice(&name[..count]);
    cx.write_buffer(buffer, &bytes)?;
    if pointer {
        rs.c_out.buffers[0] = buffer;
        rs.c_out.len = 1;
    }
    Ok(())
}
