//! One original recorder stage owns scalar inputs and physical publications.
//! Its material nomination remains weak and grants no descriptor authority.
use super::*;

#[derive(Clone, Default)]
pub(in crate::graphics) struct StageSite(Arc<Site>);

#[derive(Default)]
struct SiteCapture {
    inputs: super::geometry::Inputs,
    material: Vec<Prior>,
}

#[derive(Default)]
struct Site {
    capture: Mutex<SiteCapture>,
    publication: Mutex<resident::Publication>,
}

struct Prior {
    product: Weak<materials::Product>,
    scope: Weak<DescriptorScope>,
    words: Weak<[Option<u32>]>,
}

/// Shared per-`StageTemplate` material loan cache so brand-new cold `StageSite`s
/// (after frustum culling or new control-memory slots) avoid `recipes.select_material`.
/// Hash-indexed by `(directories, null_descriptor, words)` for O(1) lookup with one upgrade.
const TEMPLATE_MATERIALS_LIMIT: usize = 1024;

#[derive(Default)]
struct TemplateMaterialTable {
    buckets: platform::fast_hash::FastHashMap<u64, smallvec::SmallVec<[Prior; 2]>>,
    order: std::collections::VecDeque<u64>,
    count: usize,
}

#[inline]
fn material_loan_key(words: &[Option<u32>], directories: [u64; 2], null_descriptor: bool) -> u64 {
    use std::hash::Hasher;
    let mut h = platform::fast_hash::FastHasher::default();
    h.write_u64(directories[0]);
    h.write_u64(directories[1]);
    h.write_u64(u64::from(null_descriptor));
    h.write_usize(words.len());
    for word in words {
        let encoded = match word {
            Some(v) => (1u64 << 32) | u64::from(*v),
            None => 0,
        };
        h.write_u64(encoded);
    }
    h.finish()
}

#[derive(Default)]
pub(super) struct TemplateMaterials {
    entries: RwLock<TemplateMaterialTable>,
}

impl TemplateMaterials {
    pub(super) fn lend(
        &self,
        words: &Arc<[Option<u32>]>,
        directories: [u64; 2],
        null_descriptor: bool,
        scope: &Arc<DescriptorScope>,
    ) -> Option<materials::Selected> {
        let key_hash = material_loan_key(words, directories, null_descriptor);
        let table = self.entries.read().ok()?;
        let bucket = table.buckets.get(&key_hash)?;
        for entry in bucket.iter() {
            let Some(product) = entry.product.upgrade() else {
                continue;
            };
            let key = &product.cache_key;
            if key.directories != directories || key.null_descriptor != null_descriptor {
                continue;
            }
            if !std::ptr::eq(entry.words.as_ptr(), Arc::as_ptr(words))
                && !Arc::ptr_eq(&key.words, words)
                && key.words != *words
            {
                continue;
            }
            if !product.witnesses.is_empty()
                && entry.scope.as_ptr() != Arc::as_ptr(scope)
                && !scope.qualifies_witnesses(&product.witnesses)
            {
                continue;
            }
            product.touch();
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
        let key_hash = material_loan_key(
            &selected.cache_key.words,
            selected.cache_key.directories,
            selected.cache_key.null_descriptor,
        );
        let Ok(mut guard) = self.entries.write() else {
            return;
        };
        let table = &mut *guard;
        let nominated = selected.nominate();
        let prior = Prior {
            product: nominated.clone(),
            scope: Arc::downgrade(scope),
            words: Arc::downgrade(words),
        };
        if let Some(bucket) = table.buckets.get_mut(&key_hash) {
            let before = bucket.len();
            bucket.retain(|p| p.product.strong_count() != 0 && !p.product.ptr_eq(&nominated));
            table.count -= before - bucket.len();
            if bucket.len() >= 8 {
                bucket.pop();
                table.count -= 1;
            }
            bucket.insert(0, prior);
            table.count += 1;
        } else {
            let mut bucket = smallvec::SmallVec::new();
            bucket.push(prior);
            table.buckets.insert(key_hash, bucket);
            table.order.push_back(key_hash);
            table.count += 1;
        }
        while table.count > TEMPLATE_MATERIALS_LIMIT && table.order.len() > 1 {
            let Some(old_key) = table.order.pop_front() else {
                break;
            };
            if old_key == key_hash {
                table.order.push_back(old_key);
                continue;
            }
            if let Some(bucket) = table.buckets.remove(&old_key) {
                table.count -= bucket.len();
            }
        }
    }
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
        shared_templates: &resident::TemplateCache,
        device: &mut Preparation,
    ) -> Result<Arc<StagePacket>, BootFault> {
        self.0.publication.lock().map_err(fault)?.packet(
            input,
            cache,
            Some(shared_templates),
            device,
        )
    }

    /// ReBAR publication slabs are strictly transient and never pinned by a
    /// dormant stage site, so control-book retirement needs no weak registration.
    pub(in crate::graphics) fn nominate(
        &self,
        _generation: u64,
        _owner: Weak<nvn::DormantReceipt>,
    ) {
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
            .capture
            .lock()
            .map_err(fault)?
            .inputs
            .values(source, program, bindings, launch, "preview")?;
        Ok(words)
    }

    pub(super) fn capture_and_lend(
        &self,
        source: &n::Source,
        program: &Arc<super::program::Program>,
        bindings: &dyn BindingRead,
        launch: Launch,
        directories: [u64; 2],
        null_descriptor: bool,
        scope: &Arc<DescriptorScope>,
    ) -> Result<(super::geometry::Capture, Option<materials::Selected>), BootFault> {
        let mut guard = self.0.capture.lock().map_err(fault)?;
        let capture = guard.inputs.capture(source, program, bindings, launch)?;
        let lent = Self::lend_from(
            &mut guard.material,
            &capture.words,
            directories,
            null_descriptor,
            scope,
        );
        Ok((capture, lent))
    }

    fn lend_from(
        entries: &mut Vec<Prior>,
        words: &Arc<[Option<u32>]>,
        directories: [u64; 2],
        null_descriptor: bool,
        scope: &Arc<DescriptorScope>,
    ) -> Option<materials::Selected> {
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
            product.touch();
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
        let mut guard = self.0.capture.lock().unwrap();
        let entries = &mut guard.material;
        let nominated = selected.nominate();
        entries
            .retain(|prior| prior.product.strong_count() != 0 && !prior.product.ptr_eq(&nominated));
        if entries.len() == 16 {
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
