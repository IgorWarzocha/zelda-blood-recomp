use super::{DeviceCaps, Image, ImageKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ViewUse {
    Sample,
    Storage,
    Attachment,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ViewType {
    D1,
    D1Array,
    D2,
    D2Array,
    D3,
    Cube,
    CubeArray,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ViewRequest {
    pub view_type: ViewType,
    pub level: u32,
    pub levels: Option<u32>,
    pub layer: u32,
    pub layers: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolvedView {
    pub view_type: ViewType,
    pub level: u32,
    pub levels: u32,
    pub layer: u32,
    pub layers: u32,
}

pub fn resolve_view(
    image: &Image,
    use_kind: ViewUse,
    request: ViewRequest,
    caps: &DeviceCaps,
) -> Option<ResolvedView> {
    if request.level >= image.levels {
        return None;
    }
    let level0 = request.level;
    let mut levels = limited(request.levels, image.levels - level0)?;
    let total_layers = if image.kind == ImageKind::D3 {
        1
    } else {
        image.layers.max(1)
    };
    let mut layer0 = request.layer.min(total_layers - 1);
    let mut layers = limited(request.layers, total_layers - layer0)?;
    let mut view_type = request.view_type;
    if use_kind == ViewUse::Attachment {
        apply_attachment(
            image,
            level0,
            request.layer,
            &mut view_type,
            &mut levels,
            &mut layer0,
            &mut layers,
        );
    } else if use_kind == ViewUse::Storage {
        apply_storage(image, &mut view_type, &mut levels, &mut layer0, &mut layers);
    }
    if !accept(
        image,
        use_kind,
        caps,
        &mut view_type,
        &mut levels,
        &mut layer0,
        &mut layers,
    ) {
        return None;
    }
    if image.kind == ImageKind::D3 && use_kind == ViewUse::Attachment {
        view_type = ViewType::D2;
    }
    Some(ResolvedView {
        view_type,
        level: level0,
        levels,
        layer: layer0,
        layers,
    })
}

fn limited(requested: Option<u32>, rest: u32) -> Option<u32> {
    let count = requested.unwrap_or(rest);
    if count == 0 || rest == 0 {
        return None;
    }
    Some(count.min(rest))
}

fn apply_attachment(
    image: &Image,
    level: u32,
    requested_layer: u32,
    view_type: &mut ViewType,
    levels: &mut u32,
    layer0: &mut u32,
    layers: &mut u32,
) {
    *levels = 1;
    *layers = 1;
    *view_type = if image.kind == ImageKind::D1 {
        ViewType::D1
    } else {
        ViewType::D2
    };
    if image.kind == ImageKind::D3 {
        let depth_at = (image.depth >> level).max(1);
        *layer0 = requested_layer.min(depth_at - 1);
    }
}

fn apply_storage(
    image: &Image,
    view_type: &mut ViewType,
    levels: &mut u32,
    layer0: &mut u32,
    layers: &mut u32,
) {
    *levels = 1;
    if image.kind == ImageKind::D3 {
        *view_type = ViewType::D3;
        *layer0 = 0;
        *layers = 1;
    } else if matches!(*view_type, ViewType::D1 | ViewType::D2) && *layers > 1 {
        *layers = 1;
    }
}

fn accept(
    image: &Image,
    use_kind: ViewUse,
    caps: &DeviceCaps,
    view_type: &mut ViewType,
    levels: &mut u32,
    layer0: &mut u32,
    layers: &mut u32,
) -> bool {
    match *view_type {
        ViewType::D1 | ViewType::D1Array => {
            if image.kind != ImageKind::D1 {
                return false;
            }
            if *view_type == ViewType::D1 {
                *layers = 1;
            }
        }
        ViewType::D2 | ViewType::D2Array => {
            if image.kind == ImageKind::D1 {
                return false;
            }
            if image.kind == ImageKind::D3 {
                if use_kind == ViewUse::Sample && caps.sampled_2d_view_of_3d {
                    *view_type = ViewType::D2;
                    *levels = 1;
                    *layer0 = 0;
                    *layers = 1;
                } else if use_kind != ViewUse::Attachment {
                    return false;
                }
            }
            if *view_type == ViewType::D2 {
                *layers = 1;
            }
        }
        ViewType::D3 => {
            if image.kind != ImageKind::D3 {
                return false;
            }
            *layer0 = 0;
            *layers = 1;
        }
        ViewType::Cube | ViewType::CubeArray => return false,
    }
    true
}
