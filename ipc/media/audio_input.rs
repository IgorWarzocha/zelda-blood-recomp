//! Switch 2 auddmg/audsmx services; capture is denied unless explicitly consented.
mod manager;
mod session;
mod stream;

pub use super::audio_runtime::{Close, Signal};
use crate::{
    Buffer, BufferList, Error, Handle, Request, Response, Service, ServiceContext, SessionStore,
};
use audio::input::{Capture, ResultCode as Code};
use memory::AddressSpace;
use std::sync::{Arc, Mutex, Weak, atomic::AtomicBool};

struct Registry {
    next: u32,
    streams: Vec<(u32, Weak<Capture>)>,
}
struct Shared {
    memory: Arc<Mutex<AddressSpace>>,
    signal: Signal,
    close: Close,
    permission: Arc<AtomicBool>,
    registry: Mutex<Registry>,
}
impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AudioInputServices")
    }
}
/// Opens no microphone. Physical capture remains denied through this entry point.
pub fn register(
    store: &mut SessionStore,
    memory: Arc<Mutex<AddressSpace>>,
    signal: Signal,
    close: Close,
) -> Result<(), Error> {
    register_with_permission(
        store,
        memory,
        signal,
        close,
        Arc::new(AtomicBool::new(false)),
    )
}
/// Only the host's explicit consent UI may set `permission`; no environment bypass.
/// Revocation closes existing devices at the next worker tick (at most 5 ms).
pub fn register_with_permission(
    store: &mut SessionStore,
    memory: Arc<Mutex<AddressSpace>>,
    signal: Signal,
    close: Close,
    permission: Arc<AtomicBool>,
) -> Result<(), Error> {
    let shared = Arc::new(Shared {
        memory,
        signal,
        close,
        permission,
        registry: Mutex::new(Registry {
            next: 1,
            streams: Vec::new(),
        }),
    });
    let manager = shared.clone();
    store.register_factory("auddmg:u", move || {
        Box::new(Factory(manager.clone(), false))
    })?;
    store.register_factory("audsmx:u", move || Box::new(Factory(shared.clone(), true)))
}
#[derive(Debug)]
struct Factory(Arc<Shared>, bool);
impl Service for Factory {
    fn dispatch(
        &mut self,
        rq: &Request<'_>,
        rs: &mut Response,
        cx: &mut ServiceContext<'_>,
    ) -> Result<(), Error> {
        if rq.command != 0 {
            return unknown(rs, "audio input factory", rq.command);
        }
        let (name, object): (_, Box<dyn Service>) = if self.1 {
            (
                "IAudioInputUserSession",
                Box::new(session::User(self.0.clone())),
            )
        } else {
            (
                "IAudioVirtualInputDeviceManager",
                Box::new(manager::Manager(self.0.clone())),
            )
        };
        moved(rs, cx.export(name, object)?);
        Ok(())
    }
}
impl Shared {
    fn engage(&self, id: u32, start: bool, device: u32) -> audio::input::Result<()> {
        let capture = self
            .registry
            .lock()
            .map_err(|_| Code::FAILED)?
            .streams
            .iter()
            .find(|(key, _)| *key == id)
            .and_then(|(_, weak)| weak.upgrade())
            .ok_or(Code::NOT_FOUND)?;
        capture.engage(start, device)
    }
}
fn result(rs: &mut Response, value: audio::input::Result<()>) -> Result<(), Error> {
    if let Err(code) = value {
        rs.result = crate::ResultCode(code.value());
    }
    Ok(())
}
fn unknown(rs: &mut Response, service: &str, command: u32) -> Result<(), Error> {
    eprintln!("{service}: unsupported command {command}");
    rs.result = crate::ResultCode::UNKNOWN_COMMAND;
    Ok(())
}
fn moved(rs: &mut Response, handle: Handle) {
    rs.move_handles.handles[rs.move_handles.len as usize] = handle;
    rs.move_handles.len += 1;
}
fn word(rq: &Request<'_>, offset: u32) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(
        crate::read_arg(rq, offset, 4)?.try_into().unwrap(),
    ))
}
fn wide(rq: &Request<'_>, offset: u32) -> Result<u64, Error> {
    Ok(u64::from_le_bytes(
        crate::read_arg(rq, offset, 8)?.try_into().unwrap(),
    ))
}
fn pick(a: &BufferList, b: &BufferList) -> Buffer {
    if a.len > 0 && a.buffers[0].size > 0 {
        a.buffers[0]
    } else if b.len > 0 {
        b.buffers[0]
    } else {
        Buffer::default()
    }
}
fn input(rq: &Request<'_>) -> Buffer {
    pick(&rq.a, &rq.x)
}
fn output(rq: &Request<'_>, rs: &mut Response) -> Buffer {
    let mut buffer = pick(&rq.b, &rq.c);
    if (rq.b.len == 0 || rq.b.buffers[0].size == 0) && buffer.size > 0 {
        buffer.index = 0;
        rs.c_out.buffers[rs.c_out.len as usize] = buffer;
        rs.c_out.len += 1;
    }
    buffer
}
fn name(rq: &Request<'_>, cx: &ServiceContext<'_>, max: usize) -> Result<Option<String>, Error> {
    let buffer = input(rq);
    if buffer.size == 0 || buffer.size > max as u64 {
        return Ok(None);
    }
    let bytes = cx.read_buffer(buffer, max)?;
    let n = bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(bytes.len().min(255));
    Ok(std::str::from_utf8(&bytes[..n]).ok().map(str::to_owned))
}
