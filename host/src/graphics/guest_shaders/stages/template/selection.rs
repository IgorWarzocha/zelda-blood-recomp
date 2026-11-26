//! One original recorder stage owns scalar inputs and physical publications.
//! Its material nomination remains weak and grants no descriptor authority.
use super::*;
use std::sync::atomic::{
    AtomicBool,
    Ordering::{Acquire, Release},
};

#[derive(Clone, Default)]
pub(in crate::graphics) struct StageSite(Arc<Site>);

#[derive(Default)]
struct Site {
    material: Mutex<Option<Prior>>,
    publication: Mutex<resident::Publication>,
    retirement: Mutex<Retirement>,
    nominated: AtomicBool,
    inputs: Mutex<super::geometry::Inputs>,
}

#[derive(Default)]
struct Retirement {
    owner: Weak<AtomicBool>,
    generation: u64,
    queued: bool,
}

struct Prior {
    product: Weak<materials::Product>,
    scope: Weak<DescriptorScope>,
    words: Weak<[Option<u32>]>,
}

impl StageSite {
    pub(super) fn packet(
        &self,
        input: &resident::PacketInputs<'_>,
        cache: &resident::NativeCache,
        device: &mut Preparation,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let result = self
            .0
            .publication
            .lock()
            .map_err(fault)?
            .packet(input, cache, device);
        if self.0.nominated.load(Acquire) {
            self.register(|owner| device.nominate_dormant_inputs(owner));
        }
        result
    }

    /// Only an actual retired control-slot nomination supplies this receipt.
    /// Consuming or evicting that nomination revokes it without a site walk.
    pub(in crate::graphics) fn nominate(&self, generation: u64, owner: Weak<AtomicBool>) {
        {
            let mut retirement = self.0.retirement.lock().unwrap();
            if generation < retirement.generation {
                return;
            }
            retirement.generation = generation;
            retirement.owner = owner;
        }
        self.0.nominated.store(true, Release);
        // Never wait behind an admitted packet while retiring SDK authority.
        // A currently borrowed site registers after its packet completes.
        if let Ok(publication) = self.0.publication.try_lock() {
            self.register(|owner| publication.nominate_dormant_inputs(owner));
        }
    }

    fn register(&self, nominate: impl FnOnce(&Arc<dyn nvn::DormantInputs>) -> bool) {
        let mut retirement = self.0.retirement.lock().unwrap();
        if !retirement
            .owner
            .upgrade()
            .is_some_and(|owner| owner.load(Acquire))
        {
            self.0.nominated.store(false, Release);
        } else if !retirement.queued {
            let owner: Arc<dyn nvn::DormantInputs> = self.0.clone();
            retirement.queued = nominate(&owner);
        }
    }

    pub(super) fn preview_words(
        &self,
        source: &n::Source,
        program: &Arc<super::program::Program>,
        bindings: &dyn BindingRead,
        launch: Launch,
    ) -> Result<Arc<[Option<u32>]>, BootFault> {
        let (_, words, _) = self
            .0
            .inputs
            .lock()
            .map_err(fault)?
            .values(source, program, bindings, launch)?;
        Ok(words)
    }

    pub(super) fn capture_geometry(
        &self,
        source: &n::Source,
        program: &Arc<super::program::Program>,
        bindings: &dyn BindingRead,
        launch: Launch,
    ) -> Result<super::geometry::Capture, BootFault> {
        self.0
            .inputs
            .lock()
            .map_err(fault)?
            .capture(source, program, bindings, launch)
    }

    /// Fresh table bytes add only their actual descendant windows to the
    /// pure geometry. Physical mapping still runs on the current owners.
    pub(super) fn operands(
        &self,
        banks: Arc<Banks>,
        geometry: &super::geometry::Geometry,
        extra: Vec<Window>,
    ) -> resident::Operands {
        self.0
            .inputs
            .lock()
            .unwrap()
            .operands(banks, geometry, extra)
    }

    pub(super) fn lend(
        &self,
        words: &Arc<[Option<u32>]>,
        directories: [u64; 2],
        null_descriptor: bool,
        scope: &Arc<DescriptorScope>,
    ) -> Option<materials::Selected> {
        let mut owner = self.0.material.lock().unwrap();
        let prior = owner.as_mut()?;
        // The current submission has already admitted this exact descriptor
        // book/mapping. A changed book re-enters exact slot qualification, even
        // when the handle words and directory object IDs happen to be equal.
        let product = prior.product.upgrade()?;
        if !product.witnesses.is_empty() && prior.scope.as_ptr() != Arc::as_ptr(scope) {
            return None;
        }
        let key = &product.cache_key;
        if key.directories != directories || key.null_descriptor != null_descriptor {
            return None;
        }
        if !std::ptr::eq(prior.words.as_ptr(), Arc::as_ptr(words)) {
            if !Arc::ptr_eq(&key.words, words) && key.words != *words {
                return None;
            }
            prior.words = Arc::downgrade(words);
        }
        Some(materials::Selected::loan(product))
    }

    pub(super) fn remember(
        &self,
        selected: &materials::Selected,
        scope: &Arc<DescriptorScope>,
        words: &Arc<[Option<u32>]>,
    ) {
        *self.0.material.lock().unwrap() = Some(Prior {
            product: selected.nominate(),
            scope: Arc::downgrade(scope),
            words: Arc::downgrade(words),
        });
    }
}

impl nvn::DormantInputs for Site {
    fn reclaim(&self) -> Option<bool> {
        let mut retirement = self.retirement.try_lock().ok()?;
        let owner = retirement.owner.upgrade();
        if owner.as_ref().is_none_or(|owner| !owner.load(Acquire)) {
            retirement.queued = false;
            self.nominated.store(false, Release);
            return Some(false);
        }
        let mut publication = self.publication.try_lock().ok()?;
        let mut inputs = self.inputs.try_lock().ok()?;
        let mut material = self.material.try_lock().ok()?;
        if !owner.unwrap().load(Acquire) {
            retirement.queued = false;
            self.nominated.store(false, Release);
            return Some(false);
        }
        let old = (
            std::mem::take(&mut *publication),
            std::mem::take(&mut *inputs),
            material.take(),
        );
        retirement.queued = false;
        drop(material);
        drop(inputs);
        drop(publication);
        drop(retirement);
        // Immutable source/IO procedures remain installed. Current packets own
        // every admitted Span; release only this dormant site's cached inputs.
        drop(old);
        Some(true)
    }
}
