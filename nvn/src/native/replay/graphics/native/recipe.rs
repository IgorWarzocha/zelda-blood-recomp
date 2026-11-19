//! Address-free draw interfaces derived once from immutable stage products.
use super::*;
use native_shader::{metadata, pipeline as p};
use std::collections::{HashMap, VecDeque};
use std::sync::Weak;

const LIMIT: usize = 4096;

type Owners = [usize; 8];

fn owners<'a>(stages: impl Iterator<Item = &'a Arc<metadata::Product>>) -> Option<Owners> {
    let mut key = [0; 8];
    for (index, stage) in stages.enumerate() {
        *key.get_mut(index)? = Arc::as_ptr(stage) as usize;
    }
    Some(key)
}

fn portable_scalar(scalar: n::Scalar) -> shader::ScalarType {
    match scalar {
        n::Scalar::Float => shader::ScalarType::Float,
        n::Scalar::Sint => shader::ScalarType::Sint,
        n::Scalar::Uint => shader::ScalarType::Uint,
    }
}

pub(super) struct Recipe {
    pub images: std::sync::Mutex<g::ImageBindingGroups>,
    pub products: Vec<Arc<metadata::Product>>,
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

impl Recipe {
    pub(super) fn vertex_layout(&self, state: &Snapshot) -> Result<vertex::Layout, Error> {
        vertex::Layout::new(state, self.inputs.as_ref().map_err(Clone::clone)?)
    }

    pub(super) fn matches<'a>(
        &self,
        products: impl ExactSizeIterator<Item = &'a Arc<metadata::Product>>,
    ) -> bool {
        self.products.len() == products.len()
            && self
                .products
                .iter()
                .zip(products)
                .all(|(a, b)| Arc::ptr_eq(a, b))
    }
}

#[derive(Default)]
pub(in crate::native::replay) struct Recipes {
    pub(super) assembly: assembly::Assembly,
    entries: HashMap<Vec<metadata::Identity>, Arc<Recipe>>,
    owners: HashMap<Owners, Weak<Recipe>>,
    order: VecDeque<Vec<metadata::Identity>>,
    requests: u64,
    hits: u64,
    evicted: u64,
}

impl Recipes {
    pub(in crate::native::replay) fn note_static_slots(&mut self, skipped: usize) {
        self.assembly.static_slots += skipped as u64;
    }
    pub(in crate::native::replay) fn note_tape_launch(&mut self) {
        self.assembly.tape_launches += 1;
    }
    pub(super) fn get<'a>(
        &mut self,
        stages: impl Iterator<Item = &'a Arc<metadata::Product>> + Clone,
    ) -> Arc<Recipe> {
        self.requests += 1;
        let owned = owners(stages.clone());
        if let Some(recipe) = owned
            .as_ref()
            .and_then(|key| self.owners.get(key))
            .and_then(Weak::upgrade)
        {
            self.hits += 1;
            self.report();
            return recipe;
        }
        // The bounded recipe itself retains every immutable Product used by
        // the pointer key. Equivalent replacement owners keep the semantic path.
        let key: Vec<_> = stages.clone().map(|stage| stage.identity()).collect();
        let recipe = if let Some(recipe) = self.entries.get(&key) {
            self.hits += 1;
            recipe.clone()
        } else {
            let mut inputs = Ok(shader::Locations::default());
            if let Some(vertex) = stages
                .clone()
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
                .clone()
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
                images: std::sync::Mutex::default(),
                products: stages.clone().cloned().collect(),
                stages: stages
                    .clone()
                    .map(|stage| p::Stage::new(&stage.artifact))
                    .collect::<Vec<_>>()
                    .into(),
                flags: stages
                    .clone()
                    .fold(v::ShaderStageFlags::empty(), |flags, stage| {
                        flags | native_shader::flags(stage.artifact.stage)
                    }),
                declarations: stages
                    .clone()
                    .flat_map(|stage| stage.declarations.iter().copied())
                    .collect::<Vec<_>>()
                    .into(),
                inputs,
                masks,
                selector: pipeline::final_selector(stages.clone()),
                mesh_primitive: pipeline::mesh_primitive(stages),
                has_fragment: fragment.is_some(),
                lower_fragment_origin: fragment.map_or(Ok(()), |stage| {
                    super::super::device::fragment_origin(&stage.artifact.spirv)
                }),
            });
            if self.entries.len() >= LIMIT {
                if let Some(old) = self.order.pop_front() {
                    if let Some(old) = self.entries.remove(&old)
                        && let Some(key) = owners(old.products.iter())
                    {
                        self.owners.remove(&key);
                    }
                    self.evicted += 1;
                }
            }
            self.order.push_back(key.clone());
            self.entries.insert(key, recipe.clone());
            recipe
        };
        if let Some(key) = owned
            && owners(recipe.products.iter()) == Some(key)
        {
            self.owners.insert(key, Arc::downgrade(&recipe));
        }
        self.report();
        recipe
    }

    fn report(&self) {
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
    }
}
