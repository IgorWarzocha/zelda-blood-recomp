//! Physical binding equivalence after the current invocation qualified rows.
//! Eligibility remains with that invocation's original descriptor scope.
use super::*;

impl DescriptorMaterial {
    pub(crate) fn watch_launch_plan(
        &self,
        watch: &mut crate::execute::plan::lifetime::Watch<'_>,
    ) -> Option<()> {
        for d in self.0.descriptors.iter() {
            if let DescriptorValue::Buffer(slice) = &d.value {
                watch.buffer(slice)?;
            }
        }
        Some(())
    }

    pub(crate) fn same_bindings(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || self.0.ordered.is_none()
                && other.0.ordered.is_none()
                && self.0.sparse == other.0.sparse
                && self.0.ordinals == other.0.ordinals
                && self.0.arrays.len() == other.0.arrays.len()
                && self
                    .0
                    .arrays
                    .iter()
                    .zip(other.0.arrays.iter())
                    .all(|(a, b)| a.same(b))
                && self.0.samplers.len() == other.0.samplers.len()
                && self
                    .0
                    .samplers
                    .iter()
                    .zip(other.0.samplers.iter())
                    .all(|(a, b)| a.same(b))
                && self.0.descriptors.len() == other.0.descriptors.len()
                && self
                    .0
                    .descriptors
                    .iter()
                    .zip(other.0.descriptors.iter())
                    .all(|(a, b)| {
                        a.binding == b.binding
                            && a.element == b.element
                            && a.write == b.write
                            && value(&a.value, &b.value)
                    })
    }
}

fn value(a: &DescriptorValue, b: &DescriptorValue) -> bool {
    use DescriptorValue as V;
    match (a, b) {
        (V::NullSampledImage, V::NullSampledImage) => true,
        (V::Texture(a), V::Texture(b)) => a.same_view(b),
        (V::Sampler(a), V::Sampler(b)) => Arc::ptr_eq(&a.0, &b.0),
        (V::Combined(a, x), V::Combined(b, y)) => a.same_view(b) && Arc::ptr_eq(&x.0, &y.0),
        (V::Buffer(a), V::Buffer(b)) => a.same_range(b),
        _ => false,
    }
}
