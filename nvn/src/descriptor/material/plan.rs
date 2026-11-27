//! Physical binding equivalence after the current invocation qualified rows.
//! Eligibility remains with that invocation's original descriptor scope.
use super::*;
use std::hash::{Hash, Hasher};

impl DescriptorMaterial {
    /// Cached on the exact immutable native material, never recomputed per
    /// candidate or draw. Equality remains the final collision check.
    pub(crate) fn launch_key(&self) -> u64 {
        *self.0.launch_key.get_or_init(|| {
            let m = &self.0;
            let mut hash = std::hash::DefaultHasher::new();
            m.sparse.hash(&mut hash);
            m.ordinals.hash(&mut hash);
            m.arrays.len().hash(&mut hash);
            for group in &m.arrays {
                group.launch_key().hash(&mut hash);
            }
            m.samplers.len().hash(&mut hash);
            for group in &m.samplers {
                group.launch_key().hash(&mut hash);
            }
            m.descriptors.len().hash(&mut hash);
            for d in &m.descriptors {
                (d.binding, d.element, d.write).hash(&mut hash);
                std::mem::discriminant(&d.value).hash(&mut hash);
                use DescriptorValue as V;
                match &d.value {
                    V::Texture(view) => Arc::as_ptr(&view.0).hash(&mut hash),
                    V::Sampler(sampler) => Arc::as_ptr(&sampler.0).hash(&mut hash),
                    V::Combined(view, sampler) => {
                        Arc::as_ptr(&view.0).hash(&mut hash);
                        Arc::as_ptr(&sampler.0).hash(&mut hash);
                    }
                    V::Buffer(slice) => {
                        Arc::as_ptr(&slice.span.buffer).hash(&mut hash);
                        (slice.span.offset, slice.span.len).hash(&mut hash);
                    }
                    _ => {}
                }
            }
            hash.finish()
        })
    }
    pub(crate) fn watch_launch_plan<'a>(
        &'a self,
        watch: &mut crate::execute::plan::lifetime::Watch<'a>,
        retained: bool,
    ) {
        for d in self.0.descriptors.iter() {
            if let DescriptorValue::Buffer(slice) = &d.value {
                watch.buffer(slice, retained);
            }
        }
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
