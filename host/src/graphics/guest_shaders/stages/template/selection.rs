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
    material: Mutex<Vec<Prior>>,
    publication: Mutex<resident::Publication>,
    retirement: Mutex<Retirement>,
    registration_pending: AtomicBool,
    inputs: Mutex<super::geometry::Inputs>,
}

#[derive(Default)]
struct Retirement {
    owner: Weak<nvn::DormantReceipt>,
    generation: u64,
    registration: Registration,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Registration {
    #[default]
    Pending,
    Refused,
    Queued,
}

struct Prior {
    product: Weak<materials::Product>,
    scope: Weak<DescriptorScope>,
    words: Weak<[Option<u32>]>,
}

impl StageSite {
    pub(super) const INLINE_BYTES: usize = size_of::<Site>() + 2 * size_of::<usize>();

    pub(super) fn try_cached_packet(
        &self,
        input: &resident::PacketInputs<'_>,
        device: &mut Preparation,
    ) -> Option<Arc<StagePacket>> {
        let packet = self
            .0
            .publication
            .try_lock()
            .ok()?
            .try_cached(input, device)?;
        if self.0.registration_pending.load(Acquire) && device.has_dormant_input_room() {
            self.register(None, |owner, receipt, retry| {
                Some(device.nominate_dormant_inputs(owner, receipt, retry))
            });
        }
        Some(packet)
    }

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
        if self.0.registration_pending.load(Acquire) && device.has_dormant_input_room() {
            self.register(None, |owner, receipt, retry| {
                Some(device.nominate_dormant_inputs(owner, receipt, retry))
            });
        }
        result
    }

    /// Only an actual retired control-slot nomination supplies this receipt.
    /// Consuming or evicting that nomination revokes it without a site walk.
    pub(in crate::graphics) fn nominate(&self, generation: u64, owner: Weak<nvn::DormantReceipt>) {
        {
            let mut retirement = self.0.retirement.lock().unwrap();
            if generation < retirement.generation
                || (generation == retirement.generation && retirement.owner.ptr_eq(&owner))
            {
                return;
            }
            retirement.generation = generation;
            retirement.owner = owner;
            retirement.registration = Registration::Pending;
            self.0.registration_pending.store(true, Release);
        }
        // Never wait behind an admitted packet while retiring SDK authority.
        // A currently borrowed site registers after its packet completes.
        if let Ok(publication) = self.0.publication.try_lock() {
            self.register(Some(generation), |owner, receipt, _| {
                publication.nominate_dormant_inputs(owner, receipt)
            });
        }
    }

    fn register(
        &self,
        retired_generation: Option<u64>,
        nominate: impl FnOnce(
            &Arc<dyn nvn::DormantInputs>,
            &Arc<nvn::DormantReceipt>,
            bool,
        ) -> Option<bool>,
    ) {
        let mut retirement = self.0.retirement.lock().unwrap();
        if retired_generation.is_some_and(|generation| generation != retirement.generation) {
            return;
        }
        let Some(receipt) = retirement.owner.upgrade().filter(|owner| owner.live()) else {
            self.0.registration_pending.store(false, Release);
            return;
        };
        if retirement.registration != Registration::Queued {
            let owner: Arc<dyn nvn::DormantInputs> = self.0.clone();
            let retry = retirement.registration == Registration::Refused;
            if let Some(admitted) = nominate(&owner, &receipt, retry) {
                retirement.registration = if admitted {
                    Registration::Queued
                } else {
                    Registration::Refused
                };
                self.0.registration_pending.store(!admitted, Release);
            }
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
            .values(source, program, bindings, launch, "preview")?;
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
        let mut entries = self.0.material.lock().unwrap();
        let mut index = 0;
        while index < entries.len() {
            let Some(product) = entries[index].product.upgrade() else {
                entries.swap_remove(index);
                continue;
            };
            let key = &product.cache_key;
            if key.directories != directories || key.null_descriptor != null_descriptor {
                index += 1;
                continue;
            }
            if !std::ptr::eq(entries[index].words.as_ptr(), Arc::as_ptr(words)) {
                if !Arc::ptr_eq(&key.words, words) && key.words != *words {
                    index += 1;
                    continue;
                }
                entries[index].words = Arc::downgrade(words);
            }
            if !product.witnesses.is_empty() && entries[index].scope.as_ptr() != Arc::as_ptr(scope)
            {
                if !scope.qualifies_witnesses(&product.witnesses) {
                    entries.swap_remove(index);
                    return None;
                }
                entries[index].scope = Arc::downgrade(scope);
            }
            if index != 0 {
                entries.swap(0, index);
            }
            return Some(materials::Selected::loan(product));
        }
        None
    }

    pub(super) fn remember(
        &self,
        selected: &materials::Selected,
        scope: &Arc<DescriptorScope>,
        words: &Arc<[Option<u32>]>,
    ) {
        let mut entries = self.0.material.lock().unwrap();
        let nominated = selected.nominate();
        entries
            .retain(|prior| prior.product.strong_count() != 0 && !prior.product.ptr_eq(&nominated));
        if entries.len() == 4 {
            entries.pop();
        }
        entries.insert(
            0,
            Prior {
                product: nominated,
                scope: Arc::downgrade(scope),
                words: Arc::downgrade(words),
            },
        );
    }
}

impl nvn::DormantInputs for Site {
    fn reclaim(&self, receipt: &Arc<nvn::DormantReceipt>) -> Option<bool> {
        let mut retirement = self.retirement.try_lock().ok()?;
        if retirement.owner.as_ptr() != Arc::as_ptr(receipt) {
            // An older queue position cannot reclaim a newer nomination.
            return Some(false);
        }
        if !receipt.live() {
            retirement.registration = Registration::Pending;
            self.registration_pending.store(false, Release);
            return Some(false);
        }
        let mut publication = self.publication.try_lock().ok()?;
        let mut inputs = self.inputs.try_lock().ok()?;
        if !receipt.live() {
            retirement.registration = Registration::Pending;
            self.registration_pending.store(false, Release);
            return Some(false);
        }
        let old = std::mem::take(&mut *publication);
        let snapshots = inputs.retire_snapshots();
        retirement.registration = Registration::Pending;
        self.registration_pending.store(true, Release);
        drop(inputs);
        drop(publication);
        drop(retirement);
        // Immutable source/IO procedures remain installed. Current packets own
        // every admitted Span; release only this dormant site's cached inputs.
        drop(old);
        drop(snapshots);
        Some(true)
    }
}
