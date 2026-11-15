//! Executable descriptor capacity is independent of current directory occupancy.
//! Only sampled-image heaps admit an unaddressable null tail; real entries stay exact.
use super::*;

pub(in crate::native::replay) fn sampled_capacities(
    images: &mut [n::ImageBinding],
    limit: u32,
) -> bool {
    let used: u64 = images
        .iter()
        .filter(|image| image.kind == n::ImageKind::Sampled)
        .map(|image| u64::from(image.count))
        .sum();
    let Some(mut available) = u64::from(limit).checked_sub(used) else {
        return false;
    };
    let mut changed = false;
    for image in images {
        if image.kind != n::ImageKind::Sampled
            || image.shape == n::ImageShape::Buffer
            || image.count <= 1
        {
            continue;
        }
        let Some(capacity) = image.count.checked_next_power_of_two() else {
            continue;
        };
        let extra = u64::from(capacity - image.count);
        if extra <= available {
            available -= extra;
            changed |= extra != 0;
            image.count = capacity;
        }
    }
    changed
}
