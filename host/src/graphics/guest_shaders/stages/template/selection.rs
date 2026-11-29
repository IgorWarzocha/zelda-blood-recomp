//! One original recorder stage owns scalar inputs and physical publications.
//! Its material nomination remains weak and grants no descriptor authority.
use super::*;

#[derive(Clone, Default)]
pub(in crate::graphics) struct StageSite(Arc<Site>);

#[derive(Default)]
struct Site {
    material: Mutex<Vec<Prior>>,
    publication: Mutex<resident::Publication>,
    inputs: Mutex<super::geometry::Inputs>,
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
        self.0
            .publication
            .try_lock()
            .ok()?
            .try_cached(input, device)
    }

    pub(super) fn packet(
        &self,
        input: &resident::PacketInputs<'_>,
        cache: &resident::NativeCache,
        device: &mut Preparation,
    ) -> Result<Arc<StagePacket>, BootFault> {
        self.0
            .publication
            .lock()
            .map_err(fault)?
            .packet(input, cache, device)
    }

    /// ReBAR publication slabs are strictly transient and never pinned by a
    /// dormant stage site, so control-book retirement needs no weak registration.
    pub(in crate::graphics) fn nominate(&self, _generation: u64, _owner: Weak<nvn::DormantReceipt>) {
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
