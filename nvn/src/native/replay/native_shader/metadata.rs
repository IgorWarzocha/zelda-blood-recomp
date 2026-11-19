//! Compiler products, not execution roots, descriptor resources or fault tickets.
use super::*;
use std::collections::{HashMap, VecDeque};
use std::sync::Weak;

const LIMIT: usize = 4096;

#[derive(Clone, Eq, PartialEq, Hash)]
pub(in crate::native::replay) struct Identity {
    artifact: usize,
    source: [u8; 32],
    declarations: Arc<[g::DescriptorBinding]>,
}

pub(in crate::native::replay) struct Product {
    key: Identity,
    pub(super) source_plan: Arc<SourcePlan>,
    pub artifact: Arc<n::Artifact>,
    pub identity: [u8; 32],
    pub specialization: n::Specialization,
    pub declarations: Arc<[g::DescriptorBinding]>,
    pub compute_key: Option<pipeline::Key>,
    pub(super) request_recorded: std::sync::atomic::AtomicBool,
}

pub(super) struct SourcePlan {
    pub analysis: Arc<n::Analysis>,
    pub scalars: n::ScalarProgram,
    pub hint_keys: Vec<n::GlobalHintKey>,
    pub image_handles: images::HandleRecipe,
    pub sampled_shape: Option<Arc<images::SampledShape>>,
}

struct LiveLookup {
    // Image fields are deliberately absent. The exact immutable plan owner
    // below supplies types, runtime-array policy and declarations together.
    specialization: n::Specialization,
    images: Weak<images::Plan>,
    product: Weak<Product>,
}

impl SourcePlan {
    fn new(analysis: Arc<n::Analysis>) -> Self {
        let scalars = n::ScalarProgram::new(
            analysis
                .global_roots
                .iter()
                .map(|root| &root.extent)
                .chain(
                    analysis
                        .indexed_global_roots
                        .iter()
                        .map(|root| &root.extent),
                )
                .filter_map(|extent| extent.displacement.as_ref())
                .flat_map(|displacement| displacement.terms.iter()),
        );
        let hint_keys = analysis.global_hint_keys();
        let image_handles = images::HandleRecipe::new(&analysis);
        let sampled_shape = images::SampledShape::new(&analysis).map(Arc::new);
        Self {
            analysis,
            scalars,
            hint_keys,
            image_handles,
            sampled_shape,
        }
    }
}

impl Product {
    pub fn identity(&self) -> Identity {
        self.key.clone()
    }
}

#[derive(Default)]
pub(in crate::native::replay) struct Products {
    entries: HashMap<[u8; 32], Vec<Arc<Product>>>,
    live: HashMap<[u8; 32], LiveLookup>,
    order: VecDeque<Identity>,
    requests: u64,
    hits: u64,
    evicted: u64,
}

impl Products {
    /// The plan has already passed this operation's ordinary image admission.
    /// Its immutable type vectors need neither copying nor comparison again.
    pub(super) fn get_live(
        &mut self,
        identity: [u8; 32],
        specialization: &n::Specialization,
        images: &Arc<images::Plan>,
        anticipated: bool,
    ) -> Option<Arc<Product>> {
        let lookup = self.live.get(&identity)?;
        if !std::ptr::eq(lookup.images.as_ptr(), Arc::as_ptr(images))
            || &lookup.specialization != specialization
        {
            return None;
        }
        let product = lookup.product.upgrade()?;
        if !anticipated
            && !product
                .request_recorded
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            return None;
        }
        self.requests += 1;
        self.hits += 1;
        self.report();
        Some(product)
    }

    pub(super) fn remember_live(
        &mut self,
        identity: [u8; 32],
        specialization: n::Specialization,
        images: &Arc<images::Plan>,
        product: &Arc<Product>,
    ) {
        // Weak plan ownership prevents allocation identity reuse without
        // retaining descriptor definitions or extending the product budget.
        self.live.insert(
            identity,
            LiveLookup {
                specialization,
                images: Arc::downgrade(images),
                product: Arc::downgrade(product),
            },
        );
    }

    pub(super) fn source_plan(&self, identity: &[u8; 32]) -> Option<&SourcePlan> {
        self.entries
            .get(identity)?
            .first()
            .map(|product| product.source_plan.as_ref())
    }

    pub(super) fn contains_live_request(
        &self,
        identity: [u8; 32],
        specialization: &n::Specialization,
        declarations: &Arc<[g::DescriptorBinding]>,
    ) -> bool {
        self.find(identity, specialization, declarations)
            .is_some_and(|product| {
                product
                    .request_recorded
                    .load(std::sync::atomic::Ordering::Relaxed)
            })
    }

    fn find(
        &self,
        identity: [u8; 32],
        specialization: &n::Specialization,
        declarations: &Arc<[g::DescriptorBinding]>,
    ) -> Option<&Arc<Product>> {
        self.entries.get(&identity)?.iter().find(|product| {
            product.specialization.same_executable(specialization)
                && &product.declarations == declarations
        })
    }

    pub fn get(
        &mut self,
        identity: [u8; 32],
        analysis: &Arc<n::Analysis>,
        specialization: n::Specialization,
        declarations: Arc<[g::DescriptorBinding]>,
        caps: vk::NativeCapabilities,
        compile: impl FnOnce(&n::Specialization) -> Result<Arc<n::Artifact>, Error>,
    ) -> Result<Arc<Product>, Error> {
        self.requests += 1;
        let product = if let Some(product) = self.find(identity, &specialization, &declarations) {
            let product = product.clone();
            self.hits += 1;
            product
        } else {
            let artifact = compile(&specialization)?;
            validate(&artifact, caps)?;
            // Share source-only layout across typed variants. Its retained
            // analysis owns source facts for exactly the existing product lifetime.
            let source_plan = self
                .entries
                .get(&identity)
                .and_then(|products| products.first())
                .map(|product| product.source_plan.clone())
                .unwrap_or_else(|| Arc::new(SourcePlan::new(analysis.clone())));
            // Keep the compiler-owned artifact alive through every retained
            // product identity; the pre-compile key compares ALL static facts.
            let key = Identity {
                artifact: Arc::as_ptr(&artifact) as usize,
                source: identity,
                declarations: declarations.clone(),
            };
            let compute_key = (artifact.stage == n::Stage::Compute)
                .then(|| pipeline::compute_key(&artifact, declarations.clone(), caps));
            let product = Arc::new(Product {
                key: key.clone(),
                source_plan,
                artifact,
                identity,
                specialization,
                declarations,
                compute_key,
                request_recorded: std::sync::atomic::AtomicBool::new(false),
            });
            if self.order.len() >= LIMIT {
                if let Some(old) = self.order.pop_front() {
                    let products = self.entries.get_mut(&old.source).ok_or(Error::Argument)?;
                    products.retain(|product| product.key != old);
                    if products.is_empty() {
                        self.entries.remove(&old.source);
                    }
                    self.live.remove(&old.source);
                    self.evicted += 1;
                }
            }
            self.order.push_back(key.clone());
            self.entries
                .entry(identity)
                .or_default()
                .push(product.clone());
            product
        };
        self.report();
        Ok(product)
    }

    fn report(&self) {
        if self.requests.is_power_of_two() {
            eprintln!(
                "nvn: immutable native stage products requests={} reused={} built={} retained={} evicted={}; execution resources and fault tickets remain live",
                self.requests,
                self.hits,
                self.requests - self.hits,
                self.order.len(),
                self.evicted
            );
        }
    }
}

fn validate(artifact: &n::Artifact, caps: vk::NativeCapabilities) -> Result<(), Error> {
    let required = artifact.interface.required_features;
    if (required.storage8 && !(caps.storage_buffer8 && caps.shader_int8))
        || (required.storage16 && !(caps.storage_buffer16 && caps.shader_int16))
        || (required.buffer_int64_atomics && !caps.buffer_int64_atomics)
        || (required.shared_int64_atomics && !caps.shared_int64_atomics)
        || (required.cooperative_matrix && !caps.cooperative_matrix)
        || (required.preserved_float16 && !caps.preserved_float16)
        || (required.denorm_flush_32 && !caps.denorm_flush_32)
        || (required.runtime_descriptor_array
            && !(caps.runtime_descriptor_array && caps.descriptor_heap))
        || (required.storage_image_read_without_format && !caps.storage_image_read_without_format)
        || (required.storage_image_write_without_format && !caps.storage_image_write_without_format)
    {
        return Err(Error::Unsupported(format!(
            "native Ampere artifact requires unavailable device features: {required:?}"
        )));
    }
    if artifact
        .interface
        .images
        .iter()
        .any(|image| image.multisampled && image.kind == n::ImageKind::Storage)
        && !caps.storage_image_multisample
    {
        return Err(Error::Unsupported("native Ampere requires storageImageMultisample for an actual multisampled storage binding".into()));
    }
    Ok(())
}
