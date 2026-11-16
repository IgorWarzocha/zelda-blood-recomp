//! Successful graphics construction facts live with the existing stage product.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::native::replay) struct GraphicsInputs<'a> {
    pub attributes: Option<&'a [u32; 16]>,
    pub outputs: &'a [v::Format],
    pub geometry_input: Option<n::GeometryInput>,
    pub patch_vertices: u32,
}

pub(super) struct Inputs {
    attributes: Option<[u8; 16]>,
    outputs: Box<[v::Format]>,
    geometry_input: Option<n::GeometryInput>,
    patch_vertices: u32,
}

impl Inputs {
    fn matches(&self, inputs: GraphicsInputs<'_>) -> bool {
        self.geometry_input == inputs.geometry_input
            && self.patch_vertices == inputs.patch_vertices
            && self.outputs.as_ref() == inputs.outputs
            && match (self.attributes.as_ref(), inputs.attributes) {
                (None, None) => true,
                (Some(old), Some(current)) => old
                    .iter()
                    .zip(current)
                    .all(|(&format, &attribute)| u32::from(format) == (attribute & 255)),
                _ => false,
            }
    }
}

pub(in crate::native::replay) enum Construction {
    Fresh(Box<n::Specialization>),
    Retained(Arc<Product>),
}

impl Construction {
    pub(in crate::native::replay::native_shader) fn into_parts(
        self,
    ) -> (n::Specialization, Option<Arc<Product>>) {
        match self {
            Self::Fresh(value) => (*value, None),
            Self::Retained(product) => (n::Specialization::default(), Some(product)),
        }
    }
}

impl Product {
    pub(in crate::native::replay) fn remember_graphics_inputs(&self, inputs: GraphicsInputs<'_>) {
        self.graphics_inputs.get_or_init(|| Inputs {
            attributes: inputs
                .attributes
                .map(|values| values.map(|value| value as u8)),
            outputs: inputs.outputs.into(),
            geometry_input: inputs.geometry_input,
            patch_vertices: inputs.patch_vertices,
        });
    }

    pub(in crate::native::replay::native_shader) fn matches_typed_plan(
        &self,
        plan: &images::Plan,
    ) -> bool {
        self.specialization.images == plan.specializations
            && self.specialization.samplers == plan.samplers
            && self.specialization.runtime_sampled_images == plan.runtime_sampled_images
            && self.declarations == plan.declarations
    }
}

impl Products {
    pub(in crate::native::replay) fn graphics_construction(
        &self,
        identity: [u8; 32],
        inputs: GraphicsInputs<'_>,
        images: Option<&StageImages>,
    ) -> Option<Construction> {
        let mut fallback = None;
        for product in self.entries.get(&identity)? {
            if !product
                .graphics_inputs
                .get()
                .is_some_and(|old| old.matches(inputs))
            {
                continue;
            }
            // Prefer the current early typed shape. A different shape may still
            // borrow the static construction, then take ordinary product lookup.
            if images.is_none_or(|images| product.matches_typed_plan(&images.image_plan)) {
                return Some(Construction::Retained(product.clone()));
            }
            fallback.get_or_insert(product);
        }
        fallback.map(|product| Construction::Retained(product.clone()))
    }

    pub(in crate::native::replay::native_shader) fn reuse_graphics_construction(
        &mut self,
        product: Arc<Product>,
    ) -> Arc<Product> {
        self.requests += 1;
        self.hits += 1;
        self.constructions_reused += 1;
        self.report();
        product
    }
}
