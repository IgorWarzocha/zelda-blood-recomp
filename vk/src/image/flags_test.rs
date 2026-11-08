use super::{create_image, DeviceCaps, ImageFlags, ImageKind};

#[test]
fn three_d_creation_keeps_prior_bits_and_gates_sampled_views() {
    for prior in [0, 1, 2, 4, 7] {
        let prior = ImageFlags::new(prior);
        for enabled in [false, true] {
            let caps = DeviceCaps { sampled_2d_view_of_3d: enabled };
            let flat = create_image(ImageKind::D2, 1, 1, 1, prior, &caps);
            assert_eq!(flat.flags, prior);
            let volume = create_image(ImageKind::D3, 8, 4, 1, prior, &caps);
            let mut expect = prior.with(ImageFlags::ARRAY_2D);
            if enabled {
                expect = expect.with(ImageFlags::VIEW_2D);
            }
            assert_eq!(volume.flags, expect);
        }
    }
}
