use super::*;
use audio::input::Parameters;
use kernel::EventId;

pub(super) struct Stream {
    pub shared: Arc<Shared>,
    pub capture: Option<Arc<Capture>>,
    pub state_owner: kernel::Handle,
    pub data_owner: kernel::Handle,
    pub state_event: EventId,
    pub data_event: EventId,
}
impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IAudioInputStream")
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        // Registry holds weak references. Worker joins before its events are released.
        drop(self.capture.take());
        (self.shared.close)(self.state_owner);
        (self.shared.close)(self.data_owner);
    }
}
impl Service for Stream {
    fn dispatch(
        &mut self,
        rq: &Request<'_>,
        rs: &mut Response,
        cx: &mut ServiceContext<'_>,
    ) -> Result<(), Error> {
        let capture = self
            .capture
            .as_ref()
            .ok_or(Error::Fatal("microphone stream destroyed"))?;
        match rq.command {
            0 => result(
                rs,
                capture.open(Parameters {
                    format: word(rq, 0)?,
                    channels: word(rq, 4)?,
                    rate: word(rq, 8)?,
                    frames: word(rq, 12)?,
                    prefill: word(rq, 16)?,
                    flags: word(rq, 20)?,
                }),
            ),
            1 => result(rs, capture.close()),
            2 => match capture.phase() {
                Ok(value) => crate::write_out(rs, &value.to_le_bytes()),
                Err(code) => result(rs, Err(code)),
            },
            3 => match capture.gain() {
                Ok(value) => crate::write_out(rs, &value.to_le_bytes()),
                Err(code) => result(rs, Err(code)),
            },
            4 => result(
                rs,
                capture.set_gain(f32::from_bits(word(rq, 0)?), wide(rq, 8)? as i64),
            ),
            5 => copy_event(rs, cx, self.state_event),
            6 => Ok(()), // Only the client owns its readable copy.
            7 => {
                if let Err(code) = capture.data_event(word(rq, 0)?, word(rq, 4)?) {
                    return result(rs, Err(code));
                }
                copy_event(rs, cx, self.data_event)
            }
            8 => result(rs, capture.clear_data_event()),
            9..=11 => result(rs, Err(Code::UNSUPPORTED)),
            12 => {
                let buffer = input(rq);
                if buffer.size > 255 {
                    return result(rs, Err(Code::BAD_ARGUMENT));
                }
                cx.read_buffer(buffer, 255)?;
                Ok(())
            }
            _ => unknown(rs, "IAudioInputStream", rq.command),
        }
    }
}
fn copy_event(rs: &mut Response, cx: &mut ServiceContext<'_>, event: EventId) -> Result<(), Error> {
    let handle = cx
        .kernel
        .copy_readable_event(event)
        .map_err(Error::Kernel)?;
    rs.copy.handles[rs.copy.len as usize] = Handle(handle);
    rs.copy.len += 1;
    Ok(())
}
