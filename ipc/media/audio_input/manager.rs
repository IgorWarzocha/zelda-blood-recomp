use super::*;
use audio::input::{Parameters, devices, resolve, virtual_id};

#[derive(Debug)]
pub(super) struct Manager(pub Arc<Shared>);
impl Service for Manager {
    fn dispatch(
        &mut self,
        rq: &Request<'_>,
        rs: &mut Response,
        cx: &mut ServiceContext<'_>,
    ) -> Result<(), Error> {
        match rq.command {
            800 => result(rs, self.0.engage(word(rq, 0)?, false, 0)),
            700 => {
                if word(rq, 4)? != 2 {
                    return result(rs, Err(Code::UNSUPPORTED));
                }
                let Some(name) = name(rq, cx, 255)? else {
                    return result(rs, Err(Code::BAD_ARGUMENT));
                };
                let Some(device) = virtual_id(&name) else {
                    return result(rs, Err(Code::BAD_ARGUMENT));
                };
                result(rs, self.0.engage(word(rq, 0)?, true, device))
            }
            0 | 100 => {
                let kind = word(rq, if rq.command == 0 { 4 } else { 0 })?;
                let buffer = output(rq, rs);
                if buffer.size > 64 * 1024 * 1024 || buffer.addr.checked_add(buffer.size).is_none()
                {
                    return Err(Error::ResourceLimit);
                }
                let mut count = 0u32;
                if kind != 2 {
                    result(rs, Err(Code::UNSUPPORTED))?;
                } else {
                    match devices() {
                        Err(code) => result(rs, Err(code))?,
                        Ok(list) => {
                            // Cap allocations while allowing a large caller-provided descriptor.
                            let capacity = (buffer.size / 256).min(list.len() as u64) as usize;
                            let take = if rq.command == 100 {
                                capacity.min(1)
                            } else {
                                capacity
                            };
                            for (index, device) in list.iter().take(take).enumerate() {
                                let mut bytes = [0; 256];
                                bytes[..device.name.len()].copy_from_slice(device.name.as_bytes());
                                cx.write_buffer(
                                    Buffer {
                                        addr: buffer.addr + index as u64 * 256,
                                        size: 256,
                                        index: 0,
                                    },
                                    &bytes,
                                )?;
                                count += 1;
                            }
                            // C clears the complete descriptor, including unused entries.
                            let mut offset = count as u64 * 256;
                            let zeros = [0u8; 4096];
                            while offset < buffer.size {
                                let n = (buffer.size - offset).min(zeros.len() as u64);
                                cx.write_buffer(
                                    Buffer {
                                        addr: buffer
                                            .addr
                                            .checked_add(offset)
                                            .ok_or(Error::ResourceLimit)?,
                                        size: n,
                                        index: 0,
                                    },
                                    &zeros[..n as usize],
                                )?;
                                offset += n;
                            }
                            if rq.command == 100 && count == 0 {
                                result(rs, Err(Code::NOT_FOUND))?;
                            }
                        }
                    }
                }
                if rq.command == 0 {
                    crate::write_out(rs, &count.to_le_bytes())?;
                }
                Ok(())
            }
            200 | 300 | 401 => {
                let Some(name) = name(rq, cx, 256)? else {
                    return result(rs, Err(Code::BAD_ARGUMENT));
                };
                let Some(device) = virtual_id(&name) else {
                    return result(rs, Err(Code::NOT_FOUND));
                };
                if let Err(code) = resolve(device) {
                    return result(rs, Err(code));
                }
                if rq.command == 300 {
                    let p = Parameters {
                        format: word(rq, 0)?,
                        channels: word(rq, 4)?,
                        rate: word(rq, 8)?,
                        frames: 0,
                        prefill: 0,
                        flags: 0,
                    };
                    return result(
                        rs,
                        if p.supported() && word(rq, 12)? == 2 {
                            Ok(())
                        } else {
                            Err(Code::UNSUPPORTED)
                        },
                    );
                }
                if rq.command == 401 {
                    let buffer = output(rq, rs);
                    if word(rq, 0)? != 2 {
                        return result(rs, Err(Code::UNSUPPORTED));
                    }
                    if buffer.size < 0x228 {
                        return result(rs, Err(Code::BUFFER_TOO_SMALL));
                    }
                    let mut bytes = [0u8; 0x228];
                    bytes[..name.len()].copy_from_slice(name.as_bytes());
                    bytes[0x110..0x110 + name.len()].copy_from_slice(name.as_bytes());
                    for (offset, value) in [
                        (0x100, 3u32),
                        (0x104, 2),
                        (0x108, 1),
                        (0x10c, 48000),
                        (0x220, device),
                    ] {
                        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                    }
                    cx.write_buffer(buffer, &bytes)?;
                }
                Ok(())
            }
            _ => unknown(rs, "IAudioVirtualInputDeviceManager", rq.command),
        }
    }
}
