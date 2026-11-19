//! Immutable draw assembly, indexed by the inputs of each constructor.
//! None of these owners grants authority over draw resources.
use super::*;
use crate::{native::fast_map::FastMap, record::VertexStream};
use std::{collections::VecDeque, hash::Hash};

const LIMIT: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Formats {
    slots: [v::Format; 8],
    len: usize,
}

impl Formats {
    fn new(formats: &[v::Format]) -> Self {
        // Actual render targets have eight slots, including explicit holes.
        let mut slots = [v::Format::UNDEFINED; 8];
        slots[..formats.len()].copy_from_slice(formats);
        Self {
            slots,
            len: formats.len(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Geometry {
    sources: [Option<[u8; 32]>; 5],
    scalar_formats: [u8; 16],
    outputs: Formats,
    geometry_primitive: i32,
    patch_size: u32,
}

impl Geometry {
    pub(super) fn new(
        state: &Snapshot,
        draw: &Draw,
        sources: &[BoundSource],
        formats: &[v::Format],
    ) -> Self {
        let mut identities = [None; 5];
        let mut vertex = false;
        let mut geometry_primitive = 0;
        let mut patch_size = 0;
        for (index, bound) in sources.iter().enumerate() {
            identities[index] = Some(bound.source.identity());
            // info() is source-owned and immutable. Its errors still go
            // through the original constructor; only successes are retained.
            match bound.source.info().map(|info| info.stage) {
                Ok(n::Stage::Vertex) => vertex = true,
                Ok(n::Stage::Geometry) => geometry_primitive = draw.primitive,
                Ok(n::Stage::TessControl) => patch_size = state.patch_size,
                _ => {}
            }
        }
        Self {
            sources: identities,
            scalar_formats: if vertex {
                state.attributes.map(|word| word as u8)
            } else {
                [0; 16]
            },
            outputs: Formats::new(formats),
            geometry_primitive,
            patch_size,
        }
    }
}

pub(super) struct Declaration {
    pub recipe: Arc<recipe::Recipe>,
    pub layout: vertex::Layout,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Fetch {
    recipe: usize,
    attributes: [u32; 16],
    streams: [VertexStream; 16],
}

impl Fetch {
    pub(super) fn new(state: &Snapshot, recipe: &Arc<recipe::Recipe>) -> Self {
        Self {
            recipe: Arc::as_ptr(recipe) as usize,
            attributes: state.attributes,
            streams: state.streams,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Fixed {
    declaration: usize,
    primitive: i32,
    formats: Formats,
    depth: v::Format,
    stencil: v::Format,
    samples: u32,
    mesh: bool,
    rates: [u32; 16],
    combiner: v::FragmentShadingRateCombinerOpKHR,
    negative_one_to_one: bool,
    blend: [u64; 8],
    color: u32,
    channel_mask: u32,
    restart: bool,
    patch_size: u32,
    polygon: u32,
    depth_word: u64,
    sample_mask: u32,
    alpha_to_coverage: bool,
    line_width: u32,
    stencil_words: [[u32; 3]; 2],
    depth_clamp: bool,
    discard: bool,
    polygon_offset: [u32; 3],
    blend_color: [u32; 4],
}

impl Fixed {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        state: &Snapshot,
        declaration: &Arc<Declaration>,
        primitive: i32,
        formats: &[v::Format],
        depth: v::Format,
        stencil: v::Format,
        samples: u32,
        mesh: bool,
        shading: g::ShadingRateState,
        negative_one_to_one: bool,
    ) -> Self {
        // Complete inputs of native_graphics_plan, not just the baked PSO
        // key: the decoded dynamic state is also consumed on every draw.
        // Device capabilities are fixed for this renderer's lifetime.
        Self {
            declaration: Arc::as_ptr(declaration) as usize,
            primitive,
            formats: Formats::new(formats),
            depth,
            stencil,
            samples,
            mesh,
            rates: shading.primitive_rates,
            combiner: shading.combiner,
            negative_one_to_one,
            blend: state.blend,
            color: state.color & 0xfff,
            channel_mask: state.channel_mask,
            restart: state.restart.is_some(),
            patch_size: state.patch_size,
            polygon: state.polygon,
            depth_word: state.depth,
            sample_mask: state.sample_mask,
            alpha_to_coverage: state.alpha_to_coverage,
            line_width: state.line_width.to_bits(),
            stencil_words: state.stencil,
            depth_clamp: state.depth_clamp,
            discard: state.discard,
            polygon_offset: state.polygon_offset.map(f32::to_bits),
            blend_color: state.blend_color.map(f32::to_bits),
        }
    }
}

pub(super) struct PreparedDraw {
    // Both pointer witnesses retain their original owner: declaration ->
    // recipe -> products. Queue/resource bindings are never retained here.
    pub declaration: Arc<Declaration>,
    pub plan: preflight::Plan,
    pub primitive: i32,
}

pub(super) struct Bounded<K, V> {
    entries: FastMap<K, V>,
    order: VecDeque<K>,
}

impl<K, V> Default for Bounded<K, V> {
    fn default() -> Self {
        Self {
            entries: FastMap::default(),
            order: VecDeque::new(),
        }
    }
}

impl<K: Clone + Eq + Hash, V: Clone> Bounded<K, V> {
    pub(super) fn get(&self, key: &K) -> Option<V> {
        self.entries.get(key).cloned()
    }

    pub(super) fn insert(&mut self, key: K, value: V) {
        debug_assert!(!self.entries.contains_key(&key));
        if self.entries.len() >= LIMIT
            && let Some(old) = self.order.pop_front()
        {
            self.entries.remove(&old);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }
}

#[derive(Default)]
pub(super) struct Assembly {
    pub sources: Bounded<([Option<u64>; 8], bool, bool), Arc<[BoundSource]>>,
    pub stage_links: Bounded<(usize, usize), Arc<native_shader::LinkedStage>>,
    pub linked_stages: u64,
    pub tape_launches: u64,
    pub static_slots: u64,
    pub geometry: Bounded<Geometry, Arc<[native_shader::QualifiedSpecialization]>>,
    pub fetch: Bounded<Fetch, Arc<Declaration>>,
    pub ready: Bounded<Fixed, Arc<PreparedDraw>>,
    pub elided_geometry: u64,
    pub elided_fetch: u64,
    preflights: u64,
    elided_plan: u64,
    elided_fixed: u64,
    elided_output: u64,
}

impl Assembly {
    pub(super) fn preflight(&mut self, hit: Option<&PreparedDraw>) {
        self.preflights += 1;
        if let Some(draw) = hit {
            self.elided_plan += 1;
            if let Some(state) = draw.plan.fixed_state {
                self.elided_fixed += 1;
                self.elided_output += u64::from(state.output.is_some());
            }
        }
        if self.preflights.is_power_of_two() {
            self.report();
        }
    }

    fn report(&self) {
        eprintln!(
            "nvn: draw stream tape_launches={} linked_stages={} static_descriptor_instructions_elided={} (current bindings and fault roots)",
            self.tape_launches, self.linked_stages, self.static_slots
        );
        eprintln!(
            "nvn: draw assembly preflights={} elided stage_specs={} vertex_layouts={} generic_keys_and_lookups={} dynamic_fixed={} dynamic_output={}",
            self.preflights,
            self.elided_geometry,
            self.elided_fetch,
            self.elided_plan,
            self.elided_fixed,
            self.elided_output,
        );
    }
}

impl Drop for Assembly {
    fn drop(&mut self) {
        if self.preflights != 0 || self.elided_geometry != 0 {
            self.report();
        }
    }
}
