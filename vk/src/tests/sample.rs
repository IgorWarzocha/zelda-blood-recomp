use super::{one, samples};
use crate::{Backend, Call, ImageFlags, ImageKind, ReplayOp, ViewType};

#[test]
fn replay_samples_a_3d_image_as_one_2d_slice() {
    let mut backend = Backend::new();
    let image = backend
        .create_image(ImageKind::D3, 8, 4, 1, ImageFlags::new(0))
        .unwrap();
    let flags = backend.image_flags(image).unwrap();
    assert!(flags.contains(ImageFlags::ARRAY_2D));
    assert!(flags.contains(ImageFlags::VIEW_2D));
    backend
        .submit(one(
            1,
            vec![ReplayOp::Sample2d {
                image,
                level: 2,
                layer: 5,
            }],
        ))
        .unwrap();
    backend.pump().unwrap();
    let view = samples(&backend)[0];
    assert_eq!(view.view_type, ViewType::D2);
    assert_eq!(
        (view.level, view.levels, view.layer, view.layers),
        (2, 1, 0, 1)
    );
}

#[test]
fn replay_refuses_a_sampled_2d_view_when_the_device_cannot() {
    let mut backend = Backend::new();
    backend.set_sampled_2d_view_of_3d(false);
    let image = backend
        .create_image(ImageKind::D3, 8, 4, 1, ImageFlags::new(0))
        .unwrap();
    let flags = backend.image_flags(image).unwrap();
    assert!(flags.contains(ImageFlags::ARRAY_2D));
    assert!(!flags.contains(ImageFlags::VIEW_2D));
    backend
        .submit(one(
            1,
            vec![ReplayOp::Sample2d {
                image,
                level: 0,
                layer: 1,
            }],
        ))
        .unwrap();
    backend.pump().unwrap();
    assert!(samples(&backend).is_empty());
    assert!(
        backend
            .recorded()
            .iter()
            .any(|item| matches!(&item.call, Call::SampleMiss { image: id } if *id == image))
    );
}
