//! Only the original retained reader can nominate a scene. Resolve its real
//! slot-ten descriptor and GPU-visible UBO at that command's ordered position.
use super::{BootFault, Marker, fault};
use crate::graphics::{
    guest_memory::{DescriptorPool, ReadResources as Resources, TextureUsage},
    guest_shaders::Bindings,
    native_backend::{DeviceModes, Preparation as Device},
};
use nvn::{
    Draw,
    scene::{CAMERA_BYTES, SceneHdr, SceneOrigin},
};

impl Marker {
    pub(crate) fn origin(
        device: &mut Device,
        resources: &Resources,
        draw: &Draw,
        fragment: &Bindings,
        directory: Option<&DescriptorPool>,
        modes: DeviceModes,
    ) -> Result<Option<Self>, BootFault> {
        let Some(color_zero) = draw.colors.first().and_then(Option::as_ref) else {
            return Ok(None);
        };
        let Some(directory) = directory else {
            return Ok(None);
        };
        let descriptor = (fragment.textures[10] & 0xfffff) as u32;
        let Some(texture) = resources.texture_descriptor(directory, descriptor, false)? else {
            return Ok(None);
        };
        let sampled = texture
            .prepare_view(TextureUsage::Sampled)?
            .realize_prepared(device)?;
        let Some(hdr) = SceneHdr::qualify(sampled, color_zero).map_err(fault)? else {
            return Ok(None);
        };
        let depth = draw
            .depth
            .clone()
            .ok_or_else(|| fault("FSR original scene lacks actual depth"))?;
        let raw = fragment.ubo[0];
        if raw.address == 0 || raw.size < CAMERA_BYTES {
            return Err(fault(
                "FSR original camera UBO0 lacks its complete GPU interval",
            ));
        }
        let camera = device.binding(raw.address, CAMERA_BYTES).map_err(fault)?;
        if !modes.negative_one_to_one {
            return Err(fault("FSR origin uses unexpected clip depth"));
        }
        Ok(Some(Self::Origin(
            SceneOrigin::new(hdr, depth, camera).map_err(fault)?,
        )))
    }
}
