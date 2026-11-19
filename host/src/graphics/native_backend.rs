//! Host SDK entry for the native NVN device. This route cannot admit legacy commands.
mod abi;
mod devices;
mod route;

use super::{
    fault, guest_commands, guest_memory, guest_shaders, native_scene, native_window, read, write,
};
use crate::{active, fault::BootFault};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::Instant;

pub(super) use devices::{DeviceModes, DeviceRef};
pub(super) use route::{Owner, owner};

pub(crate) type SharedDevice = Arc<Mutex<GuestDevice>>;

#[derive(Clone, Copy)]
pub(crate) enum Selection {
    Native,
    Legacy,
}

impl Selection {
    pub(crate) fn configured() -> Result<Self, BootFault> {
        match std::env::var("ZELDA_NVN_BACKEND") {
            Ok(name) if name == "nvn" => Ok(Self::Native),
            Ok(name) if name == "nvn-old" => Ok(Self::Legacy),
            Err(std::env::VarError::NotPresent) => Ok(Self::Legacy),
            _ => Err(BootFault::Graphics {
                detail: "ZELDA_NVN_BACKEND must be nvn or nvn-old".into(),
            }),
        }
    }
}

pub(crate) struct GuestDevice {
    pub(crate) device: nvn::Device,
    pub(super) renderer: vk::GameRenderer,
    pub(super) device_abi: devices::Devices,
    pub(super) resources: guest_memory::Resources,
    pub(super) commands: guest_commands::State,
    pub(super) shaders: guest_shaders::State,
    pub(super) window: native_window::State,
    pub(super) scene: Option<native_scene::State>,
}

impl GuestDevice {
    pub(super) fn open(cache: &std::path::Path) -> Result<Self, BootFault> {
        let renderer = native_window::open_renderer(cache)?;
        let mut device =
            nvn::Device::on_renderer(&renderer).map_err(|error| BootFault::Graphics {
                detail: format!("nvn device creation: {error}"),
            })?;
        device
            .set_timestamp_clock(crate::ticks::now, crate::ticks::HZ)
            .map_err(fault)?;
        eprintln!(
            "graphics: guest NVN backend = nvn; renderer = vk::GameRenderer; GPU = {}; retained native commands, no old NVN replay",
            device.name(),
        );
        Ok(Self {
            device,
            renderer,
            device_abi: Default::default(),
            resources: Default::default(),
            commands: Default::default(),
            shaders: Default::default(),
            window: Default::default(),
            scene: None,
        })
    }

    fn dispatch(&mut self, owner: Owner, name: &str, call: &mut Call<'_>) -> Result<(), BootFault> {
        let handled = match owner {
            Owner::DeviceObject => self.device_abi.invoke(name, call)?,
            Owner::Command => guest_commands::invoke(self, call, name)?,
            Owner::Resource => guest_memory::invoke(self, call, name)?,
            Owner::Shader => guest_shaders::invoke(self, call, name)?,
            Owner::Window => native_window::invoke(self, call, name)?,
            Owner::Unsupported => false,
            Owner::Device | Owner::Sampler | Owner::StateObject => {
                unreachable!("CPU-only NVN device ABI does not use graphics ownership")
            }
        };
        handled.then_some(()).ok_or_else(unsupported)
    }
}

pub(crate) struct Call<'a> {
    pub(crate) cpu: &'a mut cpu::Cpu,
    deferred: Option<Deferred>,
    can_retry: bool,
}

enum Deferred {
    Callback {
        address: u64,
        args: Vec<u64>,
        retry: bool,
    },
    Host {
        body: Box<dyn FnOnce() -> Result<Option<u64>, BootFault>>,
        retry: bool,
    },
    Poll {
        body: Box<dyn FnMut() -> Result<Option<Option<u64>>, BootFault>>,
        deadline: Option<Instant>,
        retry: bool,
    },
}

impl Call<'_> {
    pub(crate) fn read(&self, address: u64, size: usize) -> Result<Vec<u8>, BootFault> {
        read(address, size)
    }

    pub(crate) fn read_array<const N: usize>(&self, address: u64) -> Result<[u8; N], BootFault> {
        let mut bytes = [0; N];
        with_memory(|space| space.read(memory::GuestAddr::new(address), &mut bytes))?;
        Ok(bytes)
    }

    /// A device ABI call with no native owner lock may admit its CPU operand
    /// only if the checked ordinary read found a GPU-owned page.
    fn observe_array<const N: usize>(&mut self, address: u64) -> Result<[u8; N], BootFault> {
        let size = N as u64;
        let ready = with_memory(|space| {
            let mut bytes = [0; N];
            match space.read(memory::GuestAddr::new(address), &mut bytes) {
                Ok(()) => Ok(Some(bytes)),
                Err(memory::Error::Host { .. })
                    if space
                        .cpu_guard()
                        .is_some_and(|guard| guard.overlaps(address, size)) =>
                {
                    // Decide admission while the failing read still owns
                    // AddressSpace. A concurrent publisher cannot turn it
                    // into a spurious memory fault before the decision.
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })?;
        if let Some(bytes) = ready {
            return Ok(bytes);
        }
        let workers = active::with_rest(|rest| rest.workers.clone());
        workers.wait_host_once(self.cpu, || publish_native_cpu_range(address, size))?;
        self.read_array(address)
    }

    pub(crate) fn write(&self, address: u64, bytes: &[u8]) -> Result<(), BootFault> {
        write(address, bytes)
    }

    pub(crate) fn atomic_load_u32(&self, address: u64) -> Result<u32, BootFault> {
        with_memory(|space| space.atomic_load_u32(memory::GuestAddr::new(address)))
    }

    pub(crate) fn atomic_store_u32(&self, address: u64, value: u32) -> Result<(), BootFault> {
        with_memory(|space| space.atomic_store_u32(memory::GuestAddr::new(address), value))
    }

    pub(crate) fn atomic_add_u32(&self, address: u64, value: u32) -> Result<u32, BootFault> {
        with_memory(|space| space.atomic_add_u32(memory::GuestAddr::new(address), value))
    }

    pub(crate) fn defer_callback(&mut self, address: u64, args: Vec<u64>) -> Result<(), BootFault> {
        self.defer(Deferred::Callback {
            address,
            args,
            retry: false,
        })
    }

    pub(crate) fn defer_retry(&mut self, address: u64, args: Vec<u64>) -> Result<(), BootFault> {
        if !self.can_retry {
            return Err(fault("guest callback did not satisfy NVN retry"));
        }
        self.defer(Deferred::Callback {
            address,
            args,
            retry: true,
        })
    }

    /// Execute a loan or producer-specific wait without a guest core or SDK lock.
    /// A returned scalar is committed to x0 after the wait completes.
    pub(crate) fn defer_host(
        &mut self,
        body: impl FnOnce() -> Result<Option<u64>, BootFault> + 'static,
    ) -> Result<(), BootFault> {
        self.defer(Deferred::Host {
            body: Box::new(body),
            retry: false,
        })
    }

    /// Preserve the original register file and re-run admission once, before
    /// any SDK mutation. Useful when publication owns a detached readback.
    pub(crate) fn defer_host_retry(
        &mut self,
        body: impl FnOnce() -> Result<(), BootFault> + 'static,
    ) -> Result<(), BootFault> {
        if !self.can_retry {
            return Err(fault("native host wait did not satisfy NVN retry"));
        }
        self.defer(Deferred::Host {
            body: Box::new(move || body().map(|()| None)),
            retry: true,
        })
    }

    /// Poll a retained issue or completion receipt without a vCPU grant or
    /// device lock. The predicate decides the SDK result at deadline expiry.
    /// Retry is only for admission that has not mutated guest or queue state.
    pub(crate) fn defer_poll(
        &mut self,
        body: impl FnMut() -> Result<Option<Option<u64>>, BootFault> + 'static,
        deadline: Option<Instant>,
        retry: bool,
    ) -> Result<(), BootFault> {
        if retry && !self.can_retry {
            return Err(fault("native issue wait did not satisfy NVN retry"));
        }
        self.defer(Deferred::Poll {
            body: Box::new(body),
            deadline,
            retry,
        })
    }

    fn defer(&mut self, op: Deferred) -> Result<(), BootFault> {
        if self.deferred.is_some() {
            return Err(fault("multiple native NVN continuations"));
        }
        self.deferred = Some(op);
        Ok(())
    }
}

fn with_memory<T>(
    body: impl FnOnce(&mut memory::AddressSpace) -> Result<T, memory::Error>,
) -> Result<T, BootFault> {
    active::with_space(body).map_err(|detail| BootFault::Memory { detail })
}

pub(super) fn invoke(owner: Owner, name: &str, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    let _call = platform::frame_trace::Interval::begin("nvn_sdk", format_args!("name={name}"));
    let args: [u64; 8] = cpu.x[..8].try_into().unwrap();
    let lr = cpu.x[30];
    invoke_checked(owner, name, cpu).map_err(|error| match error {
        BootFault::Graphics { detail } => BootFault::Graphics {
            detail: format!("nvn::{name}, lr={lr:#x}, x0..x7={args:#x?}: {detail}"),
        },
        other => other,
    })
}

fn invoke_checked(owner: Owner, name: &str, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    if matches!(owner, Owner::Device | Owner::Sampler | Owner::StateObject) {
        let mut call = Call {
            cpu,
            deferred: None,
            can_retry: false,
        };
        let handled = match owner {
            Owner::Device => abi::invoke(name, &mut call)?,
            Owner::Sampler => guest_shaders::invoke_sampler(&mut call, name)?,
            Owner::StateObject => guest_commands::invoke_state_object(&mut call, name)?,
            _ => unreachable!(),
        };
        return handled.then_some(()).ok_or_else(unsupported);
    }
    if matches!(owner, Owner::Unsupported) {
        return Err(unsupported());
    }
    let device = active::with_rest(|rest| rest.native_graphics.clone())
        .ok_or_else(|| fault("native callback registered without native NVN device"))?;
    let mut retry = false;
    loop {
        let deferred = with_device(cpu, &device, |device, cpu| {
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry: !retry,
            };
            device.dispatch(owner, name, &mut call)?;
            Ok(call.deferred)
        })?;
        match deferred {
            None => return Ok(()),
            Some(Deferred::Callback {
                address,
                args,
                retry: again,
            }) => {
                let (x, v) = (cpu.x, cpu.v);
                crate::enter::call_guest(cpu, address, &args)?;
                // NVN's callback calling convention is not the outer SDK call's.
                cpu.x = x;
                cpu.v = v;
                if !again {
                    return Ok(());
                }
                retry = true;
            }
            Some(Deferred::Host { body, retry: again }) => {
                let workers = active::with_rest(|rest| rest.workers.clone());
                if let Some(result) = workers.wait_host_once(cpu, body)? {
                    cpu.x[0] = result;
                }
                if !again {
                    return Ok(());
                }
                retry = true;
            }
            Some(Deferred::Poll {
                body,
                deadline,
                retry: again,
            }) => {
                let workers = active::with_rest(|rest| rest.workers.clone());
                let result = workers.wait_host_notified(cpu, deadline, body)?;
                if !again {
                    if let Some(result) = result {
                        cpu.x[0] = result;
                    }
                    return Ok(());
                }
                retry = true;
            }
        }
    }
}

fn unsupported() -> BootFault {
    BootFault::Graphics {
        detail: "unsupported native NVN operation".into(),
    }
}

pub(super) fn publish_native_cpu_range(address: u64, size: u64) -> Result<(), BootFault> {
    let (space, native) =
        active::with_rest(|rest| (rest.space.clone(), rest.native_graphics.clone()));
    let device = native.ok_or_else(|| fault("no native NVN device for CPU publication"))?;
    let work = {
        let mut guest = lock_device(&device)?;
        let GuestDevice {
            resources, device, ..
        } = &mut *guest;
        resources.begin_cpu_range(device, &space, address, size)?
    };
    if let Some(work) = work {
        guest_memory::Resources::finish_cpu_publication(work, &device, &space, address, size)?;
    }
    Ok(())
}

pub(super) fn lock_device(
    owner: &Mutex<GuestDevice>,
) -> Result<std::sync::MutexGuard<'_, GuestDevice>, BootFault> {
    owner.lock().map_err(|_| BootFault::Poisoned {
        what: "native NVN device",
    })
}

fn with_device<T>(
    cpu: &mut cpu::Cpu,
    device: &Mutex<GuestDevice>,
    body: impl FnOnce(&mut GuestDevice, &mut cpu::Cpu) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    let poisoned = BootFault::Poisoned {
        what: "native NVN device",
    };
    match device.try_lock() {
        Ok(mut device) => return body(&mut device, cpu),
        Err(TryLockError::Poisoned(_)) => return Err(poisoned),
        Err(TryLockError::WouldBlock) => {}
    }
    // Only the mutable NVN device domain contends; VI and SDK procedure
    // lookup do not share its mutex. Drop the vCPU grant before blocking.
    let mut registers = cpu::Cpu::new();
    registers.x = cpu.x;
    registers.v = cpu.v;
    let workers = active::with_rest(|rest| rest.workers.clone());
    let result = workers.wait_host_once(cpu, || {
        let mut device = device.lock().map_err(|_| poisoned)?;
        body(&mut device, &mut registers)
    });
    cpu.x = registers.x;
    cpu.v = registers.v;
    result
}
