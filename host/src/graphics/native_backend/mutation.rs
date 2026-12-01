//! Metadata mutations wait without a core or GPU owner.
use super::*;

pub(super) const fn required(owner: Owner, name: &str) -> bool {
    if !matches!(owner, Owner::Resource | Owner::DeviceObject) {
        return false;
    }
    let bytes = name.as_bytes();
    let visibility = matches!(
        bytes,
        b"nvnBufferFlushMappedRange"
            | b"nvnBufferInvalidateMappedRange"
            | b"nvnMemoryPoolFlushMappedRange"
            | b"nvnMemoryPoolInvalidateMappedRange"
    );
    let observation = matches!(bytes, b"nvnBufferMap" | b"nvnMemoryPoolMap")
        || route::prefix(bytes, b"nvnBufferGet")
        || route::prefix(bytes, b"nvnTextureGet")
        || route::prefix(bytes, b"nvnMemoryPoolGet")
        || route::prefix(bytes, b"nvnTexturePoolGet")
        || route::prefix(bytes, b"nvnSamplerPoolGet")
        || route::prefix(bytes, b"nvnDeviceGet");
    let buffer_wrapper = matches!(bytes, b"nvnBufferInitialize" | b"nvnBufferFinalize");
    let new_pool = matches!(bytes, b"nvnMemoryPoolInitialize");
    let texture_wrapper = matches!(bytes, b"nvnTextureFinalize");
    let descriptor_wrapper = matches!(
        bytes,
        b"nvnTexturePoolInitialize"
            | b"nvnTexturePoolFinalize"
            | b"nvnSamplerPoolInitialize"
            | b"nvnSamplerPoolFinalize"
    );
    let device_wrapper = matches!(
        bytes,
        b"nvnDeviceInitialize" | b"nvnDeviceInstallDebugCallback"
    );
    let descriptor_registration = matches!(
        bytes,
        b"nvnTexturePoolRegisterTexture"
            | b"nvnTexturePoolRegisterImage"
            | b"nvnSamplerPoolRegisterSampler"
            | b"nvnSamplerPoolRegisterSamplerBuilder"
    );
    let label = matches!(
        bytes,
        b"nvnBufferSetDebugLabel"
            | b"nvnMemoryPoolSetDebugLabel"
            | b"nvnTextureSetDebugLabel"
            | b"nvnTexturePoolSetDebugLabel"
            | b"nvnSamplerPoolSetDebugLabel"
    );
    !visibility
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
            return admit_gpu(
                cpu,
                device,
                can_retry,
                |gpu, call| {
                    let result = gpu.dispatch(owner, name, call);
                    device.note_closing_pools(gpu.resources.has_closing_pools());
                    result
                },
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
            let mut gpu = lock_gpu_fair(device)?;
            let mut call = Call {
                cpu: &mut registers,
                deferred: None,
                can_retry,
            };
            let result = gpu.dispatch(owner, name, &mut call);
            device.note_closing_pools(gpu.resources.has_closing_pools());
            result?;
            Ok(call.deferred)
        });
        // A handler may have committed ABI results before reporting a fault.
        cpu.x = registers.x;
        cpu.v = registers.v;
        result
    })
}
