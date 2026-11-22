//! Logical material metadata only. Selected native products have their own
//! existing process-wide byte budget; catalogue arrays belong to their owner.
use super::*;
use crate::metadata::{arc, tree};
use std::mem::{size_of, size_of_val};

pub(super) struct Measurement {
    private: usize,
    retained: usize,
}
impl DescriptorMaterial {
    fn measurement(&self) -> &Measurement {
        self.0.measurement.get_or_init(|| {
            let private = private(&self.0);
            Measurement {
                private,
                retained: private
                    + self
                        .shared_texture_effects()
                        .map(|effects| effects.retained_metadata_bytes())
                        .sum::<usize>(),
            }
        })
    }
    pub fn retained_metadata_bytes(&self) -> usize {
        self.measurement().retained
    }
    pub fn private_metadata_bytes(&self) -> usize {
        self.measurement().private
    }
}
fn private(m: &Arc<Material>) -> usize {
    let mut bytes = arc(m)
        + size_of_val(m.descriptors.as_ref())
        + size_of_val(m.binding_ids.as_ref())
        + predicate::reserved_bytes(m.binding_ids.len())
        + size_of_val(m.samplers.as_ref())
        + size_of_val(m.arrays.as_ref())
        + size_of_val(m.heap_arrays.as_ref())
        + m.textures.private_bytes()
        + arc(&m.surfaces)
        + m.buffers.capacity() * size_of::<PhysicalUse>()
        + tree::<u32, ()>(m.sparse.len())
        + m.ordinals.as_ref().map_or(0, |a| size_of_val(a.as_ref()));
    if let Some(o) = &m.ordered {
        bytes += size_of::<Ordered>()
            + (o.slots.capacity() + o.mandatory.capacity()) * size_of::<usize>()
            + tree::<u32, usize>(o.counts.len())
            + size_of_val(o.groups.as_ref())
            + arc(&o.mandatory_surfaces)
            + o.groups
                .iter()
                .map(SampledGroup::private_bytes)
                .sum::<usize>();
    }
    bytes
}
