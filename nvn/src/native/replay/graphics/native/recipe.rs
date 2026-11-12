//! Address-free draw interfaces derived once from immutable stage products.
use super::*;
use native_shader::{metadata, pipeline as p};
use std::collections::{HashMap, VecDeque};

const LIMIT: usize = 4096;

pub(super) struct Recipe {
    _products: Vec<Arc<metadata::Product>>,
    pub stages: Arc<[p::Stage]>,
    pub flags: v::ShaderStageFlags,
    pub declarations: Arc<[g::DescriptorBinding]>,
    pub inputs: Result<shader::Locations, Error>,
    pub masks: [u32; 8],
    pub selector: shading_rate::Selector,
    pub mesh_primitive: Result<i32, Error>,
    pub has_fragment: bool,
    pub lower_fragment_origin: Result<(), Error>,
}

#[derive(Default)]
pub(in crate::native::replay) struct Recipes {
    entries: HashMap<Vec<metadata::Identity>, Arc<Recipe>>,
    order: VecDeque<Vec<metadata::Identity>>,
    requests: u64,
    hits: u64,
    evicted: u64,
}

impl Recipes {
    pub(super) fn get(&mut self, stages: &[Prepared]) -> Arc<Recipe> {
        let key: Vec<_> = stages
            .iter()
            .map(|stage| stage.product.identity())
            .collect();
        self.requests += 1;
        let recipe = if let Some(recipe) = self.entries.get(&key) {
            self.hits += 1;
            recipe.clone()
        } else {
            let mut inputs = Ok(shader::Locations::default());
            if let Some(vertex) = stages
                .iter()
                .find(|stage| stage.artifact.stage == n::Stage::Vertex)
            {
                for input in &vertex.artifact.interface.inputs {
                    let Ok(locations) = &mut inputs else {
                        break;
                    };
                    let Some(slot) = locations.slots.get_mut(input.location as usize) else {
                        inputs = Err(Error::Argument);
                        break;
                    };
                    locations.mask |= 1 << input.location;
                    slot.scalar = portable_scalar(input.scalar);
                    slot.comps = slot.comps.max(input.component + 1);
                    slot.scalar_bits = 32;
                }
            }
            let fragment = stages
                .iter()
                .find(|stage| stage.artifact.stage == n::Stage::Fragment);
            let mut masks = [0; 8];
            if let Some(fragment) = fragment {
                for output in &fragment.artifact.interface.outputs {
                    if let Some(mask) = masks.get_mut(output.location as usize) {
                        *mask |= 1 << output.component;
                    }
                }
            }
            let recipe = Arc::new(Recipe {
                _products: stages.iter().map(|stage| stage.product.clone()).collect(),
                stages: stages
                    .iter()
                    .map(|stage| p::Stage::new(&stage.artifact))
                    .collect::<Vec<_>>()
                    .into(),
                flags: stages
                    .iter()
                    .fold(v::ShaderStageFlags::empty(), |flags, stage| {
                        flags | native_shader::flags(stage.artifact.stage)
                    }),
                declarations: stages
                    .iter()
                    .flat_map(|stage| stage.declarations.iter().copied())
                    .collect::<Vec<_>>()
                    .into(),
                inputs,
                masks,
                selector: pipeline::final_selector(stages),
                mesh_primitive: pipeline::mesh_primitive(stages),
                has_fragment: fragment.is_some(),
                lower_fragment_origin: fragment.map_or(Ok(()), |stage| {
                    super::super::device::fragment_origin(&stage.artifact.spirv)
                }),
            });
            if self.entries.len() >= LIMIT {
                if let Some(old) = self.order.pop_front() {
                    self.entries.remove(&old);
                    self.evicted += 1;
                }
            }
            self.order.push_back(key.clone());
            self.entries.insert(key, recipe.clone());
            recipe
        };
        if self.requests.is_power_of_two() {
            eprintln!(
                "nvn: immutable native draw recipes requests={} reused={} built={} retained={} evicted={}; stage IO/masks/declarations reused, draw resources remain live",
                self.requests,
                self.hits,
                self.requests - self.hits,
                self.entries.len(),
                self.evicted
            );
        }
        recipe
    }
}
