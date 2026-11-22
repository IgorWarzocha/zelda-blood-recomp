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
