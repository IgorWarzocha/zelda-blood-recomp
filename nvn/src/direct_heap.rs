//! Guest-pool bases for the one direct descriptor heap.
//! Slot 0 of a texture pool is `reserve_images`. Sampled views are `base + tic`,
//! array views `base + count + tic`, storage views `base + 2 * count + tic`.
//! Sampler slot `reserve_samplers + 2 * tsc + {0 float, 1 int}`.

pub fn reserve_images(count: u32) -> u32 {
    native_vk::graphics::reserve_image_pool(count)
}

pub fn reserve_image_slots(slots: u32) -> u32 {
    native_vk::graphics::reserve_image_slots(slots)
}

pub fn reserve_samplers(count: u32) -> u32 {
    native_vk::graphics::reserve_sampler_pool(count)
}
