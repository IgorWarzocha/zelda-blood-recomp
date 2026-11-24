//! Metadata mutations wait without a core or GPU owner.
use super::*;

pub(super) fn required(owner: Owner, name: &str) -> bool {
    // Pool mapping/retirement and device identity/modes still need the
    // detached preparation cut. Queue accounting is committed under GuestDevice
    // at admission. Each accepted sync action owns its original Issue, and
    // recorded events own their original backing word. Public sync/event
    // finalization and queue-counter reset therefore need only the original
    // SDK owner, not a device-wide preparation drain. Physical receipt binding
    // and deferred completion waits remain at their original queue points.
    // Mapped visibility operates under GuestDevice and its exact CPU/GPU
    // ownership ledger. It changes no mapping or registered descriptor. A
    // preparation lease must not delay the producer of a queued guest event.
    let visibility = matches!(
        name,
        "nvnBufferFlushMappedRange"
            | "nvnBufferInvalidateMappedRange"
            | "nvnMemoryPoolFlushMappedRange"
            | "nvnMemoryPoolInvalidateMappedRange"
    );
    // These SDK observations only borrow existing metadata under GuestDevice.
    // In particular BufferMap returns the already mapped CPU address. Making
    // it a metadata writer parks guest producers behind unrelated preparation.
    let observation = matches!(name, "nvnBufferMap" | "nvnMemoryPoolMap")
        || name.starts_with("nvnBufferGet")
        || name.starts_with("nvnTextureGet")
        || name.starts_with("nvnMemoryPoolGet")
        || name.starts_with("nvnTexturePoolGet")
        || name.starts_with("nvnSamplerPoolGet")
        || name.starts_with("nvnDeviceGet");
    // Admitted submissions retain their exact buffer directory. Wrapper
    // initialization/finalization changes no physical mapping or allocation;
    // point watches independently revoke reuse of affected pointer recipes.
    let buffer_wrapper = matches!(name, "nvnBufferInitialize" | "nvnBufferFinalize");
    // A new pool cannot overlap any live address range. Admitted pool geometry
    // and native mapping rows retain their original owners, including holes;
    // installation publishes a new index without revoking those incarnations.
    let new_pool = name == "nvnMemoryPoolInitialize";
    // Recorded commands and registered descriptors own their exact texture
    // incarnation. Removing its SDK lookup changes neither those bindings nor
    // physical pool lifetime. Initialization separately qualifies its package.
    let texture_wrapper = name == "nvnTextureFinalize";
    // Descriptor-pool wrappers are directory entries over an existing pool.
    // Accepted bindings retain the original Arc<Directory>; wrapper removal
    // does not alter its backing, book or any registered physical slot.
    let descriptor_wrapper = matches!(
        name,
        "nvnTexturePoolInitialize"
            | "nvnTexturePoolFinalize"
            | "nvnSamplerPoolInitialize"
            | "nvnSamplerPoolFinalize"
    );
    // New device identity and callback metadata cannot mutate an admitted
    // device's captured modes. Finalize and mode mutation remain guarded.
    let device_wrapper = matches!(name, "nvnDeviceInitialize" | "nvnDeviceInstallDebugCallback");
    // Each accepted submission owns its descriptor book. Registration revokes
    // the exact live slot before publishing a replacement; old admitted values
    // survive independently and cannot resurrect a revoked cache product.
    let descriptor_registration = matches!(
        name,
        "nvnTexturePoolRegisterTexture"
            | "nvnTexturePoolRegisterImage"
            | "nvnSamplerPoolRegisterSampler"
            | "nvnSamplerPoolRegisterSamplerBuilder"
    );
    // These resource label handlers have no metadata or execution effects.
    let label = matches!(
        name,
        "nvnBufferSetDebugLabel"
            | "nvnMemoryPoolSetDebugLabel"
            | "nvnTextureSetDebugLabel"
            | "nvnTexturePoolSetDebugLabel"
            | "nvnSamplerPoolSetDebugLabel"
    );
    matches!(owner, Owner::Resource | Owner::DeviceObject)
        && !visibility
        && !observation
        && !buffer_wrapper
        && !new_pool
        && !texture_wrapper
        && !descriptor_wrapper
        && !device_wrapper
        && !descriptor_registration
        && !label
}

pub(super) fn invoke(
    cpu: &mut cpu::Cpu,
    device: &SharedDevice,
    owner: Owner,
    name: &str,
    can_retry: bool,
) -> Result<Option<Deferred>, BootFault> {
    crate::native_threads::with_host_owners(cpu, |cpu| {
        if let Some(_metadata) = device.metadata.try_write()? {
            // The outer host-owner scope keeps this lease ahead of restoration,
            // including a contended nested owner or a dispatch failure.
            return admit(
                cpu,
                &device.gpu,
                "native NVN device",
                can_retry,
                |gpu, call| gpu.dispatch(owner, name, call),
            );
        }
        // Only the ABI register payload crosses the wait. Copying Cpu ownership
        // links would alias the live thread/fiber state used by wait_host_once.
        let mut registers = cpu::Cpu::new();
        registers.x = cpu.x;
        registers.v = cpu.v;
        let workers = active::with_rest(|rest| rest.workers.clone());
        let result = workers.wait_host_once(cpu, || {
            let waiting = platform::frame_trace::Span::begin(
                "nvn_metadata_wait",
                format_args!("name={name}"),
            );
            let _metadata = device.metadata.write()?;
            drop(waiting);
            // This lock order is shared with preparation: no caller waits for
            // metadata while holding GuestDevice. The GPU worker takes no lease.
            let mut gpu = lock_device(device)?;
            let mut call = Call {
                cpu: &mut registers,
                deferred: None,
                can_retry,
            };
            gpu.dispatch(owner, name, &mut call)?;
            Ok(call.deferred)
        });
        // A handler may have committed ABI results before reporting a fault.
        cpu.x = registers.x;
        cpu.v = registers.v;
        result
    })
}
