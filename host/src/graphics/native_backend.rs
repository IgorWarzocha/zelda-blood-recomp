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
                    let data: [u8; 16] = call.read_array(arg)?;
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
    use super::{Call, Deferred, Owners, guest_memory::BufferOp};
    use crate::{active, fault::BootFault};

    #[inline]
    pub(super) fn invoke_op(
        cpu: &mut cpu::Cpu,
        owners: &Owners,
        op: BufferOp,
        can_retry: bool,
    ) -> Result<Option<Deferred>, BootFault> {
        // Pool retirement/remapping retains the original writer. Keep this short
        // read lease through the wrapper transaction; uncontended fast path stays
        // completely lock-free on this thread's cache-line-padded metadata shard.
        if let Some(_metadata) = owners.metadata.try_read_ref()? {
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry,
            };
            owners.buffers.invoke_op(&mut call, op)?;
            return Ok(call.deferred);
        }
        invoke_op_contended(cpu, owners, op, can_retry)
    }

    #[cold]
    #[inline(never)]
    fn invoke_op_contended(
        cpu: &mut cpu::Cpu,
        owners: &Owners,
        op: BufferOp,
        can_retry: bool,
    ) -> Result<Option<Deferred>, BootFault> {
        crate::native_threads::with_host_owners(cpu, |cpu| {
            let _metadata = {
                let workers = active::with_rest(|rest| rest.workers.clone());
                workers.wait_host_once(cpu, || owners.metadata.read())?
            };
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry,
            };
            owners.buffers.invoke_op(&mut call, op)?;
            Ok(call.deferred)
        })
    }
}
mod textures {
    //! Texture queries and finalization touch only the shared `TextureObjects`
    //! RwLock and guest memory, completely off `owners.gpu`.
    use super::{Call, Deferred, Owners};
    use crate::fault::BootFault;

    pub(super) fn invoke(
        cpu: &mut cpu::Cpu,
        owners: &Owners,
        name: &str,
        can_retry: bool,
    ) -> Result<Option<Deferred>, BootFault> {
        if name == "nvnTextureSetDebugLabel" {
            return Ok(None);
        }
        let mut call = Call {
            cpu,
            deferred: None,
            can_retry,
        };
        owners.textures.invoke(&mut call, name)?;
        Ok(call.deferred)
    }
}
mod descriptors {
    //! Descriptor pool wrappers and registrations use the independent `Descriptors`
    //! Mutex + `TextureObjects`/`PoolObjects` mirrors off `owners.gpu`.
    //! Virtual-pool registrations fall back to `owners.gpu` after dropping the read lease.
    use super::{Call, Deferred, Owner, Owners, admit_gpu};
    use crate::{active, fault::BootFault};

    pub(super) fn invoke(
        cpu: &mut cpu::Cpu,
        owners: &Owners,
        name: &str,
        can_retry: bool,
    ) -> Result<Option<Deferred>, BootFault> {
        if matches!(
            name,
            "nvnTexturePoolSetDebugLabel" | "nvnSamplerPoolSetDebugLabel"
        ) {
            return Ok(None);
        }
        if matches!(
            name,
            "nvnTexturePoolGetMemoryPool"
                | "nvnTexturePoolGetMemoryOffset"
                | "nvnTexturePoolGetSize"
                | "nvnSamplerPoolGetMemoryPool"
                | "nvnSamplerPoolGetMemoryOffset"
                | "nvnSamplerPoolGetSize"
        ) {
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry,
            };
            let handled =
                owners
                    .descriptors
                    .try_invoke(&owners.pools, &owners.textures, &mut call, name)?;
            debug_assert!(handled);
            return Ok(call.deferred);
        }
        let fast = if let Some(_metadata) = owners.metadata.try_read_ref()? {
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry,
            };
            let handled =
                owners
                    .descriptors
                    .try_invoke(&owners.pools, &owners.textures, &mut call, name)?;
            handled.then_some(call.deferred)
        } else {
            crate::native_threads::with_host_owners(cpu, |cpu| {
                let _metadata = {
                    let workers = active::with_rest(|rest| rest.workers.clone());
                    workers.wait_host_once(cpu, || owners.metadata.read())?
                };
                let mut call = Call {
                    cpu,
                    deferred: None,
                    can_retry,
                };
                let handled = owners.descriptors.try_invoke(
                    &owners.pools,
                    &owners.textures,
                    &mut call,
                    name,
                )?;
                Ok(handled.then_some(call.deferred))
            })?
        };
        match fast {
            Some(deferred) => Ok(deferred),
            None => admit_gpu(cpu, owners, can_retry, |gpu, call| {
                gpu.dispatch(Owner::Resource, name, call)
            }),
        }
    }
}
mod devices;
mod ownership {
    //! SDK guards drop before any nested wait can restore guest execution.
    use super::{GuestDevice, Owners};
    use crate::{active, fault::BootFault};
    use std::sync::{
        Condvar, Mutex, MutexGuard, TryLockError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    };
    use std::time::Duration;

    #[derive(Default)]
    pub(super) struct GpuFairness {
        waiters: AtomicUsize,
        turns: AtomicU64,
        worker_yielding: AtomicBool,
        handoff: (Mutex<()>, Condvar),
    }

    struct WaiterGuard<'a> {
        fairness: &'a GpuFairness,
        acquired: bool,
    }

    impl Drop for WaiterGuard<'_> {
        fn drop(&mut self) {
            self.fairness.waiters.fetch_sub(1, Ordering::Release);
            if self.acquired {
                self.fairness.turns.fetch_add(1, Ordering::Release);
            }
            if self.fairness.worker_yielding.load(Ordering::Acquire) {
                let _guard = self
                    .fairness
                    .handoff
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                self.fairness.handoff.1.notify_all();
            }
        }
    }

    impl GpuFairness {
        #[inline]
        pub(super) fn has_waiters(&self) -> bool {
            self.waiters.load(Ordering::Acquire) != 0
        }

        pub(super) fn lock<'a>(
            &'a self,
            gpu: &'a Mutex<GuestDevice>,
        ) -> Result<MutexGuard<'a, GuestDevice>, BootFault> {
            let poisoned = BootFault::Poisoned {
                what: "native NVN device",
            };
            match gpu.try_lock() {
                Ok(guard) => Ok(guard),
                Err(TryLockError::Poisoned(_)) => Err(poisoned),
                Err(TryLockError::WouldBlock) => {
                    self.waiters.fetch_add(1, Ordering::Release);
                    let mut guard = WaiterGuard {
                        fairness: self,
                        acquired: false,
                    };
                    let locked = gpu.lock().map_err(|_| poisoned)?;
                    guard.acquired = true;
                    drop(guard);
                    Ok(locked)
                }
            }
        }

        pub(super) fn yield_to_waiters(&self) {
            if !self.has_waiters() {
                return;
            }
            let turn = self.turns.load(Ordering::Acquire);
            self.worker_yielding.store(true, Ordering::Release);
            let guard = self.handoff.0.lock().unwrap_or_else(|e| e.into_inner());
            if self.has_waiters() && self.turns.load(Ordering::Acquire) == turn {
                let _ = self
                    .handoff
                    .1
                    .wait_timeout(guard, Duration::from_micros(50));
            } else {
                drop(guard);
            }
            self.worker_yielding.store(false, Ordering::Release);
        }
    }

    pub(in crate::graphics) fn with_owner_marked<T, S>(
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

    pub(super) fn with_gpu_marked<T>(
        cpu: &mut cpu::Cpu,
        owners: &Owners,
        body: impl FnOnce(&mut GuestDevice, &mut cpu::Cpu, bool) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        crate::native_threads::with_host_owners(cpu, |cpu| {
            let poisoned = BootFault::Poisoned {
                what: "native NVN device",
            };
            match owners.gpu.try_lock() {
                Ok(mut device) => return body(&mut device, cpu, false),
                Err(TryLockError::Poisoned(_)) => return Err(poisoned),
                Err(TryLockError::WouldBlock) => {}
            }
            let mut registers = cpu::Cpu::new();
            registers.x = cpu.x;
            registers.v = cpu.v;
            let workers = active::with_rest(|rest| rest.workers.clone());
            let result = workers.wait_host_once(cpu, || {
                let mut device = owners.gpu_fairness.lock(&owners.gpu)?;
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
        owners: &Owners,
        owner: &Mutex<S>,
        what: &'static str,
        body: impl FnOnce(&mut GuestDevice, &mut S, &mut cpu::Cpu, bool) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        let mut body = Some(body);
        let mut waited = false;
        loop {
            let completed = with_gpu_marked(cpu, owners, |gpu, cpu, _| {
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
use ownership::{GpuFairness, with_gpu_marked};
pub(in crate::graphics) use ownership::with_owner_marked;
pub(in crate::graphics) type Preparation = nvn::Device;
mod metadata;
mod mutation;
mod texture_initialization {
    //! Texture object lookup ends at command recording or descriptor registration.
    //! Existing consumers own their TextureBinding incarnation. Only packaged
    //! initialization can publish bytes or upload work and needs the metadata lease.
    use super::*;

    pub(super) fn invoke(
        cpu: &mut cpu::Cpu,
        device: &Owners,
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
        // Unpackaged initialization reads only PoolObjects and publishes to
        // TextureObjects under a short metadata read lease, off owners.gpu.
        if let Some(_metadata) = device.metadata.try_read_ref()? {
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry,
            };
            builder.initialize_shared(&device.pools, &device.textures, &mut call)?;
            return Ok(call.deferred);
        }
        crate::native_threads::with_host_owners(cpu, |cpu| {
            let _metadata = {
                let workers = active::with_rest(|rest| rest.workers.clone());
                workers.wait_host_once(cpu, || device.metadata.read())?
            };
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry,
            };
            builder.initialize_shared(&device.pools, &device.textures, &mut call)?;
            Ok(call.deferred)
        })
    }
}
pub(crate) mod recorder_service;

mod route {
    use super::{guest_commands, guest_memory, mutation};

    #[derive(Clone, Copy)]
    pub(crate) enum Owner {
        Device,
        DeviceObject,
        Command,
        Recorder,
        NativeRecorder,
        StateObject,
        Resource,
        ResourceAbi,
        BufferObject,
        TextureObject,
        DescriptorPool,
        Shader,
        Sampler,
        Window,
        Unsupported,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum SpecialProc {
        None,
        QueueSubmitCommands,
        QueuePresentTexture,
        MappedRange,
        FastEvent,
        TextureInitialize,
        DeviceFinalizeCommandHandle,
        CommandBufferInitialize,
        CallOrCopyCommands,
    }

    #[derive(Clone, Copy)]
    pub(crate) struct ProcMeta {
        pub name: &'static str,
        pub owner: Owner,
        pub mutation_required: bool,
        pub special: SpecialProc,
        pub abi_op: guest_memory::ResourceAbiOp,
        pub buffer_op: Option<guest_memory::BufferOp>,
        pub state_op: Option<guest_commands::StateObjectOp>,
        pub local_op: guest_commands::LocalOp,
        pub recorder_resources: bool,
        pub recorder_event: bool,
        pub recorder_texture: bool,
        pub recorder_transfer: bool,
        pub scalar: Option<guest_commands::ScalarOperation>,
    }

    pub(crate) const fn proc_meta(name: &'static str) -> ProcMeta {
        let owner = owner(name);
        let special = match name.as_bytes() {
            b"nvnQueueSubmitCommands" => SpecialProc::QueueSubmitCommands,
            b"nvnQueuePresentTexture" => SpecialProc::QueuePresentTexture,
            b"nvnMemoryPoolFlushMappedRange"
            | b"nvnMemoryPoolInvalidateMappedRange"
            | b"nvnBufferFlushMappedRange"
            | b"nvnBufferInvalidateMappedRange" => SpecialProc::MappedRange,
            b"nvnEventBuilderSetDefaults"
            | b"nvnEventBuilderSetStorage"
            | b"nvnEventBuilderGetMemoryPool"
            | b"nvnEventBuilderGetMemoryOffset"
            | b"nvnEventBuilderGetStorage"
            | b"nvnEventGetMemoryPool"
            | b"nvnEventGetMemoryOffset"
            | b"nvnEventGetValue"
            | b"nvnEventSignal" => SpecialProc::FastEvent,
            b"nvnTextureInitialize" => SpecialProc::TextureInitialize,
            b"nvnDeviceFinalizeCommandHandle" => SpecialProc::DeviceFinalizeCommandHandle,
            b"nvnCommandBufferInitialize" => SpecialProc::CommandBufferInitialize,
            b"nvnCommandBufferCallCommands" | b"nvnCommandBufferCopyCommands" => {
                SpecialProc::CallOrCopyCommands
            }
            _ => SpecialProc::None,
        };
        ProcMeta {
            name,
            owner,
            mutation_required: mutation::required(owner, name),
            special,
            abi_op: match owner {
                Owner::ResourceAbi => guest_memory::classify_abi(name),
                _ => guest_memory::ResourceAbiOp::Unknown,
            },
            buffer_op: match owner {
                Owner::BufferObject => guest_memory::BufferOp::named(name),
                _ => None,
            },
            state_op: match owner {
                Owner::StateObject => guest_commands::StateObjectOp::named(name),
                _ => None,
            },
            local_op: match owner {
                Owner::Recorder => guest_commands::LocalOp::named(name),
                _ => guest_commands::LocalOp::Other,
            },
            recorder_resources: guest_commands::RecorderResources::owns(name),
            recorder_event: guest_commands::RecorderEvent::owns(name),
            recorder_texture: guest_commands::RecorderOwner::owns_texture(name),
            recorder_transfer: guest_commands::RecorderOwner::owns_transfer(name),
            scalar: guest_commands::ScalarOperation::named(name),
        }
    }

    pub(crate) const fn owner(name: &str) -> Owner {
        let name = name.as_bytes();
        match name {
            b"nvnQueuePresentTexture" => return Owner::Window,
            b"nvnBufferInitialize"
            | b"nvnBufferFinalize"
            | b"nvnBufferGetAddress"
            | b"nvnBufferMap"
            | b"nvnBufferGetSize"
            | b"nvnBufferGetMemoryPool"
            | b"nvnBufferGetMemoryOffset"
            | b"nvnBufferGetDebugID"
            | b"nvnBufferSetDebugLabel" => return Owner::BufferObject,
            b"nvnTextureFinalize" | b"nvnTextureSetDebugLabel" | b"nvnTextureCompare" => {
                return Owner::TextureObject;
            }
            b"nvnMemoryPoolGetSize" | b"nvnMemoryPoolGetBufferAddress" | b"nvnMemoryPoolGetFlags" => {
                return Owner::ResourceAbi;
            }
            b"nvnCommandBufferClearColor"
            | b"nvnCommandBufferClearColori"
            | b"nvnCommandBufferClearColorui"
            | b"nvnCommandBufferClearDepthStencil"
            | b"nvnCommandBufferDispatchCompute"
            | b"nvnCommandBufferDispatchComputeIndirect"
            | b"nvnCommandBufferDrawArrays"
            | b"nvnCommandBufferDrawArraysInstanced"
            | b"nvnCommandBufferDrawElements"
            | b"nvnCommandBufferDrawElementsBaseVertex"
            | b"nvnCommandBufferDrawElementsInstanced"
            | b"nvnCommandBufferDrawArraysIndirect"
            | b"nvnCommandBufferDrawElementsIndirect"
            | b"nvnCommandBufferDrawMeshTasks"
            | b"nvnCommandBufferDrawMeshTasks3D"
            | b"nvnCommandBufferDrawMeshTasksIndirect"
            | b"nvnCommandBufferDrawMeshTasks3DIndirect" => return Owner::Recorder,
            b"nvnDeviceFinalizeCommandHandle"
            | b"nvnCommandBufferShadingRateImagePalette"
            | b"nvnCommandBufferBarrier"
            | b"nvnCommandBufferBeginRecording"
            | b"nvnCommandBufferEndRecording"
            | b"nvnCommandBufferCallCommands"
            | b"nvnCommandBufferCopyCommands"
            | b"nvnCommandBufferAddCommandMemory"
            | b"nvnCommandBufferAddControlMemory"
            | b"nvnCommandBufferFinalize"
            | b"nvnCommandBufferIsRecording" => return Owner::Recorder,
            b"nvnCommandBufferBindProgram"
            | b"nvnCommandBufferSetTexturePool"
            | b"nvnCommandBufferSetSamplerPool"
            | b"nvnCommandBufferSetRecordingMode"
            | b"nvnCommandBufferSetShaderScratchMemory"
            | b"nvnCommandBufferSetComputeOverlapMode"
            | b"nvnCommandBufferSetComputeWorkloadPriority"
            | b"nvnCommandBufferSetConservativeRasterEnable"
            | b"nvnCommandBufferSetConservativeRasterDilate"
            | b"nvnCommandBufferResetCounter"
            | b"nvnCommandBufferReportCounter" => return Owner::Recorder,
            b"nvnCommandBufferBindShadingRateImage" | b"nvnCommandBufferSetRenderTargets" => {
                return Owner::NativeRecorder;
            }
            b"nvnDeviceInitialize"
            | b"nvnDeviceFinalize"
            | b"nvnDeviceGetFlags"
            | b"nvnDeviceGetWindowOriginMode"
            | b"nvnDeviceGetDepthMode"
            | b"nvnDeviceSetWindowOriginMode"
            | b"nvnDeviceSetDepthMode"
            | b"nvnDeviceInstallDebugCallback" => return Owner::DeviceObject,
            b"nvnDeviceGetImageHandle"
            | b"nvnDeviceGetSeparateSamplerHandle"
            | b"nvnDeviceGetSeparateTextureHandle"
            | b"nvnDeviceGetTexelFetchHandle"
            | b"nvnDeviceGetTextureHandle" => return Owner::Sampler,
            _ => {}
        }
        if prefix(name, b"nvnCommandBufferBind")
            || prefix(name, b"nvnCommandBufferSet")
            || prefix(name, b"nvnCommandBufferGet")
            || prefix(name, b"nvnCommandBufferPush")
        {
            Owner::Recorder
        } else if prefix(name, b"nvnDevice") {
            Owner::Device
        } else if prefix(name, b"nvnWindow") {
            Owner::Window
        } else if prefix(name, b"nvnCommandBuffer") {
            Owner::NativeRecorder
        } else if prefix(name, b"nvnQueue") || prefix(name, b"nvnSync") || prefix(name, b"nvnEvent") {
            Owner::Command
        } else if prefix(name, b"nvnBlendState")
            || prefix(name, b"nvnChannelMaskState")
            || prefix(name, b"nvnColorState")
            || prefix(name, b"nvnDepthStencilState")
            || prefix(name, b"nvnMultisampleState")
            || prefix(name, b"nvnPolygonState")
            || prefix(name, b"nvnVertexAttribState")
            || prefix(name, b"nvnVertexStreamState")
        {
            Owner::StateObject
        } else if prefix(name, b"nvnMemoryPoolBuilder")
            || prefix(name, b"nvnBufferBuilder")
            || prefix(name, b"nvnTextureView")
            || prefix(name, b"nvnTextureBuilder")
        {
            Owner::ResourceAbi
        } else if prefix(name, b"nvnTexturePool") || prefix(name, b"nvnSamplerPool") {
            Owner::DescriptorPool
        } else if prefix(name, b"nvnTextureGet") {
            Owner::TextureObject
        } else if prefix(name, b"nvnMemoryPool")
            || prefix(name, b"nvnBuffer")
            || prefix(name, b"nvnTexture")
        {
            Owner::Resource
        } else if prefix(name, b"nvnProgram") {
            Owner::Shader
        } else if prefix(name, b"nvnSampler") {
            Owner::Sampler
        } else {
            Owner::Unsupported
        }
    }

    pub(super) const fn prefix(name: &[u8], start: &[u8]) -> bool {
        if start.len() > name.len() {
            return false;
        }
        let mut index = 0;
        while index < start.len() {
            if name[index] != start[index] {
                return false;
            }
            index += 1;
        }
        true
    }
}

mod recording {
    use super::{
        Call, Deferred, Owners, ProcMeta, SpecialProc, guest_commands, ownership::with_native_owner,
        with_owner_marked,
    };
    use crate::fault::BootFault;
    use std::sync::Arc;

    fn select(
        cpu: &mut cpu::Cpu,
        owners: &Owners,
        can_retry: bool,
    ) -> Result<(Arc<guest_commands::RecorderOwner>, bool), BootFault> {
        let address = cpu.x[0];
        if let Some(recorder) = guest_commands::cached_recorder(&owners.recorders, address) {
            return Ok((recorder, true));
        }
        let recorder = with_owner_marked(
            cpu,
            &owners.recorders,
            "NVN recorder registry",
            |book, _, waited| book.recorder(address, waited),
        )?;
        let _ = can_retry;
        guest_commands::retain_recorder(&owners.recorders, address, &recorder);
        Ok((recorder, false))
    }

    pub(super) fn invoke_native(
        cpu: &mut cpu::Cpu,
        owners: &Owners,
        meta: &'static ProcMeta,
        can_retry: bool,
    ) -> Result<Option<Deferred>, BootFault> {
        if meta.special == SpecialProc::CommandBufferInitialize {
            let device_ref = super::devices::lookup_shared(&owners.device_abi, cpu.x[1])?;
            return with_owner_marked(
                cpu,
                &owners.recorders,
                "NVN recorder registry",
                |book, cpu, waited| {
                    let mut call = Call {
                        cpu,
                        deferred: None,
                        can_retry,
                    };
                    guest_commands::initialize_native_shared(device_ref, book, &mut call, waited)?;
                    Ok(call.deferred)
                },
            );
        }
        if meta.recorder_event {
            let event = guest_commands::RecorderEvent::capture_shared(
                &owners.events,
                &Call {
                    cpu,
                    deferred: None,
                    can_retry,
                },
                meta.name,
            )?;
            let (recorder, hit) = select(cpu, owners, can_retry)?;
            return with_owner_marked(
                cpu,
                recorder.state(),
                "NVN command buffer",
                |state, cpu, waited| {
                    state.note_local(waited, hit);
                    let mut call = Call {
                        cpu,
                        deferred: None,
                        can_retry,
                    };
                    guest_commands::record_event(state, &mut call, event)?;
                    Ok(call.deferred)
                },
            );
        }
        if meta.recorder_texture {
            let (recorder, hit) = select(cpu, owners, can_retry)?;
            return with_owner_marked(
                cpu,
                recorder.state(),
                "NVN command buffer",
                |state, cpu, waited| {
                    state.note_local(waited, hit);
                    let mut call = Call {
                        cpu,
                        deferred: None,
                        can_retry,
                    };
                    state.record_texture(&owners.textures, &mut call, meta.name)?;
                    Ok(call.deferred)
                },
            );
        }
        if meta.recorder_transfer {
            let (recorder, hit) = select(cpu, owners, can_retry)?;
            return with_owner_marked(
                cpu,
                recorder.state(),
                "NVN command buffer",
                |state, cpu, waited| {
                    state.note_local(waited, hit);
                    let mut call = Call {
                        cpu,
                        deferred: None,
                        can_retry,
                    };
                    state.record_transfer(&mut call, meta.name)?;
                    Ok(call.deferred)
                },
            );
        }
        let event = guest_commands::RecorderEvent::empty();
        let (recorder, hit) = select(cpu, owners, can_retry)?;
        with_native_owner(
            cpu,
            owners,
            recorder.state(),
            "NVN command buffer",
            |gpu, state, cpu, waited| {
                state.note_native(waited, hit);
                let mut call = Call {
                    cpu,
                    deferred: None,
                    can_retry,
                };
                if !guest_commands::record_native(gpu, state, &mut call, meta.name, event)? {
                    return Err(super::unsupported());
                }
                Ok(call.deferred)
            },
        )
    }

    pub(super) fn invoke(
        cpu: &mut cpu::Cpu,
        owners: &Owners,
        meta: &'static ProcMeta,
        can_retry: bool,
    ) -> Result<Option<Deferred>, BootFault> {
        if meta.special == SpecialProc::DeviceFinalizeCommandHandle {
            let handle = cpu.x[1];
            let retired = with_owner_marked(
                cpu,
                &owners.recorders,
                "NVN recorder registry",
                |book, _, waited| {
                    book.note_registry(waited);
                    book.finalize_handle(handle)
                },
            )?;
            drop(retired);
            return Ok(None);
        }
        let (recorder, hit) = select(cpu, owners, can_retry)?;
        if meta.recorder_resources {
            let inputs = guest_commands::RecorderResources::capture_shared(
                &owners.buffers,
                &owners.programs,
                &owners.descriptor_objects,
                &cpu.x,
                meta.name,
            );
            return with_owner_marked(
                cpu,
                recorder.state(),
                "NVN command buffer",
                |state, cpu, waited| {
                    state.note_local(waited, hit);
                    let mut call = Call {
                        cpu,
                        deferred: None,
                        can_retry,
                    };
                    inputs.record(state, &mut call)?;
                    Ok(call.deferred)
                },
            );
        }
        with_owner_marked(
            cpu,
            recorder.state(),
            "NVN command buffer",
            |state, cpu, waited| {
                state.note_local(waited, hit);
                let mut call = Call {
                    cpu,
                    deferred: None,
                    can_retry,
                };
                guest_commands::record_local(
                    state,
                    &owners.recorders,
                    &owners.lists,
                    &recorder,
                    &mut call,
                    meta.name,
                    meta.scalar,
                    meta.local_op,
                )?;
                Ok(call.deferred)
            },
        )
    }
}

pub(in crate::graphics) use super::{
    fault, guest_commands, guest_memory, guest_shaders, native_scene, native_window, read,
    write as write_guest,
};
use super::write;
use crate::{active, fault::BootFault};
use std::sync::{
    Arc, Mutex, TryLockError,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Instant;

pub(super) use devices::{DeviceModes, DeviceRef};
pub(super) use route::{Owner, ProcMeta, SpecialProc, proc_meta};

pub(crate) type SharedDevice = Arc<Owners>;

pub(crate) struct Owners {
    gpu: Mutex<GuestDevice>,
    gpu_fairness: GpuFairness,
    pools: guest_memory::PoolObjects,
    buffers: guest_memory::BufferObjects,
    textures: guest_memory::TextureObjects,
    descriptors: guest_memory::Descriptors,
    recorders: Arc<Mutex<guest_commands::Recorders>>,
    lists: guest_commands::ListMap,
    events: guest_commands::SharedEvents,
    queue_wake: Arc<crate::native_threads::Wake>,
    present_inbox: guest_commands::PresentInbox,
    windows: native_window::SharedWindows,
    present_pending: Arc<AtomicUsize>,
    device_abi: devices::SharedDevices,
    programs: guest_shaders::SharedPrograms,
    descriptor_objects: guest_memory::DescriptorObjects,
    metadata: Arc<metadata::Metadata>,
    admitting: Mutex<()>,
    recorder_operations: std::sync::OnceLock<Arc<recorder_service::Operations>>,
}

impl Owners {
    pub(super) fn open(cache: &std::path::Path) -> Result<SharedDevice, BootFault> {
        let gpu = GuestDevice::open(cache)?;
        let lists = gpu.commands.recorders.lock().unwrap().lists.clone();
        Ok(Arc::new(Self {
            pools: gpu.resources.pool_objects(),
            buffers: gpu.resources.buffer_objects(),
            textures: gpu.resources.texture_objects(),
            descriptors: gpu.resources.descriptors(),
            recorders: gpu.commands.recorders.clone(),
            lists,
            events: gpu.commands.shared_events.clone(),
            queue_wake: gpu.commands.wake_handle(),
            present_inbox: gpu.commands.present_inbox.clone(),
            windows: gpu.window.shared_windows(),
            present_pending: gpu.window.present_pending(),
            device_abi: gpu.device_abi.shared(),
            programs: gpu.shaders.shared_programs(),
            descriptor_objects: gpu.resources.descriptor_objects(),
            gpu: Mutex::new(gpu),
            gpu_fairness: GpuFairness::default(),
            metadata: Arc::default(),
            admitting: Mutex::new(()),
            recorder_operations: std::sync::OnceLock::new(),
        }))
    }

    pub(in crate::graphics) fn has_gpu_waiters(&self) -> bool {
        self.gpu_fairness.has_waiters()
    }

    pub(in crate::graphics) fn yield_to_gpu_waiters(&self) {
        self.gpu_fairness.yield_to_waiters();
    }
}

pub(crate) struct GuestDevice {
    pub(crate) device: nvn::Device,
    pub(super) renderer: vk::GameRenderer,
    pub(super) device_abi: devices::Devices,
    pub(super) resources: guest_memory::Resources,
    pub(super) commands: guest_commands::State,
    pub(super) shaders: Arc<guest_shaders::State>,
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
            Owner::Device
            | Owner::Sampler
            | Owner::StateObject
            | Owner::ResourceAbi
            | Owner::BufferObject
            | Owner::TextureObject
            | Owner::DescriptorPool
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
        active::read_guest(address, dst).map_err(|detail| BootFault::Memory { detail })
    }

    pub(crate) fn read_array<const N: usize>(&self, address: u64) -> Result<[u8; N], BootFault> {
        let mut bytes = [0; N];
        active::read_guest(address, &mut bytes).map_err(|detail| BootFault::Memory { detail })?;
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

#[inline]
fn sdk_trace_configured() -> bool {
    static CONFIGURED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CONFIGURED.get_or_init(platform::frame_trace::configured)
}

pub(super) fn entry(meta: &'static ProcMeta, cpu: *mut cpu::Cpu) {
    super::run(cpu, |cpu| invoke(meta, cpu));
}

pub(super) fn invoke(meta: &'static ProcMeta, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    let result = if sdk_trace_configured() {
        let _call =
            platform::frame_trace::Interval::begin("nvn_sdk", format_args!("name={}", meta.name));
        invoke_checked(meta, cpu)
    } else {
        invoke_checked(meta, cpu)
    };
    if let Err(error) = result {
        return Err(format_sdk_error(meta.name, cpu, error));
    }
    Ok(())
}

#[cold]
#[inline(never)]
fn format_sdk_error(name: &'static str, cpu: &cpu::Cpu, error: BootFault) -> BootFault {
    match error {
        BootFault::Graphics { detail } => BootFault::Graphics {
            detail: format!(
                "nvn::{}, lr={:#x}, x0..x7={:#x?}: {detail}",
                name,
                cpu.x[30],
                &cpu.x[..8],
            ),
        },
        other => other,
    }
}

fn invoke_checked(meta: &'static ProcMeta, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    let owner = meta.owner;
    let name = meta.name;
    match owner {
        Owner::ResourceAbi => {
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry: false,
            };
            return guest_memory::invoke_abi_op(&mut call, meta.abi_op, name)?
                .then_some(())
                .ok_or_else(unsupported);
        }
        Owner::BufferObject => {
            if let Some(op) = meta.buffer_op {
                return match op {
                    guest_memory::BufferOp::SetDebugLabel => Ok(()),
                    guest_memory::BufferOp::Finalize => write(cpu.x[0], &[0; 4]),
                    _ => {
                        // SAFETY: `Owners` heap allocation outlives the active `Boot` frame.
                        let device = unsafe { &*active::native_graphics_ptr() };
                        let deferred = buffers::invoke_op(cpu, device, op, true)?;
                        debug_assert!(deferred.is_none());
                        Ok(())
                    }
                };
            }
        }
        Owner::Recorder => {
            // SAFETY: `Owners` heap allocation outlives the active `Boot` frame.
            let device = unsafe { &*active::native_graphics_ptr() };
            let Some(deferred) = recording::invoke(cpu, device, meta, true)? else {
                return Ok(());
            };
            return finish_deferred(meta, cpu, device, deferred);
        }
        Owner::StateObject => {
            let Some(op) = meta.state_op else {
                return Err(unsupported());
            };
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry: false,
            };
            return guest_commands::invoke_state_object_op(&mut call, op);
        }
        Owner::Device => {
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry: false,
            };
            return abi::invoke(name, &mut call)?
                .then_some(())
                .ok_or_else(unsupported);
        }
        Owner::Sampler => {
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry: false,
            };
            return guest_shaders::invoke_sampler(&mut call, name)?
                .then_some(())
                .ok_or_else(unsupported);
        }
        Owner::Unsupported => return Err(unsupported()),
        _ => {}
    }
    // SAFETY: `Owners` heap allocation outlives the active `Boot` frame.
    let device = unsafe { &*active::native_graphics_ptr() };
    match meta.special {
        SpecialProc::QueueSubmitCommands => {
            let address = cpu.x[0];
            let (selected, deferred) = guest_commands::submit_shared(
                &device.lists,
                &Call {
                    cpu,
                    deferred: None,
                    can_retry: false,
                },
            )?;
            with_gpu_marked(cpu, device, |guest, _, _| {
                guest_commands::enqueue_submit(guest, address, selected, deferred)
            })?;
            return Ok(());
        }
        SpecialProc::MappedRange => {
            let handled = if let Some(_metadata) = device.metadata.try_read_ref()? {
                let mut call = Call {
                    cpu,
                    deferred: None,
                    can_retry: false,
                };
                device.buffers.try_mapped_range(&mut call, name)?
            } else {
                crate::native_threads::with_host_owners(cpu, |cpu| {
                    let _metadata = {
                        let workers = active::with_rest(|rest| rest.workers.clone());
                        workers.wait_host_once(cpu, || device.metadata.read())?
                    };
                    let mut call = Call {
                        cpu,
                        deferred: None,
                        can_retry: false,
                    };
                    device.buffers.try_mapped_range(&mut call, name)
                })?
            };
            if handled {
                return Ok(());
            }
        }
        SpecialProc::FastEvent => {
            let handled = if let Some(_metadata) = device.metadata.try_read_ref()? {
                let mut call = Call {
                    cpu,
                    deferred: None,
                    can_retry: false,
                };
                guest_commands::try_fast_event(&device.events, &device.queue_wake, &mut call, name)?
            } else {
                crate::native_threads::with_host_owners(cpu, |cpu| {
                    let _metadata = {
                        let workers = active::with_rest(|rest| rest.workers.clone());
                        workers.wait_host_once(cpu, || device.metadata.read())?
                    };
                    let mut call = Call {
                        cpu,
                        deferred: None,
                        can_retry: false,
                    };
                    guest_commands::try_fast_event(
                        &device.events,
                        &device.queue_wake,
                        &mut call,
                        name,
                    )
                })?
            };
            if handled {
                return Ok(());
            }
        }
        _ => {}
    }
    let mut retry = false;
    loop {
        let deferred = if meta.special == SpecialProc::QueuePresentTexture {
            let progress = active::with_rest(|rest| rest.workers.graphics_progress().clone());
            let fast = if let Some(_metadata) = device.metadata.try_read_ref()? {
                let mut call = Call {
                    cpu,
                    deferred: None,
                    can_retry: !retry,
                };
                let handled = native_window::try_enqueue_shared(
                    &device.windows,
                    &device.present_pending,
                    &device.present_inbox,
                    &device.queue_wake,
                    &mut call,
                    &progress,
                )?;
                handled.then_some(call.deferred)
            } else {
                crate::native_threads::with_host_owners(cpu, |cpu| {
                    let _metadata = {
                        let workers = active::with_rest(|rest| rest.workers.clone());
                        workers.wait_host_once(cpu, || device.metadata.read())?
                    };
                    let mut call = Call {
                        cpu,
                        deferred: None,
                        can_retry: !retry,
                    };
                    let handled = native_window::try_enqueue_shared(
                        &device.windows,
                        &device.present_pending,
                        &device.present_inbox,
                        &device.queue_wake,
                        &mut call,
                        &progress,
                    )?;
                    Ok(handled.then_some(call.deferred))
                })?
            };
            match fast {
                Some(deferred) => deferred,
                None => admit_gpu(cpu, device, !retry, |gpu, call| {
                    gpu.dispatch(owner, name, call)
                })?,
            }
        } else if matches!(owner, Owner::NativeRecorder) {
            recording::invoke_native(cpu, device, meta, !retry)?
        } else if matches!(owner, Owner::TextureObject) {
            textures::invoke(cpu, device, name, !retry)?
        } else if matches!(owner, Owner::DescriptorPool) {
            descriptors::invoke(cpu, device, name, !retry)?
        } else if meta.special == SpecialProc::TextureInitialize {
            texture_initialization::invoke(cpu, device, !retry)?
        } else if meta.mutation_required {
            mutation::invoke(cpu, device, owner, name, !retry)?
        } else {
            admit_gpu(cpu, device, !retry, |gpu, call| {
                gpu.dispatch(owner, name, call)
            })?
        };
        if !run_deferred(cpu, deferred)? {
            return Ok(());
        }
        retry = true;
    }
}

#[cold]
#[inline(never)]
fn finish_deferred(
    meta: &'static ProcMeta,
    cpu: &mut cpu::Cpu,
    device: &Owners,
    mut deferred: Deferred,
) -> Result<(), BootFault> {
    loop {
        if !run_deferred(cpu, Some(deferred))? {
            return Ok(());
        }
        match recording::invoke(cpu, device, meta, false)? {
            None => return Ok(()),
            Some(next) => deferred = next,
        }
    }
}

fn run_deferred(cpu: &mut cpu::Cpu, deferred: Option<Deferred>) -> Result<bool, BootFault> {
    match deferred {
        None => Ok(false),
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
            Ok(again)
        }
        Some(Deferred::Host { body, retry: again }) => {
            let workers = active::with_rest(|rest| rest.workers.clone());
            if let Some(result) = workers.wait_host_once(cpu, body)? {
                cpu.x[0] = result;
            }
            Ok(again)
        }
        Some(Deferred::Poll {
            body,
            deadline,
            retry: again,
        }) => {
            let workers = active::with_rest(|rest| rest.workers.clone());
            let result = workers.wait_host_notified(cpu, deadline, body)?;
            if !again && let Some(result) = result {
                cpu.x[0] = result;
            }
            Ok(again)
        }
    }
}

fn unsupported() -> BootFault {
    BootFault::Graphics {
        detail: "unsupported native NVN operation".into(),
    }
}

pub(super) fn lock_device(
    owner: &SharedDevice,
) -> Result<std::sync::MutexGuard<'_, GuestDevice>, BootFault> {
    owner.gpu_fairness.lock(&owner.gpu)
}

pub(in crate::graphics) fn lock_worker_device(
    owner: &SharedDevice,
) -> Result<std::sync::MutexGuard<'_, GuestDevice>, BootFault> {
    owner.gpu.lock().map_err(|_| BootFault::Poisoned {
        what: "native NVN device",
    })
}

pub(super) fn lock_gpu_fair(
    owner: &Owners,
) -> Result<std::sync::MutexGuard<'_, GuestDevice>, BootFault> {
    owner.gpu_fairness.lock(&owner.gpu)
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

fn admit_gpu(
    cpu: &mut cpu::Cpu,
    owners: &Owners,
    can_retry: bool,
    dispatch: impl FnOnce(&mut GuestDevice, &mut Call<'_>) -> Result<(), BootFault>,
) -> Result<Option<Deferred>, BootFault> {
    with_gpu_marked(cpu, owners, |state, cpu, _| {
        let mut call = Call {
            cpu,
            deferred: None,
            can_retry,
        };
        dispatch(state, &mut call)?;
        Ok(call.deferred)
    })
}
