//! One original recorder stage owns scalar inputs and physical publications.
//! Its material nomination remains weak and grants no descriptor authority.
use super::*;

#[derive(Clone, Default)]
pub(in crate::graphics) struct StageSite(Option<Arc<Site>>);

#[derive(Default)]
struct SiteCapture {
    inputs: super::geometry::Inputs,
    material: Vec<Prior>,
}

#[derive(Default)]
struct Site {
    capture: Mutex<SiteCapture>,
    /// Lazily allocated on first `StageSite::packet` miss (~10 KB struct avoided on
    /// every draw that hits `StageTemplate::packets` / `THREAD_PUBLICATION`).
    publication: Mutex<Option<Box<resident::Publication>>>,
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
const THREAD_TMPL_MAT_SETS: usize = 512;
const THREAD_TMPL_MAT_WAYS: usize = 4;
const THREAD_TMPL_MAT_LEN: usize = THREAD_TMPL_MAT_SETS * THREAD_TMPL_MAT_WAYS;

struct ThreadTemplateMaterial {
    owner_ptr: usize,
    key_hash: u64,
    prior: Prior,
}

struct ThreadTemplateMaterials {
    entries: Vec<Option<ThreadTemplateMaterial>>,
}

impl ThreadTemplateMaterials {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.entries.resize_with(THREAD_TMPL_MAT_LEN, || None);
        }
    }
}

thread_local! {
    static THREAD_TEMPLATE_MATERIALS: std::cell::RefCell<ThreadTemplateMaterials> =
        const { std::cell::RefCell::new(ThreadTemplateMaterials::new()) };
}

#[inline]
fn thread_tmpl_mat_set(owner_ptr: usize, key_hash: u64) -> usize {
    let h = key_hash ^ (owner_ptr as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    (((h ^ (h >> 32)) as usize) & (THREAD_TMPL_MAT_SETS - 1)) * THREAD_TMPL_MAT_WAYS
}

fn remember_thread_tmpl_mat(
    owner_ptr: usize,
    key_hash: u64,
    product: &Arc<materials::Product>,
    scope: &Arc<DescriptorScope>,
    words: &Arc<[Option<u32>]>,
) {
    let base = thread_tmpl_mat_set(owner_ptr, key_hash);
    let fresh = ThreadTemplateMaterial {
        owner_ptr,
        key_hash,
        prior: Prior {
            product: Arc::downgrade(product),
            scope: Arc::downgrade(scope),
            words: Arc::downgrade(words),
        },
    };
    THREAD_TEMPLATE_MATERIALS.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.ensure_init();
        let target = Arc::as_ptr(product);
        for way in 0..THREAD_TMPL_MAT_WAYS {
            let idx = base + way;
            if let Some(e) = &cache.entries[idx]
                && e.owner_ptr == owner_ptr
                && e.key_hash == key_hash
                && e.prior.product.as_ptr() == target
            {
                cache.entries[idx] = Some(fresh);
                if way != 0 {
                    cache.entries.swap(base, idx);
                }
                return;
            }
        }
        if let Some(dead) = (0..THREAD_TMPL_MAT_WAYS).find(|&way| {
            cache.entries[base + way]
                .as_ref()
                .is_none_or(|e| e.prior.product.strong_count() == 0)
        }) {
            cache.entries[base + dead] = Some(fresh);
            if dead != 0 {
                cache.entries.swap(base, base + dead);
            }
        } else {
            cache.entries[base..base + THREAD_TMPL_MAT_WAYS].rotate_right(1);
            cache.entries[base] = Some(fresh);
        }
    });
}

#[derive(Default)]
struct TemplateMaterialTable {
    buckets: platform::fast_hash::FastHashMap<u64, smallvec::SmallVec<[Prior; 2]>>,
    order: std::collections::VecDeque<u64>,
    count: usize,
}

#[inline]
fn material_loan_key(words_hash: u64, directories: [u64; 2], null_descriptor: bool) -> u64 {
    let mut h = words_hash.wrapping_mul(0x517c_c1b7_2722_0a95);
    h ^= directories[0].wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= directories[1].wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= u64::from(null_descriptor);
    h ^ (h >> 32)
}

#[derive(Default)]
pub(super) struct TemplateMaterials {
    entries: RwLock<TemplateMaterialTable>,
}

impl TemplateMaterials {
    pub(super) fn lend(
        &self,
        words: &Arc<[Option<u32>]>,
        words_hash: u64,
        directories: [u64; 2],
        null_descriptor: bool,
        scope: &Arc<DescriptorScope>,
    ) -> Option<materials::Selected> {
        let key_hash = material_loan_key(words_hash, directories, null_descriptor);
        let owner_ptr = self as *const Self as usize;
        let base = thread_tmpl_mat_set(owner_ptr, key_hash);
        let scope_ptr = Arc::as_ptr(scope);
        let words_ptr = Arc::as_ptr(words);
        let tls_hit = THREAD_TEMPLATE_MATERIALS.with(|cell| {
            let mut cache = cell.borrow_mut();
            if cache.entries.is_empty() {
                return None;
            }
            for way in 0..THREAD_TMPL_MAT_WAYS {
                let idx = base + way;
                let mut clear = false;
                if let Some(entry) = &mut cache.entries[idx]
                    && entry.owner_ptr == owner_ptr
                    && entry.key_hash == key_hash
                {
                    if let Some(product) = entry.prior.product.upgrade() {
                        let key = &product.cache_key;
                        if key.directories == directories && key.null_descriptor == null_descriptor
                        {
                            let words_match = std::ptr::eq(entry.prior.words.as_ptr(), words_ptr)
                                || Arc::ptr_eq(&key.words, words)
                                || key.words == *words;
                            if words_match {
                                if !std::ptr::eq(entry.prior.words.as_ptr(), words_ptr) {
                                    entry.prior.words = Arc::downgrade(words);
                                }
                                let scope_ok = product.witnesses.is_empty()
                                    || entry.prior.scope.as_ptr() == scope_ptr
                                    || if scope.qualifies_witnesses(&product.witnesses) {
                                        entry.prior.scope = Arc::downgrade(scope);
                                        true
                                    } else {
                                        clear = true;
                                        false
                                    };
                                if scope_ok {
                                    if way != 0 {
                                        cache.entries.swap(base, idx);
                                    }
                                    product.touch();
                                    return Some(materials::Selected::loan(product));
                                }
                            }
                        }
                    } else {
                        clear = true;
                    }
                }
                if clear {
                    cache.entries[idx] = None;
                }
            }
            None
        });
        if tls_hit.is_some() {
            return tls_hit;
        }
        let found = {
            let table = self.entries.read().ok()?;
            let bucket = table.buckets.get(&key_hash)?;
            let mut matched = None;
            for entry in bucket.iter() {
                let Some(product) = entry.product.upgrade() else {
                    continue;
                };
                let key = &product.cache_key;
                if key.directories != directories || key.null_descriptor != null_descriptor {
                    continue;
                }
                if !std::ptr::eq(entry.words.as_ptr(), words_ptr)
                    && !Arc::ptr_eq(&key.words, words)
                    && key.words != *words
                {
                    continue;
                }
                if !product.witnesses.is_empty()
                    && entry.scope.as_ptr() != scope_ptr
                    && !scope.qualifies_witnesses(&product.witnesses)
                {
                    continue;
                }
                product.touch();
                matched = Some(product);
                break;
            }
            matched?
        };
        remember_thread_tmpl_mat(owner_ptr, key_hash, &found, scope, words);
        Some(materials::Selected::loan(found))
    }

    pub(super) fn remember(
        &self,
        selected: &materials::Selected,
        scope: &Arc<DescriptorScope>,
        words: &Arc<[Option<u32>]>,
        words_hash: u64,
    ) {
        let key_hash = material_loan_key(
            words_hash,
            selected.cache_key.directories,
            selected.cache_key.null_descriptor,
        );
        let owner_ptr = self as *const Self as usize;
        if let Some(product) = selected.nominate().upgrade() {
            remember_thread_tmpl_mat(owner_ptr, key_hash, &product, scope, words);
        }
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

    #[inline]
    pub(super) const fn cold() -> Self {
        Self(None)
    }

    #[inline]
    pub(super) fn warm() -> Self {
        Self(Some(Arc::new(Site::default())))
    }

    #[inline]
    pub(super) fn is_cold(&self) -> bool {
        self.0.is_none()
    }

    pub(super) fn try_cached_packet(
        &self,
        input: &resident::PacketInputs<'_>,
        device: &mut Preparation,
    ) -> Option<Arc<StagePacket>> {
        self.0
            .as_ref()?
            .publication
            .try_lock()
            .ok()?
            .as_mut()?
            .try_cached(input, device)
    }

    pub(super) fn packet(
        &self,
        input: &resident::PacketInputs<'_>,
        cache: &resident::NativeCache,
        shared_templates: &resident::TemplateCache,
        device: &mut Preparation,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let Some(site) = self.0.as_ref() else {
            let mut publication = Box::new(resident::Publication::default());
            return publication.packet(input, cache, Some(shared_templates), device);
        };
        site.publication
            .lock()
            .map_err(fault)?
            .get_or_insert_with(|| Box::new(resident::Publication::default()))
            .packet(input, cache, Some(shared_templates), device)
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
        let Some(site) = self.0.as_ref() else {
            let (_, words, _) =
                super::geometry::values_thread_local(source, program, bindings, launch)?;
            return Ok(words);
        };
        let (_, words, _) = site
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
    ) -> Result<(super::geometry::Capture, Option<materials::Selected>, bool), BootFault> {
        let Some(site) = self.0.as_ref() else {
            // Cold/ephemeral stage site: zero `Arc<Site>` allocation, zero atomic
            // RMW, zero mutex lock — reuse worker-local `THREAD_GEOMETRY` directly.
            let capture = super::geometry::capture_thread_local(source, program, bindings, launch)?;
            return Ok((capture, None, true));
        };
        let mut guard = site.capture.lock().map_err(fault)?;
        let capture = guard.inputs.capture(source, program, bindings, launch)?;
        let cold_site = !guard.inputs.is_site_owned();
        let lent = if guard.material.is_empty() {
            None
        } else {
            Self::lend_from(
                &mut guard.material,
                &capture.words,
                directories,
                null_descriptor,
                scope,
            )
        };
        Ok((capture, lent, cold_site))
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
        let Some(site) = self.0.as_ref() else {
            return;
        };
        let mut guard = site.capture.lock().unwrap();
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
