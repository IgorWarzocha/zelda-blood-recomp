use super::{DeviceCaps, Image, ImageFlags, ImageKind};

/// Creation flags for one image.
///
/// 3D images gain the array-compatible bit unconditionally. The sampled 2D
/// view bit is added only when the device enables it. Earlier bits stay.
pub fn create_image(
    kind: ImageKind,
    depth: u32,
    levels: u32,
    layers: u32,
    prior: ImageFlags,
    caps: &DeviceCaps,
) -> Image {
    let mut flags = prior;
    if kind == ImageKind::D3 {
        flags = flags.with(ImageFlags::ARRAY_2D);
        if caps.sampled_2d_view_of_3d {
            flags = flags.with(ImageFlags::VIEW_2D);
        }
    }
    Image {
        kind,
        flags,
        depth: depth.max(1),
        levels: levels.max(1),
        layers: layers.max(1),
    }
}
