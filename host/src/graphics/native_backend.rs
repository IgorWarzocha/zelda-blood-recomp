//! Host SDK entry for the native NVN device. This route cannot admit legacy commands.
mod abi {
    //! Fixed NVN SDK device ABI. Builder fields live in guest RAM and survive copies.
    use super::{BootFault, Call, fault};

    pub(super) fn invoke(name: &str, call: &mut Call<'_>) -> Result<bool, BootFault> {
        let [object, arg, arg2] = call.cpu.x[..3].try_into().unwrap();
        let result = match name {
            "nvnDeviceBuilderSetDefaults" => {
                call.write(object, &0u32.to_le_bytes())?;
                None
            }
            "nvnDeviceBuilderSetFlags" => {
                call.write(object, &(arg as u32).to_le_bytes())?;
                None
            }
            "nvnDeviceBuilderGetFlags" => {
                Some(u64::from(u32::from_le_bytes(call.read_array(object)?)))
            }
            "nvnDeviceGetInteger" => {
                // These logical-device properties also work before initialization.
                let value = property(arg as u32).ok_or_else(|| {
                    fault(format_args!(
                        "unknown NVN device property {:#x}",
                        arg as u32
                    ))
                })?;
                call.write(arg2, &value.to_le_bytes())?;
                None
            }
            "nvnDeviceGetCurrentTimestampInNanoseconds" | "nvnDeviceGetTimestampInNanoseconds" => {
                let ticks = if name == "nvnDeviceGetCurrentTimestampInNanoseconds" {
                    crate::ticks::now()
                } else {
                    let data = call.observe_timestamp(arg)?;
                    u64::from_le_bytes(data[8..].try_into().unwrap())
                };
                Some(
                    u64::try_from(u128::from(ticks) * 1_000_000_000 / u128::from(crate::ticks::HZ))
                        .unwrap_or(u64::MAX),
                )
            }
            "nvnDeviceIsExternalDebuggerAttached" => Some(0),
            // NVN allows fast-clear registration to fail; the guest still issues
            // ordinary clears and the native driver chooses its own compression state.
            "nvnDeviceRegisterFastClearColor"
            | "nvnDeviceRegisterFastClearColori"
            | "nvnDeviceRegisterFastClearColorui"
            | "nvnDeviceRegisterFastClearColorIndex"
            | "nvnDeviceRegisterFastClearColoriIndex"
            | "nvnDeviceRegisterFastClearColoruiIndex"
            | "nvnDeviceRegisterFastClearDepth"
            | "nvnDeviceRegisterFastClearStencil" => Some(0),
            _ => return Ok(false),
        };
        if let Some(result) = result {
            call.cpu.x[0] = result;
        }
        Ok(true)
    }

    fn property(selector: u32) -> Option<i32> {
        // NVN 231 property IDs and values from the working game ABI. These describe
        // its logical device, not the Vulkan implementation's numeric enums.
        const VALUES: &[i32] = &[
            231, 40, 14, 65536, 256, 8, 16, 4, 16, 32, 16, 4, 4, 4, 16, 32, 32, 256, 256, 4, 8,
            512, 256, 2, 256, 4096, 131072, 16, 1536, 1024, 64, 1536, 65535, 65535, 65535, 8,
            1048576, 4096, 16, 4096, 1, 1, 1, 262144, 15, 2048, 1, 1, 14, 5, 1, 8, 8, 4, 32, 128,
            32, 128, 65536, 1, 4, 16384, 134217728, 2048, 16384, 16384, 1, 1, 1, 1, 5, 1, 1, 1, 1,
            1, 1, 16, 1024, 32, 4096, 65536, 65536, 256, 16384, 262144, 4096, 1, 4, 2, 0, 4096,
            16384, 4096, 128,
        ];
        if selector == 0x67 {
            Some(256)
        } else {
            VALUES.get(selector as usize).copied()
        }
    }
}
mod buffers {
    //! Buffer wrappers and queries use the buffer directory independently of queue issue.
    use super::{Call, Deferred, Owners};
    use crate::{active, fault::BootFault};

    pub(super) fn invoke(
        cpu: &mut cpu::Cpu,
        owners: &Owners,
        name: &str,
        can_retry: bool,
    ) -> Result<Option<Deferred>, BootFault> {
        if name == "nvnBufferSetDebugLabel" {
            return Ok(None);
        }
        crate::native_threads::with_host_owners(cpu, |cpu| {
            // Pool retirement/remapping retains the original writer. Keep this short
            // read lease through the wrapper transaction, including owner acquisition.
            // A contended writer or directory releases the original vCPU grant.
            let _metadata = match owners.metadata.try_read()? {
                Some(read) => read,
                None => {
                    let workers = active::with_rest(|rest| rest.workers.clone());
                    workers.wait_host_once(cpu, || owners.metadata.read())?
                }
            };
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry,
            };
            owners.buffers.invoke(&mut call, name)?;
            Ok(call.deferred)
        })
    }
}
mod cpu_inputs;
pub(crate) use cpu_inputs::{
    admit_cpu_ranges, admit_cpu_write_ranges, admit_host_cpu_ranges, admit_svc_cpu_ranges,
    observe_cpu_write_admission,
};
mod devices;
mod operand;
mod ownership {
    //! SDK guards drop before any nested wait can restore guest execution.
    use super::GuestDevice;
    use crate::{active, fault::BootFault};
    use std::sync::{Mutex, TryLockError};

    pub(super) fn with_owner<T, S>(
        cpu: &mut cpu::Cpu,
        device: &Mutex<S>,
        what: &'static str,
        body: impl FnOnce(&mut S, &mut cpu::Cpu) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        with_owner_marked(cpu, device, what, |state, cpu, _| body(state, cpu))
    }

    pub(super) fn with_owner_marked<T, S>(
        cpu: &mut cpu::Cpu,
        device: &Mutex<S>,
        what: &'static str,
        body: impl FnOnce(&mut S, &mut cpu::Cpu, bool) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        crate::native_threads::with_host_owners(cpu, |cpu| {
            let poisoned = BootFault::Poisoned { what };
            match device.try_lock() {
                Ok(mut device) => return body(&mut device, cpu, false),
                Err(TryLockError::Poisoned(_)) => return Err(poisoned),
                Err(TryLockError::WouldBlock) => {}
            }
            // Drop the vCPU grant before blocking on the actual SDK owner.
            let mut registers = cpu::Cpu::new();
            registers.x = cpu.x;
            registers.v = cpu.v;
            let workers = active::with_rest(|rest| rest.workers.clone());
            let result = workers.wait_host_once(cpu, || {
                let mut device = device.lock().map_err(|_| poisoned)?;
                body(&mut device, &mut registers, true)
            });
            cpu.x = registers.x;
            cpu.v = registers.v;
            result
        })
    }

    /// Admit both native and exact SDK owners without holding GuestDevice across
    /// contention. Call without another SDK guard. The callback runs exactly once,
    /// after both owners are held, so byte observations and effects are not replayed.
    pub(super) fn with_native_owner<T, S>(
        cpu: &mut cpu::Cpu,
        gpu: &Mutex<GuestDevice>,
        owner: &Mutex<S>,
        what: &'static str,
        body: impl FnOnce(&mut GuestDevice, &mut S, &mut cpu::Cpu, bool) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        let mut body = Some(body);
        let mut waited = false;
        loop {
            let completed = with_owner_marked(cpu, gpu, "native NVN device", |gpu, cpu, _| {
                let mut state = match owner.try_lock() {
                    Ok(state) => state,
                    Err(TryLockError::WouldBlock) => return Ok(None),
                    Err(TryLockError::Poisoned(_)) => return Err(BootFault::Poisoned { what }),
                };
                body.take().expect("one admitted native callback")(gpu, &mut state, cpu, waited)
                    .map(Some)
            })?;
            if let Some(completed) = completed {
                return Ok(completed);
            }
            // Nothing in the callback has run. Keep its original owner identity,
            // release the device, and wait without an enclosing SDK guard.
            with_owner_marked(cpu, owner, what, |_, _, _| Ok(()))?;
            waited = true;
        }
    }
}
use ownership::{with_owner, with_owner_marked};
mod preparation;
pub(in crate::graphics) use preparation::{Counts as PreparationCounts, Preparation};
mod metadata;
mod mutation;
mod submission;
mod texture_initialization {
    //! Texture object lookup ends at command recording or descriptor registration.
    //! Existing consumers own their TextureBinding incarnation. Only packaged
    //! initialization can publish bytes or upload work and needs the metadata lease.
    use super::*;

    pub(super) fn invoke(
        cpu: &mut cpu::Cpu,
        device: &SharedDevice,
        can_retry: bool,
    ) -> Result<Option<Deferred>, BootFault> {
        let builder = guest_memory::UnpackagedTexture::capture(&Call {
            cpu,
            deferred: None,
            can_retry,
        })?;
        let Some(builder) = builder else {
            return mutation::invoke(
                cpu,
                device,
                Owner::Resource,
                "nvnTextureInitialize",
                can_retry,
            );
        };
        // Consume the exact builder whose missing package was established above.
        // Pool selection, liveness, layout validation and object publication remain
        // under GuestDevice, while older commands retain their original bindings.
        admit(
            cpu,
            &device.gpu,
            "native NVN device",
            can_retry,
            |gpu, call| builder.initialize(&mut gpu.resources, &mut gpu.device, call),
        )
    }
}
pub(super) use operand::try_lock_publication;
pub(crate) use operand::try_zero_pair;
pub(crate) use submission::Worker as SubmissionWorker;
pub(crate) mod recorder_service;
mod recording;
mod route;

use super::{
    fault, guest_commands, guest_memory, guest_shaders, native_scene, native_window, read, write,
};
use crate::{active, fault::BootFault};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::Instant;

pub(super) use devices::{DeviceModes, DeviceRef};
pub(super) use route::{Owner, ProcMeta, SpecialProc, proc_meta};

pub(crate) type SharedDevice = Arc<Owners>;

pub(crate) struct Owners {
    gpu: Mutex<GuestDevice>,
    buffers: guest_memory::BufferObjects,
    recorders: Arc<Mutex<guest_commands::Recorders>>,
    lists: guest_commands::ListMap,
    device_abi: devices::SharedDevices,
    sealing: nvn::Sealing,
    programs: guest_shaders::SharedPrograms,
    descriptor_objects: guest_memory::DescriptorObjects,
    // The preparation worker owns the metadata read lease from accepted
    // reservation through realization. Visibility and queue progress stay free.
    submissions: std::sync::OnceLock<submission::Inbox>,
    metadata: Arc<metadata::Metadata>,
    admitting: Mutex<()>,
    recorder_operations: std::sync::OnceLock<Arc<recorder_service::Operations>>,
}

impl Owners {
    pub(super) fn open(cache: &std::path::Path) -> Result<SharedDevice, BootFault> {
        let gpu = GuestDevice::open(cache)?;
        let lists = gpu.commands.recorders.lock().unwrap().lists.clone();
        Ok(Arc::new(Self {
            buffers: gpu.resources.buffer_objects(),
            recorders: gpu.commands.recorders.clone(),
            lists,
            device_abi: gpu.device_abi.shared(),
            sealing: gpu.device.sealing(),
            programs: gpu.shaders.shared_programs(),
            descriptor_objects: gpu.resources.descriptor_objects(),
            gpu: Mutex::new(gpu),
            submissions: std::sync::OnceLock::new(),
            metadata: Arc::default(),
            admitting: Mutex::new(()),
            recorder_operations: std::sync::OnceLock::new(),
        }))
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
        self.resources.drain_pending_alias_retires();
        let handled = match owner {
            Owner::DeviceObject => self.device_abi.invoke(name, call)?,
            Owner::Command => guest_commands::invoke(self, call, name)?,
            Owner::Resource => guest_memory::invoke(self, call, name)?,
            Owner::Shader => guest_shaders::invoke(self, call, name)?,
            Owner::Window => native_window::invoke(self, call, name)?,
            Owner::Unsupported => false,
            Owner::Device
            | Owner::Sampler
            | Owner::StateObject
            | Owner::ResourceAbi
            | Owner::BufferObject
            | Owner::Recorder
            | Owner::NativeRecorder => {
                unreachable!("independently owned NVN callback cannot use generic dispatch")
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
    pub(super) fn can_retry(&self) -> bool {
        self.can_retry
    }

    pub(crate) fn read(&self, address: u64, size: usize) -> Result<Vec<u8>, BootFault> {
        read(address, size)
    }

    pub(crate) fn read_into(&self, address: u64, dst: &mut [u8]) -> Result<(), BootFault> {
        with_memory(|space| space.read(memory::GuestAddr::new(address), dst))
    }

    pub(crate) fn read_array<const N: usize>(&self, address: u64) -> Result<[u8; N], BootFault> {
        let mut bytes = [0; N];
        with_memory(|space| space.read(memory::GuestAddr::new(address), &mut bytes))?;
        Ok(bytes)
    }

    pub(crate) fn write(&self, address: u64, bytes: &[u8]) -> Result<(), BootFault> {
        write(address, bytes)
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

    /// Concurrent present callers may consume the slot again before this
    /// caller reenters SDK ownership. Recheck only untouched admission.
    pub(super) fn defer_present_credit(
        &mut self,
        body: impl FnMut() -> Result<Option<Option<u64>>, BootFault> + 'static,
    ) -> Result<(), BootFault> {
        self.defer(Deferred::Poll {
            body: Box::new(body),
            deadline: None,
            retry: true,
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

pub(super) fn invoke(meta: &'static ProcMeta, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    let _call =
        platform::frame_trace::Interval::begin("nvn_sdk", format_args!("name={}", meta.name));
    invoke_checked(meta, cpu).map_err(|error| match error {
        BootFault::Graphics { detail } => BootFault::Graphics {
            detail: format!(
                "nvn::{}, lr={:#x}, x0..x7={:#x?}: {detail}",
                meta.name,
                cpu.x[30],
                &cpu.x[..8],
            ),
        },
        other => other,
    })
}

fn invoke_checked(meta: &'static ProcMeta, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    let owner = meta.owner;
    let name = meta.name;
    cpu_inputs::prepare_sdk(cpu, meta.sdk_input)?;
    if matches!(
        owner,
        Owner::Device | Owner::Sampler | Owner::StateObject | Owner::ResourceAbi
    ) {
        let mut call = Call {
            cpu,
            deferred: None,
            can_retry: false,
        };
        let handled = match owner {
            Owner::Device => abi::invoke(name, &mut call)?,
            Owner::Sampler => guest_shaders::invoke_sampler(&mut call, name)?,
            Owner::StateObject => guest_commands::invoke_state_object(&mut call, name)?,
            Owner::ResourceAbi => guest_memory::invoke_abi(&mut call, name)?,
            _ => unreachable!(),
        };
        return handled.then_some(()).ok_or_else(unsupported);
    }
    if matches!(owner, Owner::Unsupported) {
        return Err(unsupported());
    }
    let device = active::with_rest(|rest| rest.native_graphics.clone());
    if meta.special == SpecialProc::QueueSubmitCommands {
        let address = cpu.x[0];
        let selected = guest_commands::Prepared::select(
            &device.lists,
            &Call {
                cpu,
                deferred: None,
                can_retry: false,
            },
        )?;
        // Resolving a GPU-guarded operand may require the device worker.
        // Retain the selected lists but hold neither SDK owner while reading.
        let prepared = selected.snapshot(&mut Call {
            cpu,
            deferred: None,
            can_retry: false,
        })?;
        return submission::accept(cpu, &device, prepared, address);
    }
    if matches!(
        name,
        "nvnMemoryPoolFlushMappedRange"
            | "nvnMemoryPoolInvalidateMappedRange"
            | "nvnBufferFlushMappedRange"
            | "nvnBufferInvalidateMappedRange"
    ) {
        let handled = crate::native_threads::with_host_owners(cpu, |cpu| {
            let _metadata = match device.metadata.try_read()? {
                Some(read) => read,
                None => {
                    let workers = active::with_rest(|rest| rest.workers.clone());
                    workers.wait_host_once(cpu, || device.metadata.read())?
                }
            };
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry: false,
            };
            device.buffers.try_mapped_range(&mut call, name)
        })?;
        if handled {
            return Ok(());
        }
    }
    let mut retry = false;
    loop {
        let deferred = if matches!(owner, Owner::Recorder) {
            recording::invoke(cpu, &device, meta, !retry)?
        } else if matches!(owner, Owner::NativeRecorder) {
            recording::invoke_native(cpu, &device, meta, !retry)?
        } else if matches!(owner, Owner::BufferObject) {
            buffers::invoke(cpu, &device, name, !retry)?
        } else if meta.special == SpecialProc::TextureInitialize {
            texture_initialization::invoke(cpu, &device, !retry)?
        } else if meta.mutation_required {
            mutation::invoke(cpu, &device, owner, name, !retry)?
        } else {
            admit(
                cpu,
                &device.gpu,
                "native NVN device",
                !retry,
                |gpu, call| gpu.dispatch(owner, name, call),
            )?
        };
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

#[track_caller]
pub(super) fn publish_native_cpu_range(address: u64, size: u64) -> Result<(), BootFault> {
    let (space, device) =
        active::with_rest(|rest| (rest.space.clone(), rest.native_graphics.clone()));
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
    owner: &SharedDevice,
) -> Result<std::sync::MutexGuard<'_, GuestDevice>, BootFault> {
    owner.gpu.lock().map_err(|_| BootFault::Poisoned {
        what: "native NVN device",
    })
}

/// Trace only contention: normal preparation boundaries keep the original owner.
pub(in crate::graphics) fn lock_preparation_device<'a>(
    owner: &'a SharedDevice,
    role: &'static str,
) -> Result<std::sync::MutexGuard<'a, GuestDevice>, BootFault> {
    if !platform::frame_trace::event_enabled("nvn_preparation_owner_wait") {
        return lock_device(owner);
    }
    match owner.gpu.try_lock() {
        Ok(guest) => Ok(guest),
        Err(TryLockError::Poisoned(_)) => Err(BootFault::Poisoned {
            what: "native NVN device",
        }),
        Err(TryLockError::WouldBlock) => {
            let _span = platform::frame_trace::Span::begin(
                "nvn_preparation_owner_wait",
                format_args!("role={role}"),
            );
            lock_device(owner)
        }
    }
}

fn admit<S>(
    cpu: &mut cpu::Cpu,
    owner: &Mutex<S>,
    what: &'static str,
    can_retry: bool,
    dispatch: impl FnOnce(&mut S, &mut Call<'_>) -> Result<(), BootFault>,
) -> Result<Option<Deferred>, BootFault> {
    with_owner(cpu, owner, what, |state, cpu| {
        let mut call = Call {
            cpu,
            deferred: None,
            can_retry,
        };
        dispatch(state, &mut call)?;
        Ok(call.deferred)
    })
}
