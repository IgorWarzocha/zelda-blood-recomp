use super::{
    DeviceCaps, ImageFlags, ImageKind, ViewRequest, ViewType, ViewUse, create_image, resolve_view,
};

fn volume(enabled: bool) -> super::Image {
    create_image(
        ImageKind::D3,
        8,
        4,
        1,
        ImageFlags::new(0),
        &DeviceCaps {
            sampled_2d_view_of_3d: enabled,
        },
    )
}

fn request(view_type: ViewType, level: u32, layer: u32) -> ViewRequest {
    ViewRequest {
        view_type,
        level,
        levels: None,
        layer,
        layers: None,
    }
}

#[test]
fn sampled_2d_of_3d_is_the_first_slice_of_one_level() {
    let image = volume(true);
    let view = resolve_view(
        &image,
        ViewUse::Sample,
        request(ViewType::D2, 2, 5),
        &DeviceCaps::default(),
    )
    .unwrap();
    assert_eq!(view.view_type, ViewType::D2);
    assert_eq!(
        (view.level, view.levels, view.layer, view.layers),
        (2, 1, 0, 1)
    );
    let whole = resolve_view(
        &image,
        ViewUse::Sample,
        request(ViewType::D3, 0, 3),
        &DeviceCaps::default(),
    )
    .unwrap();
    assert_eq!(whole.view_type, ViewType::D3);
    assert_eq!(whole.levels, 4);
    assert_eq!((whole.layer, whole.layers), (0, 1));
}

#[test]
fn sampled_2d_of_3d_is_refused_without_the_device_feature() {
    let image = volume(false);
    let caps = DeviceCaps {
        sampled_2d_view_of_3d: false,
    };
    assert!(resolve_view(&image, ViewUse::Sample, request(ViewType::D2, 0, 0), &caps).is_none());
    assert!(!image.flags.contains(ImageFlags::VIEW_2D));
    assert!(image.flags.contains(ImageFlags::ARRAY_2D));
}

#[test]
fn attachment_of_3d_is_the_requested_slice() {
    let image = volume(true);
    let view = resolve_view(
        &image,
        ViewUse::Attachment,
        request(ViewType::D3, 0, 100),
        &DeviceCaps::default(),
    )
    .unwrap();
    assert_eq!(view.view_type, ViewType::D2);
    assert_eq!(
        (view.level, view.levels, view.layer, view.layers),
        (0, 1, 7, 1)
    );
}
