use super::*;
use kernel::{EventId, HandleObject};

#[derive(Debug)]
pub(super) struct User(pub Arc<Shared>);
impl Service for User {
    fn dispatch(
        &mut self,
        rq: &Request<'_>,
        rs: &mut Response,
        cx: &mut ServiceContext<'_>,
    ) -> Result<(), Error> {
        match rq.command {
            2 | 3 => {
                let buffer = input(rq);
                if buffer.size % 4 != 0 {
                    return result(rs, Err(Code::BAD_ARGUMENT));
                }
                let bytes = cx.read_buffer(buffer, 64 * 1024 * 1024)?;
                for id in bytes.chunks_exact(4) {
                    if let Err(code) = self.0.engage(
                        u32::from_le_bytes(id.try_into().unwrap()),
                        rq.command == 2,
                        0,
                    ) {
                        return result(rs, Err(code));
                    }
                }
                Ok(())
            }
            1 => {
                let device = word(rq, 0)?;
                if word(rq, 4)? != 2 {
                    return result(rs, Err(Code::UNSUPPORTED));
                }
                let base = wide(rq, 16)?;
                let bytes = wide(rq, 24)?;
                let mut registry = self
                    .0
                    .registry
                    .lock()
                    .map_err(|_| Error::Fatal("microphone registry poisoned"))?;
                registry
                    .streams
                    .retain(|(_, weak)| weak.strong_count() != 0);
                if registry.streams.len() >= audio::input::MAX_INPUTS {
                    return result(rs, Err(Code::OUT_OF_RESOURCE));
                }
                let id = registry.next;
                let Some(next) = id.checked_add(1) else {
                    return result(rs, Err(Code::OUT_OF_RESOURCE));
                };
                let (state_owner, state_event) = event(cx)?;
                let (data_owner, data_event) = match event(cx) {
                    Ok(pair) => pair,
                    Err(error) => {
                        (self.0.close)(state_owner);
                        return Err(error);
                    }
                };
                let signal = self.0.signal.clone();
                let data_signal = self.0.signal.clone();
                let capture = match Capture::new(
                    self.0.memory.clone(),
                    base,
                    bytes,
                    device,
                    self.0.permission.clone(),
                    Arc::new(move || signal(state_event)),
                    Arc::new(move || data_signal(data_event)),
                ) {
                    Ok(capture) => Arc::new(capture),
                    Err(code) => {
                        (self.0.close)(state_owner);
                        (self.0.close)(data_owner);
                        return result(rs, Err(code));
                    }
                };
                registry.next = next;
                registry.streams.push((id, Arc::downgrade(&capture)));
                drop(registry);
                let service = stream::Stream {
                    shared: self.0.clone(),
                    capture: Some(capture),
                    state_owner,
                    data_owner,
                    state_event,
                    data_event,
                };
                let handle = cx.export("IAudioInputStream", Box::new(service))?;
                crate::write_out(rs, &id.to_le_bytes())?;
                moved(rs, handle);
                Ok(())
            }
            _ => unknown(rs, "IAudioInputUserSession", rq.command),
        }
    }
}
fn event(cx: &mut ServiceContext<'_>) -> Result<(kernel::Handle, EventId), Error> {
    let owner = kernel::Handle::from_raw(cx.kernel.readable_event(false).map_err(Error::Kernel)?);
    match cx
        .kernel
        .handles
        .get(owner)
        .map_err(Error::Kernel)?
        .copied()
    {
        Some(HandleObject::Event { id, .. }) => Ok((owner, id)),
        _ => Err(Error::Fatal("microphone event missing")),
    }
}
