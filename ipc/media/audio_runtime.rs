//! Real audren services, registered against the process's shared mappings and event queue.

mod device;
mod renderer;
mod renderer_update;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};

use audio::audren::Parameter;
use audio::runtime::Runtime;
use kernel::{EventId, HandleObject};
use memory::AddressSpace;

use crate::{
    Error, Handle, Request, Response, Service, ServiceContext, SessionStore, read_arg, write_out,
};

/// These callbacks must never wait for the kernel lock. The host may try it;
/// contention defers delivery to the kernel owner's serialized unlock handoff.
pub type Signal = Arc<dyn Fn(EventId) + Send + Sync>;
pub type Close = Arc<dyn Fn(kernel::Handle) + Send + Sync>;

struct Shared {
    memory: Arc<Mutex<AddressSpace>>,
    signal: Signal,
    close: Close,
    visibility: audio::CpuVisibility,
    renderers: Mutex<Vec<Weak<Runtime>>>,
    volume: AtomicU32,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AudioServices")
    }
}

pub fn register(
    store: &mut SessionStore,
    memory: Arc<Mutex<AddressSpace>>,
    signal: Signal,
    close: Close,
    visibility: audio::CpuVisibility,
) -> Result<(), Error> {
    let shared = Arc::new(Shared {
        memory,
        signal,
        close,
        visibility,
        renderers: Mutex::new(Vec::new()),
        volume: AtomicU32::new(1f32.to_bits()),
    });
    let user = shared.clone();
    store.register_factory("aud:u", move || Box::new(User(user.clone())))?;
    store.register_factory("audren:u", move || Box::new(Manager(shared.clone())))
}

#[derive(Debug)]
struct User(Arc<Shared>);

impl Service for User {
    fn dispatch(
        &mut self,
        rq: &Request<'_>,
        rs: &mut Response,
        cx: &mut ServiceContext<'_>,
    ) -> Result<(), Error> {
        if rq.command != 2 {
            return Err(Error::Unimplemented);
        }
        let handle = cx.export("audren:u", Box::new(Manager(self.0.clone())))?;
        moved(rs, handle);
        Ok(())
    }
}

#[derive(Debug)]
struct Manager(Arc<Shared>);

impl Service for Manager {
    fn dispatch(
        &mut self,
        rq: &Request<'_>,
        rs: &mut Response,
        cx: &mut ServiceContext<'_>,
    ) -> Result<(), Error> {
        match rq.command {
            0 => {
                let parameter = parameter(rq)?;
                let work = u64_arg(rq, 0x38)?;
                if rq.copy.len == 0 {
                    return Err(Error::Fatal("audren: no transfer memory"));
                }
                let tm = cx.store.transfer_memory(rq.copy.handles[0], cx.kernel)?;
                if tm.size < work {
                    return Err(Error::Fatal("audren: transfer memory too small"));
                }
                let owner = cx.kernel.readable_event(false).map_err(Error::Kernel)?;
                let owner = kernel::Handle::from_raw(owner);
                let Some(HandleObject::Event { id, .. }) = cx
                    .kernel
                    .handles
                    .get(owner)
                    .map_err(Error::Kernel)?
                    .copied()
                else {
                    return Err(Error::Fatal("audren: allocated event missing"));
                };
                let signal = self.0.signal.clone();
                let runtime = match Runtime::open(
                    parameter,
                    audio::GuestMemory::new(self.0.memory.clone())
                        .with_visibility(self.0.visibility.clone()),
                    move || signal(id),
                ) {
                    Ok(runtime) => Arc::new(runtime),
                    Err(error) => {
                        cx.kernel.close_handle(owner);
                        return Err(audio_error(error));
                    }
                };
                let prepared = (|| {
                    runtime
                        .set_volume(f32::from_bits(self.0.volume.load(Ordering::Acquire)))
                        .map_err(audio_error)?;
                    let mut renderers = self
                        .0
                        .renderers
                        .lock()
                        .map_err(|_| Error::Fatal("audio renderer list poisoned"))?;
                    renderers.retain(|weak| weak.strong_count() != 0);
                    renderers.push(Arc::downgrade(&runtime));
                    Ok::<(), Error>(())
                })();
                if let Err(error) = prepared {
                    drop(runtime);
                    (self.0.close)(owner);
                    return Err(error);
                }
                let service =
                    renderer::RendererService::new(self.0.clone(), runtime, parameter, owner, id);
                moved(rs, cx.export("IAudioRenderer", Box::new(service))?);
                Ok(())
            }
            1 => {
                let p = parameter(rq)?;
                if !matches!(p.sample_rate, 32_000 | 48_000) {
                    return Err(Error::Fatal("audren: unsupported output rate"));
                }
                write_out(rs, &0x10000u64.to_le_bytes())
            }
            2 | 4 => {
                moved(
                    rs,
                    cx.export(
                        "IAudioDevice",
                        Box::new(device::Device::new(self.0.clone())),
                    )?,
                );
                Ok(())
            }
            _ => Err(Error::Unimplemented),
        }
    }
}

fn parameter(rq: &Request<'_>) -> Result<Parameter, Error> {
    let bytes = read_arg(rq, 0, 0x34)?;
    let word = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    Ok(Parameter {
        sample_rate: word(0) as i32,
        sample_count: word(4) as i32,
        mix_buffer_count: word(8) as i32,
        submix_count: word(12) as i32,
        voice_count: word(16) as i32,
        sink_count: word(20) as i32,
        effect_count: word(24) as i32,
        performance_frame_count: word(28) as i32,
        voice_drop_enabled: bytes[32],
        unknown: bytes[33],
        rendering_device: bytes[34],
        execution_mode: bytes[35],
        splitter_count: word(36) as i32,
        splitter_destination_count: word(40) as i32,
        external_context_size: word(44),
        revision: word(48),
    })
}

fn moved(rs: &mut Response, handle: Handle) {
    rs.move_handles.handles[rs.move_handles.len as usize] = handle;
    rs.move_handles.len += 1;
}

fn u32_arg(rq: &Request<'_>, offset: u32) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(
        read_arg(rq, offset, 4)?.try_into().unwrap(),
    ))
}

fn u64_arg(rq: &Request<'_>, offset: u32) -> Result<u64, Error> {
    Ok(u64::from_le_bytes(
        read_arg(rq, offset, 8)?.try_into().unwrap(),
    ))
}

fn audio_error(error: audio::Error) -> Error {
    match error {
        audio::Error::Rejected(reason) => Error::Fatal(reason),
        audio::Error::Unimplemented => Error::Unimplemented,
        _ => Error::Fatal("audio renderer failed"),
    }
}
