//! Bind compiler-proven handle expressions to the unmodified queued launch.
use super::*;
use nvn::{
    TextureInput, TextureInputOrigin,
    metadata::{arc, tree},
};
use std::collections::{BTreeMap, BTreeSet};
mod strided_storage;
use strided_storage::StridedLoad;
pub(in crate::graphics::guest_shaders) use strided_storage::WrittenSsbos;

#[derive(Clone, PartialEq)]
enum PickSource {
    Handle(n::ImageHandleValue),
    Strided {
        load: StridedLoad,
        /// `(c0_ssbo_byte, min_size_bytes)` for every proven written SSBO in
        /// this shader; checked at runtime for bounds fit & non-aliasing.
        written_bounds: Box<[(u32, u32)]>,
    },
}

mod program {
    //! Descriptor-use expressions and dependencies belong to the source, not selected TIC values.
    use super::*;

    type Origin = (PickSource, Box<[BankWord]>);
    pub(in crate::graphics::guest_shaders) struct Program {
        images: Box<[n::ImageUse]>,
        origins: Box<[Option<Origin>]>,
        written_ssbos: Option<WrittenSsbos>,
        scalar: n::ScalarProgram,
    }

    impl Program {
        pub(in crate::graphics::guest_shaders) fn new(
            source: &n::Source,
            analysis: &n::Analysis,
        ) -> Self {
            let mut origins: Vec<Option<Origin>> = analysis
                .images
                .iter()
                .map(|usage| {
                    uniform_origin(*usage, analysis)
                        .map(|(value, words)| (PickSource::Handle(value), words.into_boxed_slice()))
                })
                .collect();
            let unresolved: Vec<(u32, u8)> = analysis
                .images
                .iter()
                .zip(&origins)
                .filter_map(|(usage, origin)| {
                    if origin.is_none()
                        && usage.kind == n::ImageKind::Sampled
                        && let n::ImageHandle::Register {
                            index,
                            uniform: false,
                        } = usage.handle
                    {
                        Some((usage.instruction, index))
                    } else {
                        None
                    }
                })
                .collect();
            let mut written_ssbos = None;
            if !unresolved.is_empty() {
                let recovered = strided_storage::analyze(source, analysis, &unresolved);
                written_ssbos = recovered.written_ssbos;
                let written_bounds: Box<[(u32, u32)]> = written_ssbos
                    .as_ref()
                    .map(|w| {
                        w.bounds
                            .iter()
                            .map(|&(_, ssbo_byte, min_size)| (ssbo_byte, min_size))
                            .collect()
                    })
                    .unwrap_or_default();
                if !recovered.loads.is_empty() {
                    for (usage, origin) in analysis.images.iter().zip(&mut origins) {
                        if origin.is_none()
                            && let Some(&load) = recovered.loads.get(&usage.instruction)
                            && let (Some(hi), Some(sz)) =
                                (load.ssbo_byte.checked_add(4), load.ssbo_byte.checked_add(8))
                        {
                            let mut deps = Vec::with_capacity(3 + written_bounds.len() * 3);
                            deps.push((0, load.ssbo_byte));
                            deps.push((0, hi));
                            deps.push((0, sz));
                            let mut ok = true;
                            for &(w_byte, _) in &written_bounds {
                                let (Some(w_hi), Some(w_sz)) =
                                    (w_byte.checked_add(4), w_byte.checked_add(8))
                                else {
                                    ok = false;
                                    break;
                                };
                                deps.push((0, w_byte));
                                deps.push((0, w_hi));
                                deps.push((0, w_sz));
                            }
                            if ok {
                                *origin = Some((
                                    PickSource::Strided {
                                        load,
                                        written_bounds: written_bounds.clone(),
                                    },
                                    deps.into_boxed_slice(),
                                ));
                            }
                        }
                    }
                }
            }
            let scalar_exprs = origins
                .iter()
                .flatten()
                .flat_map(|(source, _)| match source {
                    PickSource::Handle(n::ImageHandleValue::Scalar(expr)) => {
                        Box::new(std::iter::once(expr))
                            as Box<dyn Iterator<Item = &n::ScalarExpr> + '_>
                    }
                    PickSource::Handle(n::ImageHandleValue::Loaded(loads)) => Box::new(
                        loads
                            .iter()
                            .filter_map(|load| load.root.extent.displacement.as_ref())
                            .flat_map(|disp| disp.terms.iter()),
                    ),
                    PickSource::Strided { .. } => Box::new(std::iter::empty()),
                });
            let scalar = n::ScalarProgram::new(scalar_exprs);
            Self {
                images: analysis.images.clone().into_boxed_slice(),
                origins: origins.into_boxed_slice(),
                written_ssbos,
                scalar,
            }
        }

        pub(in crate::graphics::guest_shaders) fn written_ssbos(&self) -> Option<&WrittenSsbos> {
            self.written_ssbos.as_ref()
        }

        pub(in crate::graphics::guest_shaders::resident) fn bind(
            &self,
            descriptors: &super::super::super::descriptors::Descriptors<CheckedView>,
            words: &[Option<u32>],
        ) -> Option<Plan> {
            if self.images.len() != words.len() {
                return None;
            }
            let mut plan = Plan {
                id: NEXT_PLAN_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                fixed: BTreeMap::new(),
                whole: BTreeSet::new(),
                picks: Vec::new(),
                dependencies: BTreeSet::new(),
                scalar: self.scalar.clone(),
                compiled_picks: std::sync::OnceLock::new(),
            };
            for (index, group) in descriptors.images.iter().enumerate() {
                if group.declaration.kind != n::ImageKind::Sampled {
                    plan.whole.insert(index);
                }
            }
            for ((usage, word), origin) in self.images.iter().zip(words).zip(self.origins.iter()) {
                if usage.kind != n::ImageKind::Sampled {
                    continue;
                }
                let groups: Vec<_> = descriptors
                    .images
                    .iter()
                    .enumerate()
                    .filter(|(_, group)| {
                        group.declaration.instructions.contains(&usage.instruction)
                    })
                    .map(|(index, _)| index)
                    .collect();
                if groups.is_empty() {
                    continue;
                }
                if let Some(word) = word {
                    for index in groups {
                        plan.fixed.entry(index).or_default().insert(word & TIC_MASK);
                    }
                    continue;
                }
                if let Some((source, words)) = origin {
                    let pick = Pick {
                        groups,
                        source: source.clone(),
                    };
                    if !plan.picks.contains(&pick) {
                        plan.dependencies.extend(words.iter().copied());
                        plan.picks.push(pick);
                    }
                } else {
                    plan.whole.extend(groups);
                }
            }
            (!plan.picks.is_empty()).then_some(plan)
        }

        pub(in crate::graphics::guest_shaders) fn retained_bytes(&self) -> usize {
            std::mem::size_of_val(self)
                + std::mem::size_of_val(self.images.as_ref())
                + std::mem::size_of_val(self.origins.as_ref())
                + self
                    .origins
                    .iter()
                    .flatten()
                    .map(|(_, words)| std::mem::size_of_val(words.as_ref()))
                    .sum::<usize>()
        }
    }
}
pub(in crate::graphics::guest_shaders) use program::Program;

const TIC_MASK: u32 = (1 << 20) - 1;
type BankWord = (u8, u32);
static NEXT_PLAN_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

const MULTI_DEP_CACHE_SETS: usize = 2048;
const MULTI_DEP_CACHE_WAYS: usize = 4;
const EVAL_CACHE_MAX_WORDS: usize = 8;

const FIRST_WORD_SETS: usize = 512;
const FIRST_WORD_WAYS: usize = 2;
const FIRST_WORD_LEN: usize = FIRST_WORD_SETS * FIRST_WORD_WAYS;
const FIRST_WORD_NONE: u16 = u16::MAX;

const SINGLE_DEP_CACHE_SETS: usize = 2048;
const SINGLE_DEP_CACHE_WAYS: usize = 4;
const SINGLE_DEP_CACHE_LEN: usize = SINGLE_DEP_CACHE_SETS * SINGLE_DEP_CACHE_WAYS;

#[derive(Clone, Copy)]
enum CachedWord {
    Unread,
    Some(u32),
    None,
}

#[derive(Clone, Copy)]
struct SingleDepEntry {
    plan_id: u64,
    expr_id: u32,
    input: u32,
    result: u32,
    valid: bool,
}

impl SingleDepEntry {
    const EMPTY: Self = Self {
        plan_id: 0,
        expr_id: 0,
        input: 0,
        result: 0,
        valid: false,
    };
}

struct SingleDepCache {
    entries: Vec<SingleDepEntry>,
}

impl SingleDepCache {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.entries
                .resize(SINGLE_DEP_CACHE_LEN, SingleDepEntry::EMPTY);
        }
    }
}

#[derive(Clone, Copy)]
struct FirstWordEntry {
    plan_id: u64,
    expr_id: u32,
    word_idx: u16,
    valid: bool,
}

impl FirstWordEntry {
    const EMPTY: Self = Self {
        plan_id: 0,
        expr_id: 0,
        word_idx: FIRST_WORD_NONE,
        valid: false,
    };
}

struct FirstWordTable {
    entries: Vec<FirstWordEntry>,
}

impl FirstWordTable {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.entries.resize(FIRST_WORD_LEN, FirstWordEntry::EMPTY);
        }
    }

    #[inline]
    fn get(&self, plan_id: u64, expr_id: u32) -> Option<u16> {
        if self.entries.is_empty() {
            return None;
        }
        let base = first_word_set_base(plan_id, expr_id);
        for way in 0..FIRST_WORD_WAYS {
            let e = &self.entries[base + way];
            if e.valid && e.plan_id == plan_id && e.expr_id == expr_id {
                return Some(e.word_idx);
            }
        }
        None
    }

    #[inline]
    fn put(&mut self, plan_id: u64, expr_id: u32, word_idx: u16) {
        self.ensure_init();
        let base = first_word_set_base(plan_id, expr_id);
        for way in 0..FIRST_WORD_WAYS {
            let e = &mut self.entries[base + way];
            if e.valid && e.plan_id == plan_id && e.expr_id == expr_id {
                e.word_idx = word_idx;
                return;
            }
        }
        let prev = self.entries[base];
        self.entries[base] = FirstWordEntry {
            plan_id,
            expr_id,
            word_idx,
            valid: true,
        };
        self.entries[base + 1] = prev;
    }
}

#[derive(Clone, Copy)]
struct EvalCacheEntry {
    plan_id: u64,
    expr_id: u32,
    result: u32,
    word_count: u8,
    valid: bool,
    word_indices: [u16; EVAL_CACHE_MAX_WORDS],
    word_values: [u32; EVAL_CACHE_MAX_WORDS],
}

impl EvalCacheEntry {
    const EMPTY: Self = Self {
        plan_id: 0,
        expr_id: 0,
        result: 0,
        word_count: 0,
        valid: false,
        word_indices: [0; EVAL_CACHE_MAX_WORDS],
        word_values: [0; EVAL_CACHE_MAX_WORDS],
    };
}

#[derive(Clone, Copy)]
struct EvalCacheSet {
    entries: [EvalCacheEntry; MULTI_DEP_CACHE_WAYS],
    next_victim: u8,
}

impl EvalCacheSet {
    const EMPTY: Self = Self {
        entries: [EvalCacheEntry::EMPTY; MULTI_DEP_CACHE_WAYS],
        next_victim: 0,
    };
}

struct MultiDepCache {
    sets: Vec<EvalCacheSet>,
}

impl MultiDepCache {
    const fn new() -> Self {
        Self { sets: Vec::new() }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.sets.is_empty() {
            self.sets.resize(MULTI_DEP_CACHE_SETS, EvalCacheSet::EMPTY);
        }
    }
}

struct QualificationCache {
    single: SingleDepCache,
    multi: MultiDepCache,
    first_word: FirstWordTable,
}

impl QualificationCache {
    const fn new() -> Self {
        Self {
            single: SingleDepCache::new(),
            multi: MultiDepCache::new(),
            first_word: FirstWordTable::new(),
        }
    }
}

thread_local! {
    static QUALIFICATION_CACHE: std::cell::RefCell<QualificationCache> =
        const { std::cell::RefCell::new(QualificationCache::new()) };
}

/// Call-local 4-entry page-translation cache for `CompiledPick::Loaded` so
/// consecutive handle loads from the same 4 KB material struct skip repeated
/// 2-level page table walks without any cross-call staleness risk.
struct LocalPageCache {
    entries: [(u64, u32, u64); 4],
    len: usize,
    next: usize,
}

impl LocalPageCache {
    #[inline]
    const fn new() -> Self {
        Self {
            entries: [(0, 0, 0); 4],
            len: 0,
            next: 0,
        }
    }

    #[inline]
    fn translate(
        &mut self,
        page_table: &nvn::PageTable,
        guest: u64,
        bytes: u64,
        access: u32,
    ) -> Option<u64> {
        let page_off = guest & 0xFFF;
        if page_off + bytes <= 4096 {
            let guest_page = guest & !0xFFF;
            for i in 0..self.len {
                let (gp, acc, pp) = self.entries[i];
                if gp == guest_page && acc == access {
                    return Some(pp + page_off);
                }
            }
            let base = page_table.translate_host(guest, bytes, access)?;
            if base != 0 && (base & 0xFFF) == page_off {
                let phys_page = base & !0xFFF;
                let slot = if self.len < 4 {
                    let s = self.len;
                    self.len += 1;
                    s
                } else {
                    let s = self.next;
                    self.next = (self.next + 1) & 3;
                    s
                };
                self.entries[slot] = (guest_page, access, phys_page);
            }
            Some(base)
        } else {
            page_table.translate_host(guest, bytes, access)
        }
    }
}

#[inline]
fn single_dep_set_base(plan_id: u64, expr_id: u32, input: u32) -> usize {
    let mut h = plan_id.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= u64::from(expr_id).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= u64::from(input).wrapping_mul(0x94d0_49bb_1331_11eb);
    (((h ^ (h >> 32)) as usize) & (SINGLE_DEP_CACHE_SETS - 1)) * SINGLE_DEP_CACHE_WAYS
}

#[inline]
fn first_word_set_base(plan_id: u64, expr_id: u32) -> usize {
    let h = plan_id.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ u64::from(expr_id).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    (((h ^ (h >> 32)) as usize) & (FIRST_WORD_SETS - 1)) * FIRST_WORD_WAYS
}

#[inline]
fn multi_dep_set_index(plan_id: u64, expr_id: u32, first_value: u32) -> usize {
    let mut h = plan_id.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= u64::from(expr_id).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= u64::from(first_value).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((h ^ (h >> 32)) as usize) & (MULTI_DEP_CACHE_SETS - 1)
}

#[inline]
fn scalar_expr_id(pick_idx: usize, load_idx: usize, term_idx: usize) -> Option<u32> {
    if pick_idx < (1 << 16) && load_idx < (1 << 8) && term_idx < (1 << 8) {
        Some(((pick_idx as u32) << 16) | ((load_idx as u32) << 8) | (term_idx as u32))
    } else {
        None
    }
}

enum CompiledTerm {
    Const(u32),
    DirectWord(u16),
    SingleDep {
        word_idx: u16,
        expr_id: u32,
        expr: n::ScalarExpr,
    },
    MultiDep {
        expr_id: Option<u32>,
        expr: n::ScalarExpr,
    },
}

struct CompiledLoad {
    low_idx: Option<u16>,
    high_idx: Option<u16>,
    terms: Box<[CompiledTerm]>,
}

enum CompiledPick {
    Scalar(CompiledTerm),
    Loaded(Box<[CompiledLoad]>),
    Strided {
        lo_idx: Option<u16>,
        hi_idx: Option<u16>,
        sz_idx: Option<u16>,
        written_bounds: Box<[(Option<u16>, Option<u16>, Option<u16>, u32)]>,
    },
}

fn dep_word_index(deps: &[BankWord], key: BankWord) -> Option<u16> {
    deps.binary_search(&key)
        .ok()
        .and_then(|idx| u16::try_from(idx).ok())
}

fn compile_term(deps: &[BankWord], expr: &n::ScalarExpr, expr_id: Option<u32>) -> CompiledTerm {
    if let Some(v) = expr.as_constant() {
        return CompiledTerm::Const(v);
    }
    let mut words: smallvec::SmallVec<[BankWord; 4]> = smallvec::SmallVec::new();
    let complete = expr.queued_words(&mut |bank, byte| {
        if !words.contains(&(bank, byte)) {
            words.push((bank, byte));
        }
    });
    if complete
        && words.len() == 1
        && let Some(word_idx) = dep_word_index(deps, words[0])
    {
        if n::ScalarExpr::cbuf(words[0].0, words[0].1).as_ref() == Some(expr) {
            return CompiledTerm::DirectWord(word_idx);
        }
        if let Some(eid) = expr_id {
            return CompiledTerm::SingleDep {
                word_idx,
                expr_id: eid,
                expr: expr.clone(),
            };
        }
    }
    CompiledTerm::MultiDep {
        expr_id,
        expr: expr.clone(),
    }
}

pub(in crate::graphics::guest_shaders) struct Plan {
    id: u64,
    fixed: BTreeMap<usize, BTreeSet<u32>>,
    whole: BTreeSet<usize>,
    picks: Vec<Pick>,
    dependencies: BTreeSet<BankWord>,
    scalar: n::ScalarProgram,
    /// Compiled pick expressions depend only on `self.dependencies` and `self.picks`,
    /// never on descriptor rows; cache once per `Plan` across wide-material refreshes.
    compiled_picks: std::sync::OnceLock<Arc<[CompiledPick]>>,
}

#[derive(PartialEq)]
struct Pick {
    groups: Vec<usize>,
    source: PickSource,
}

impl Plan {
    pub(super) fn deferred(&self, group: usize) -> Option<impl Fn(u32) -> bool + Copy + '_> {
        let fixed = self.fixed.get(&group);
        (!self.whole.contains(&group) && self.picks.iter().any(|pick| pick.groups.contains(&group)))
            .then_some(move |key| !fixed.is_some_and(|keys| keys.contains(&key)))
    }

    pub(super) fn fixed_keys(&self, group: usize) -> impl Iterator<Item = u32> + '_ {
        self.fixed.get(&group).into_iter().flatten().copied()
    }

    pub(super) fn realize(
        self: &Arc<Self>,
        descriptors: &super::super::descriptors::Descriptors<CheckedView>,
        material: &DescriptorMaterial,
    ) -> Option<Arc<Selector>> {
        let mut groups = Vec::with_capacity(descriptors.images.len());
        let mut fixed = Vec::new();
        let mut first = 0;
        for (index, group) in descriptors.images.iter().enumerate() {
            // Material::native emits these exact groups in row order before
            // the samplers. Borrow the original key-to-ordinal proof.
            let keys = group.elements.ordinal_keys();
            let end = first + keys.len();
            if self.whole.contains(&index) {
                fixed.extend(first..end);
            } else {
                if group.declaration.access & n::ACCESS_WRITE != 0 {
                    fixed.extend(
                        group
                            .elements
                            .values()
                            .enumerate()
                            .filter(|(_, (_, access))| access & n::ACCESS_WRITE != 0)
                            .map(|(i, _)| first + i),
                    );
                }
                if let Some(required) = self.fixed.get(&index) {
                    fixed.extend(
                        required
                            .iter()
                            .filter_map(|key| keys.binary_search(key).ok())
                            .map(|i| first + i),
                    );
                }
            }
            groups.push(GroupSlots { first, keys });
            first = end;
        }
        fixed.sort_unstable();
        fixed.dedup();
        if first == fixed.len() {
            return None;
        }
        let compiled_picks = self
            .compiled_picks
            .get_or_init(|| {
                let dep_words: Vec<BankWord> = self.dependencies.iter().copied().collect();
                self.picks
                    .iter()
                    .enumerate()
                    .map(|(pick_idx, pick)| match &pick.source {
                        PickSource::Handle(n::ImageHandleValue::Scalar(expr)) => {
                            CompiledPick::Scalar(compile_term(
                                &dep_words,
                                expr,
                                scalar_expr_id(pick_idx, 0, 0),
                            ))
                        }
                        PickSource::Handle(n::ImageHandleValue::Loaded(loads)) => {
                            CompiledPick::Loaded(
                                loads
                                    .iter()
                                    .enumerate()
                                    .map(|(load_idx, load)| {
                                        let root = &load.root;
                                        let low_idx =
                                            dep_word_index(&dep_words, (root.bank, root.byte));
                                        let high_idx = root.byte.checked_add(4).and_then(|b| {
                                            dep_word_index(&dep_words, (root.bank, b))
                                        });
                                        let terms: Box<[CompiledTerm]> = root
                                            .extent
                                            .displacement
                                            .as_ref()
                                            .map(|disp| {
                                                disp.terms
                                                    .iter()
                                                    .enumerate()
                                                    .map(|(term_idx, term)| {
                                                        compile_term(
                                                            &dep_words,
                                                            term,
                                                            scalar_expr_id(
                                                                pick_idx, load_idx, term_idx,
                                                            ),
                                                        )
                                                    })
                                                    .collect()
                                            })
                                            .unwrap_or_default();
                                        CompiledLoad {
                                            low_idx,
                                            high_idx,
                                            terms,
                                        }
                                    })
                                    .collect(),
                            )
                        }
                        PickSource::Strided {
                            load,
                            written_bounds,
                        } => {
                            let lo_idx = dep_word_index(&dep_words, (0, load.ssbo_byte));
                            let hi_idx = load
                                .ssbo_byte
                                .checked_add(4)
                                .and_then(|b| dep_word_index(&dep_words, (0, b)));
                            let sz_idx = load
                                .ssbo_byte
                                .checked_add(8)
                                .and_then(|b| dep_word_index(&dep_words, (0, b)));
                            let wb = written_bounds
                                .iter()
                                .map(|&(w_byte, min_size)| {
                                    let wl = dep_word_index(&dep_words, (0, w_byte));
                                    let wh = w_byte
                                        .checked_add(4)
                                        .and_then(|b| dep_word_index(&dep_words, (0, b)));
                                    let ws = w_byte
                                        .checked_add(8)
                                        .and_then(|b| dep_word_index(&dep_words, (0, b)));
                                    (wl, wh, ws, min_size)
                                })
                                .collect();
                            CompiledPick::Strided {
                                lo_idx,
                                hi_idx,
                                sz_idx,
                                written_bounds: wb,
                            }
                        }
                    })
                    .collect()
            })
            .clone();
        Some(Arc::new(Selector {
            plan: self.clone(),
            material: material.identity(),
            groups,
            fixed,
            compiled_picks,
        }))
    }
}

fn uniform_origin(
    usage: n::ImageUse,
    analysis: &n::Analysis,
) -> Option<(n::ImageHandleValue, Vec<BankWord>)> {
    let source = match usage.handle {
        n::ImageHandle::Constant { bank, byte } => {
            n::ImageHandleValue::Scalar(n::ScalarExpr::cbuf(bank, byte)?)
        }
        n::ImageHandle::Register { .. } => {
            let mut facts = analysis
                .image_handle_sources
                .iter()
                .filter(|fact| fact.instruction == usage.instruction);
            let fact = facts.next()?;
            if facts.next().is_some() {
                return None;
            }
            fact.value.clone()
        }
    };
    let mut words = Vec::new();
    let mut visit = |bank, byte| words.push((bank, byte));
    let complete = match &source {
        n::ImageHandleValue::Scalar(expr) => expr.queued_words(&mut visit),
        n::ImageHandleValue::Loaded(loads) => {
            let mut complete = !loads.is_empty();
            for load in loads.iter() {
                let root = &load.root;
                if root.path.depth != 0
                    || root.access != n::ACCESS_READ
                    || !load.word_offset.is_multiple_of(4)
                    || load.word_offset.checked_add(4)? > root.extent.bytes
                {
                    return None;
                }
                visit(root.bank, root.byte);
                visit(root.bank, root.byte.checked_add(4)?);
                complete &= root
                    .extent
                    .displacement
                    .as_ref()?
                    .terms
                    .iter()
                    .all(|term| term.queued_words(&mut visit));
            }
            complete
        }
    };
    complete.then_some((source, words))
}

pub(super) struct Selector {
    plan: Arc<Plan>,
    material: usize,
    groups: Vec<GroupSlots>,
    fixed: Vec<usize>,
    compiled_picks: Arc<[CompiledPick]>,
}

struct GroupSlots {
    first: usize,
    keys: Arc<[u32]>,
}

enum Input {
    Constant(u32),
    Queued(TextureInput),
}

struct BoundSelector {
    selector: Arc<Selector>,
    source: [u8; 32],
    // Sorted by `BankWord` (from `BTreeSet<BankWord>`), L1-resident flat array.
    words: Box<[(BankWord, Input)]>,
    page_table: Arc<nvn::PageTable>,
    /// When all picks are pure `Scalar` and all dependency words are immutable
    /// `Input::Constant`, pre-evaluated once at `Selector::bind` time on the
    /// parallel worker so serial `nvn-queue-progr` skips `visit`/`eval_compiled`.
    const_selected: Option<Option<Box<[usize]>>>,
}

struct ConstOnlyWordReader;

impl nvn::TextureWordReader for ConstOnlyWordReader {
    fn read_word(&mut self, _input: TextureInput) -> Option<u32> {
        None
    }
}

impl Selector {
    pub(super) fn bank_mask(&self) -> u32 {
        self.plan
            .dependencies
            .iter()
            .fold(0, |mask, &(bank, _)| mask | (1 << bank))
    }

    pub(super) fn bind(
        self: &Arc<Self>,
        recipe: &PacketInputs<'_>,
        constants: &[n::ConstantBank; n::CBUF_COUNT],
        page_table: Arc<nvn::PageTable>,
    ) -> Option<Arc<dyn nvn::TextureQualifier>> {
        let mut words = Vec::with_capacity(self.plan.dependencies.len());
        for &(bank, byte) in &self.plan.dependencies {
            let slot = usize::from(bank);
            if !byte.is_multiple_of(4) {
                return None;
            }
            let input = if let Some(word) = recipe.operands.banks.immutable_word(
                &recipe.source,
                recipe.driver_patch,
                bank,
                byte,
            ) {
                Input::Constant(word)
            } else if let Bank::Guest(range) = &recipe.operands.banks.banks[slot] {
                let mapped = constants.get(slot)?;
                if mapped.address == 0
                    || mapped.flags & n::ACCESS_READ == 0
                    || byte.checked_add(4)? > mapped.bytes
                {
                    return None;
                }
                let at = mapped.address.checked_add(u64::from(byte))?;
                if !at.is_multiple_of(4) {
                    return None;
                }
                Input::Queued(TextureInput {
                    physical: at,
                    guest: range.address.checked_add(u64::from(byte))?,
                    origin: TextureInputOrigin::ConstantBank { bank, byte },
                })
            } else {
                // Includes GPU-patched indirect driver words.
                return None;
            };
            words.push(((bank, byte), input));
        }
        let all_constant_scalar = words
            .iter()
            .all(|(_, input)| matches!(input, Input::Constant(_)))
            && self.plan.picks.iter().all(|pick| {
                matches!(
                    pick.source,
                    PickSource::Handle(n::ImageHandleValue::Scalar(_))
                )
            });
        let mut bound = BoundSelector {
            selector: self.clone(),
            source: recipe.source.identity(),
            words: words.into_boxed_slice(),
            page_table,
            const_selected: None,
        };
        if all_constant_scalar {
            let mut reader = ConstOnlyWordReader;
            let pre = bound.select_live(&mut reader).map(Vec::into_boxed_slice);
            bound.const_selected = Some(pre);
        }
        Some(Arc::new(bound))
    }
}

impl nvn::TextureQualifier for BoundSelector {
    fn material(&self) -> usize {
        self.selector.material
    }

    fn source(&self) -> &[u8; 32] {
        &self.source
    }

    fn project(&self, reader: &mut dyn nvn::TextureWordReader) {
        if self.const_selected.is_some() {
            return;
        }
        let mut touched_words = false;
        let mut local: smallvec::SmallVec<[CachedWord; 16]> =
            smallvec::smallvec![CachedWord::Unread; self.words.len()];
        let mut pages = LocalPageCache::new();
        let needs_cache = self.selector.plan.picks.iter().any(|pick| {
            !matches!(
                pick.source,
                PickSource::Handle(n::ImageHandleValue::Scalar(_))
            )
        });
        if !needs_cache {
            for (idx, (_, input)) in self.words.iter().enumerate() {
                if matches!(input, Input::Queued(_)) {
                    let _ = self.read_word_index(idx, reader, &mut local);
                }
            }
            return;
        }
        QUALIFICATION_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            for (pick_idx, pick) in self.selector.plan.picks.iter().enumerate() {
                match &pick.source {
                    PickSource::Handle(n::ImageHandleValue::Scalar(_)) => {
                        if !touched_words {
                            touched_words = true;
                            for (idx, (_, input)) in self.words.iter().enumerate() {
                                if matches!(input, Input::Queued(_)) {
                                    let _ = self.read_word_index(idx, reader, &mut local);
                                }
                            }
                        }
                    }
                    _ => {
                        let _ = self.visit(
                            pick_idx,
                            &pick.source,
                            reader,
                            &mut local,
                            &mut cache,
                            &mut pages,
                            None,
                            None,
                        );
                    }
                }
            }
        });
    }

    fn select(&self, reader: &mut dyn nvn::TextureWordReader) -> Option<Vec<usize>> {
        if let Some(pre) = &self.const_selected {
            return pre.as_deref().map(|s| s.to_vec());
        }
        self.select_live(reader)
    }
}

impl BoundSelector {
    fn select_live(&self, reader: &mut dyn nvn::TextureWordReader) -> Option<Vec<usize>> {
        let mut selected =
            Vec::with_capacity(self.selector.fixed.len() + self.selector.plan.picks.len());
        selected.extend_from_slice(&self.selector.fixed);
        let mut widened: smallvec::SmallVec<[usize; 8]> = smallvec::SmallVec::new();
        let mut local: smallvec::SmallVec<[CachedWord; 16]> =
            smallvec::smallvec![CachedWord::Unread; self.words.len()];
        let mut pages = LocalPageCache::new();
        let bailed = QUALIFICATION_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            for (pick_idx, pick) in self.selector.plan.picks.iter().enumerate() {
                // Native sampling resolves the masked handle only through these
                // groups' directories, built from the same material keys. A proven
                // handle absent from every group binds no row and faults in the
                // shader: an exact empty choice, not the material's whole footprint.
                let mut matched = 0usize;
                let ok = if let &[index] = pick.groups.as_slice() {
                    let group = &self.selector.groups[index];
                    if let (Some(&lo), Some(&hi)) = (group.keys.first(), group.keys.last()) {
                        let mut accept = |word: u32| {
                            let key = word & TIC_MASK;
                            if key >= lo
                                && key <= hi
                                && let Ok(pos) = group.keys.binary_search(&key)
                            {
                                selected.push(group.first + pos);
                                matched += 1;
                            }
                        };
                        self.visit(
                            pick_idx,
                            &pick.source,
                            reader,
                            &mut local,
                            &mut cache,
                            &mut pages,
                            Some((lo, hi, TIC_MASK)),
                            Some(&mut accept),
                        )
                    } else {
                        self.visit(
                            pick_idx,
                            &pick.source,
                            reader,
                            &mut local,
                            &mut cache,
                            &mut pages,
                            None,
                            None,
                        )
                    }
                } else {
                    let mut bounds: Option<(u32, u32)> = None;
                    for &index in &pick.groups {
                        let group = &self.selector.groups[index];
                        if let (Some(&lo), Some(&hi)) = (group.keys.first(), group.keys.last()) {
                            bounds = Some(match bounds {
                                Some((a, b)) => (a.min(lo), b.max(hi)),
                                None => (lo, hi),
                            });
                        }
                    }
                    if let Some((all_lo, all_hi)) = bounds {
                        let mut accept = |word: u32| {
                            let key = word & TIC_MASK;
                            for &index in &pick.groups {
                                let group = &self.selector.groups[index];
                                if let (Some(&lo), Some(&hi)) =
                                    (group.keys.first(), group.keys.last())
                                    && key >= lo
                                    && key <= hi
                                    && let Ok(pos) = group.keys.binary_search(&key)
                                {
                                    selected.push(group.first + pos);
                                    matched += 1;
                                }
                            }
                        };
                        self.visit(
                            pick_idx,
                            &pick.source,
                            reader,
                            &mut local,
                            &mut cache,
                            &mut pages,
                            Some((all_lo, all_hi, TIC_MASK)),
                            Some(&mut accept),
                        )
                    } else {
                        self.visit(
                            pick_idx,
                            &pick.source,
                            reader,
                            &mut local,
                            &mut cache,
                            &mut pages,
                            None,
                            None,
                        )
                    }
                };
                if let PickSource::Strided { load, .. } = &pick.source
                    && strided_diag_enabled()
                {
                    strided_select_diag_log(load, ok.is_some(), matched);
                }
                if ok.is_none() {
                    // If all groups belong to this pick, bail out cleanly; otherwise
                    // widen only this pick's groups so unrelated qualified groups in
                    // the same shader stay qualified.
                    if pick.groups.len() >= self.selector.groups.len() {
                        return true;
                    }
                    for &index in &pick.groups {
                        if !widened.contains(&index) {
                            widened.push(index);
                            let group = &self.selector.groups[index];
                            selected.extend(group.first..group.first + group.keys.len());
                        }
                    }
                }
            }
            false
        });
        if bailed || widened.len() >= self.selector.groups.len() {
            return None;
        }
        match selected.len() {
            0 | 1 => {}
            2 => {
                if selected[0] == selected[1] {
                    selected.pop();
                } else if selected[0] > selected[1] {
                    selected.swap(0, 1);
                }
            }
            _ => {
                selected.sort_unstable();
                selected.dedup();
            }
        }
        Some(selected)
    }

    #[inline]
    fn lookup_word_index(&self, key: BankWord) -> Option<usize> {
        if self.words.len() <= 8 {
            self.words.iter().position(|&(k, _)| k == key)
        } else {
            self.words.binary_search_by_key(&key, |&(k, _)| k).ok()
        }
    }

    #[inline]
    fn read_word_index(
        &self,
        idx: usize,
        reader: &mut dyn nvn::TextureWordReader,
        local: &mut [CachedWord],
    ) -> Option<u32> {
        match local[idx] {
            CachedWord::Some(v) => Some(v),
            CachedWord::None => None,
            CachedWord::Unread => {
                let value = match &self.words[idx].1 {
                    Input::Constant(v) => Some(*v),
                    Input::Queued(address) => reader.read_word(*address),
                };
                local[idx] = match value {
                    Some(v) => CachedWord::Some(v),
                    None => CachedWord::None,
                };
                value
            }
        }
    }

    #[inline]
    fn read_cbuf(
        &self,
        bank: u8,
        byte: u32,
        reader: &mut dyn nvn::TextureWordReader,
        local: &mut [CachedWord],
    ) -> Option<u32> {
        let idx = self.lookup_word_index((bank, byte))?;
        self.read_word_index(idx, reader, local)
    }

    #[inline]
    fn read_cbuf_indexed(
        &self,
        pre_idx: Option<u16>,
        bank: u8,
        byte: u32,
        reader: &mut dyn nvn::TextureWordReader,
        local: &mut [CachedWord],
    ) -> Option<u32> {
        let idx = match pre_idx {
            Some(i) => usize::from(i),
            None => self.lookup_word_index((bank, byte))?,
        };
        self.read_word_index(idx, reader, local)
    }

    #[inline]
    fn eval_compiled(
        &self,
        term: &CompiledTerm,
        reader: &mut dyn nvn::TextureWordReader,
        local: &mut [CachedWord],
        cache: &mut QualificationCache,
    ) -> Option<u32> {
        match term {
            CompiledTerm::Const(v) => Some(*v),
            CompiledTerm::DirectWord(idx) => self.read_word_index(usize::from(*idx), reader, local),
            CompiledTerm::SingleDep {
                word_idx,
                expr_id,
                expr,
            } => {
                let idx = usize::from(*word_idx);
                let input = self.read_word_index(idx, reader, local)?;
                let plan_id = self.selector.plan.id;
                let base = single_dep_set_base(plan_id, *expr_id, input);
                if !cache.single.entries.is_empty() {
                    for way in 0..SINGLE_DEP_CACHE_WAYS {
                        let e = &cache.single.entries[base + way];
                        if e.valid
                            && e.plan_id == plan_id
                            && e.expr_id == *expr_id
                            && e.input == input
                        {
                            let result = e.result;
                            if way != 0 {
                                cache.single.entries.swap(base, base + way);
                            }
                            return Some(result);
                        }
                    }
                }
                let result = self
                    .selector
                    .plan
                    .scalar
                    .eval_queued_uniform(expr, &mut |_, _| Some(input))?;
                cache.single.ensure_init();
                let fresh = SingleDepEntry {
                    plan_id,
                    expr_id: *expr_id,
                    input,
                    result,
                    valid: true,
                };
                cache.single.entries[base..base + SINGLE_DEP_CACHE_WAYS].rotate_right(1);
                cache.single.entries[base] = fresh;
                Some(result)
            }
            CompiledTerm::MultiDep { expr_id, expr } => {
                self.eval_scalar_cached(*expr_id, expr, reader, local, cache)
            }
        }
    }

    /// Exact value-keyed memoization of `ScalarProgram::eval_queued_uniform`.
    /// Entries store the exact `(word_index, word_value)` inputs in first-read
    /// order so conditional branches never speculatively read untaken words.
    /// Spreads entries across `MULTI_DEP_CACHE_SETS` (2048 × 4) hashed by the
    /// unconditionally-first-read word value `v0` so multi-material uber-shaders
    /// never thrash inside a single bucket.
    fn eval_scalar_cached(
        &self,
        expr_id: Option<u32>,
        expr: &n::ScalarExpr,
        reader: &mut dyn nvn::TextureWordReader,
        local: &mut [CachedWord],
        cache: &mut QualificationCache,
    ) -> Option<u32> {
        let Some(expr_id) = expr_id else {
            return self
                .selector
                .plan
                .scalar
                .eval_queued_uniform(expr, &mut |bank, byte| {
                    self.read_cbuf(bank, byte, reader, local)
                });
        };
        let plan_id = self.selector.plan.id;
        if let Some(first_word) = cache.first_word.get(plan_id, expr_id) {
            let v0 = if first_word == FIRST_WORD_NONE {
                0
            } else {
                let idx = usize::from(first_word);
                if idx >= self.words.len() {
                    return None;
                }
                self.read_word_index(idx, reader, local)?
            };
            if !cache.multi.sets.is_empty() {
                let set_idx = multi_dep_set_index(plan_id, expr_id, v0);
                let set = &cache.multi.sets[set_idx];
                for entry in &set.entries {
                    if !entry.valid || entry.plan_id != plan_id || entry.expr_id != expr_id {
                        continue;
                    }
                    let wc = usize::from(entry.word_count);
                    if wc > 0 && (entry.word_indices[0] != first_word || entry.word_values[0] != v0)
                    {
                        continue;
                    }
                    let mut matched = true;
                    for i in 1..wc {
                        let idx = usize::from(entry.word_indices[i]);
                        if idx >= self.words.len()
                            || self.read_word_index(idx, reader, local)
                                != Some(entry.word_values[i])
                        {
                            matched = false;
                            break;
                        }
                    }
                    if matched {
                        return Some(entry.result);
                    }
                }
            }
        }
        let mut rec_indices = [0u16; EVAL_CACHE_MAX_WORDS];
        let mut rec_values = [0u32; EVAL_CACHE_MAX_WORDS];
        let mut rec_count = 0usize;
        let mut cacheable = true;
        let value = self
            .selector
            .plan
            .scalar
            .eval_queued_uniform(expr, &mut |bank, byte| {
                let idx = self.lookup_word_index((bank, byte))?;
                let v = self.read_word_index(idx, reader, local)?;
                if cacheable {
                    if let Ok(idx16) = u16::try_from(idx) {
                        if !rec_indices[..rec_count].contains(&idx16) {
                            if rec_count < EVAL_CACHE_MAX_WORDS {
                                rec_indices[rec_count] = idx16;
                                rec_values[rec_count] = v;
                                rec_count += 1;
                            } else {
                                cacheable = false;
                            }
                        }
                    } else {
                        cacheable = false;
                    }
                }
                Some(v)
            })?;
        if cacheable {
            let (first_word, v0) = if rec_count > 0 {
                (rec_indices[0], rec_values[0])
            } else {
                (FIRST_WORD_NONE, 0)
            };
            cache.first_word.put(plan_id, expr_id, first_word);
            let set_idx = multi_dep_set_index(plan_id, expr_id, v0);
            let new_entry = EvalCacheEntry {
                plan_id,
                expr_id,
                result: value,
                word_count: rec_count as u8,
                valid: true,
                word_indices: rec_indices,
                word_values: rec_values,
            };
            cache.multi.ensure_init();
            let set = &mut cache.multi.sets[set_idx];
            let slot = set
                .entries
                .iter()
                .position(|e| !e.valid)
                .unwrap_or_else(|| {
                    let victim = usize::from(set.next_victim) & (MULTI_DEP_CACHE_WAYS - 1);
                    set.next_victim = set.next_victim.wrapping_add(1);
                    victim
                });
            set.entries[slot] = new_entry;
        }
        Some(value)
    }

    #[allow(clippy::too_many_arguments)]
    fn visit<'a>(
        &self,
        pick_idx: usize,
        source: &PickSource,
        reader: &mut dyn nvn::TextureWordReader,
        local: &mut [CachedWord],
        cache: &mut QualificationCache,
        pages: &mut LocalPageCache,
        key_range: Option<(u32, u32, u32)>,
        mut accept: Option<&mut (dyn FnMut(u32) + 'a)>,
    ) -> Option<()> {
        let compiled = &self.selector.compiled_picks[pick_idx];
        match (source, compiled) {
            (PickSource::Handle(n::ImageHandleValue::Scalar(_)), CompiledPick::Scalar(term)) => {
                let word = self.eval_compiled(term, reader, local, cache)?;
                if let Some(f) = accept.as_deref_mut() {
                    f(word);
                }
            }
            (
                PickSource::Handle(n::ImageHandleValue::Loaded(loads)),
                CompiledPick::Loaded(cloads),
            ) => {
                for (load, cload) in loads.iter().zip(cloads.iter()) {
                    let root = &load.root;
                    let low =
                        self.read_cbuf_indexed(cload.low_idx, root.bank, root.byte, reader, local)?;
                    let high = self.read_cbuf_indexed(
                        cload.high_idx,
                        root.bank,
                        root.byte.checked_add(4)?,
                        reader,
                        local,
                    )?;
                    let pointer = u64::from(low) | (u64::from(high) << 32);
                    let offset = root.extent.displacement.as_ref()?;
                    let mut term_idx = 0usize;
                    let displacement = offset.evaluate_with(|_| {
                        let value =
                            self.eval_compiled(&cload.terms[term_idx], reader, local, cache)?;
                        term_idx += 1;
                        Some((value, value))
                    })?;
                    // Validate the entire load against the device page table,
                    // even when only one register supplies the handle. Every
                    // may-producer must resolve: no word read through an
                    // unmapped candidate is proven absent from the keys.
                    let guest = pointer.checked_add_signed(displacement.min)?;
                    let bytes = u64::from(root.extent.bytes);
                    let base = pages.translate(&self.page_table, guest, bytes, root.access)?;
                    base.checked_add(bytes)?;
                    if base == 0 || !base.is_multiple_of(4) {
                        return None;
                    }
                    let word = u64::from(load.word_offset);
                    let value = reader.read_word(TextureInput {
                        physical: base.checked_add(word)?,
                        guest: guest.checked_add(word)?,
                        origin: TextureInputOrigin::GlobalLoad {
                            instruction: root.instruction,
                            width: root.extent.bytes,
                            word_offset: load.word_offset,
                        },
                    })?;
                    if let Some(f) = accept.as_deref_mut() {
                        f(value);
                    }
                }
            }
            (
                PickSource::Strided {
                    load,
                    written_bounds,
                },
                CompiledPick::Strided {
                    lo_idx,
                    hi_idx,
                    sz_idx,
                    written_bounds: wb_idx,
                },
            ) => {
                // Scoped to the NVN-declared SSBO `(pointer, size)` window in
                // `c[0][ssbo_byte..+12]` — the same declared storage-buffer
                // window contract used by `roots::AccessProgram::capture_windows`
                // for all SSBO coherency, aliasing, and buffer hazard tracking.
                // Null or undersized bindings fall back conservatively to `None`.
                const MAX_STRIDED_SCAN: u64 = 4096;
                let low = self.read_cbuf_indexed(*lo_idx, 0, load.ssbo_byte, reader, local)?;
                let high = self.read_cbuf_indexed(
                    *hi_idx,
                    0,
                    load.ssbo_byte.checked_add(4)?,
                    reader,
                    local,
                )?;
                let size = self.read_cbuf_indexed(
                    *sz_idx,
                    0,
                    load.ssbo_byte.checked_add(8)?,
                    reader,
                    local,
                )?;
                let pointer = u64::from(low) | (u64::from(high) << 32);
                let size_u64 = u64::from(size);
                if pointer == 0 || size == 0 || size_u64 < u64::from(load.width) {
                    return None;
                }
                let end_va = pointer.checked_add(size_u64)?;
                let first = u64::from(load.start).checked_add(u64::from(load.word_offset))?;
                if first.checked_add(4)? > size_u64 {
                    return None;
                }
                // Verify every proven global-store SSBO fits inside its declared
                // window and does not alias this readonly handle SSBO range.
                for (&(w_byte, _), &(wl, wh, ws, min_size)) in
                    written_bounds.iter().zip(wb_idx.iter())
                {
                    let w_lo = self.read_cbuf_indexed(wl, 0, w_byte, reader, local)?;
                    let w_hi =
                        self.read_cbuf_indexed(wh, 0, w_byte.checked_add(4)?, reader, local)?;
                    let w_sz =
                        self.read_cbuf_indexed(ws, 0, w_byte.checked_add(8)?, reader, local)?;
                    let w_ptr = u64::from(w_lo) | (u64::from(w_hi) << 32);
                    let w_end = w_ptr.checked_add(u64::from(w_sz))?;
                    if w_ptr == 0 || w_sz < min_size || (w_ptr < end_va && pointer < w_end) {
                        return None;
                    }
                }
                let count = (size_u64 - first - 4) / u64::from(load.step) + 1;
                let admitted = count <= MAX_STRIDED_SCAN;
                if strided_diag_enabled() {
                    strided_diag_log(load, pointer, size, count, admitted);
                }
                if !admitted {
                    return None;
                }
                let contiguous = self
                    .page_table
                    .translate_host_contiguous(pointer, size_u64, n::ACCESS_READ)
                    .filter(|&base| {
                        base != 0 && base.is_multiple_of(4) && base.checked_add(size_u64).is_some()
                    });
                if let Some(base) = contiguous {
                    let fast = match accept.as_deref_mut() {
                        Some(f) => {
                            let mut forward = |w: u32| f(w);
                            reader.visit_strided(
                                base + first,
                                load.step,
                                count,
                                key_range,
                                Some(&mut forward),
                            )
                        }
                        None => {
                            reader.visit_strided(base + first, load.step, count, key_range, None)
                        }
                    };
                    if fast {
                        return Some(());
                    }
                }
                for k in 0..count {
                    let off = first + k * u64::from(load.step);
                    let guest = pointer.checked_add(off)?;
                    let physical = if let Some(base) = contiguous {
                        base + off
                    } else {
                        let p = self.page_table.translate_host(guest, 4, n::ACCESS_READ)?;
                        if p == 0 || !p.is_multiple_of(4) || p.checked_add(4).is_none() {
                            return None;
                        }
                        p
                    };
                    let value = reader.read_word(TextureInput {
                        physical,
                        guest,
                        origin: TextureInputOrigin::GlobalLoad {
                            instruction: load.instruction,
                            width: load.width,
                            word_offset: load.word_offset,
                        },
                    })?;
                    if let Some(f) = accept.as_deref_mut() {
                        f(value);
                    }
                }
            }
            _ => unreachable!("compiled pick matches plan pick"),
        }
        Some(())
    }
}

#[inline]
fn strided_diag_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("ZELDA_LOG_ALIAS_BRIDGES").is_some_and(|v| v == "1"))
}

#[cold]
fn strided_select_diag_log(load: &StridedLoad, ok: bool, matched: usize) {
    static SEEN: std::sync::OnceLock<
        std::sync::Mutex<platform::fast_hash::FastHashSet<(u32, bool, usize)>>,
    > = std::sync::OnceLock::new();
    let lock = SEEN.get_or_init(Default::default);
    if let Ok(mut set) = lock.lock()
        && set.len() < 16
        && set.insert((load.ssbo_byte, ok, matched))
    {
        eprintln!(
            "nvn.strided_select: ssbo_byte=0x{:x} ok={} matched_keys={}",
            load.ssbo_byte, ok, matched
        );
    }
}

#[cold]
fn strided_diag_log(load: &StridedLoad, addr: u64, size: u32, count: u64, admitted: bool) {
    static SEEN: std::sync::OnceLock<
        std::sync::Mutex<platform::fast_hash::FastHashSet<(u32, u32, u32, u64, bool)>>,
    > = std::sync::OnceLock::new();
    let lock = SEEN.get_or_init(Default::default);
    if let Ok(mut set) = lock.lock()
        && set.len() < 16
        && set.insert((load.ssbo_byte, size, load.step, count, admitted))
    {
        eprintln!(
            "nvn.strided_diag: ssbo_byte=0x{:x} addr=0x{:x} size={} step={} start={} word_off={} count={} admitted={}",
            load.ssbo_byte, addr, size, load.step, load.start, load.word_offset, count, admitted,
        );
    }
}

// Private qualification arrays; shared catalogue key arrays stay shared.
const ARC: usize = 2 * size_of::<usize>();
impl Plan {
    pub(in crate::graphics::guest_shaders::resident) fn private_bytes(&self) -> usize {
        size_of::<Self>()
            + ARC
            + self.picks.capacity() * size_of::<Pick>()
            + self
                .picks
                .iter()
                .map(|p| p.groups.capacity() * size_of::<usize>())
                .sum::<usize>()
            + tree::<usize, BTreeSet<u32>>(self.fixed.len())
            + self
                .fixed
                .values()
                .map(|s| tree::<u32, ()>(s.len()))
                .sum::<usize>()
            + tree::<usize, ()>(self.whole.len())
            + tree::<BankWord, ()>(self.dependencies.len())
    }
}
impl Selector {
    pub(in crate::graphics::guest_shaders::resident) fn private_bytes(
        &self,
        descriptors: &super::super::descriptors::Descriptors<CheckedView>,
    ) -> usize {
        size_of::<Self>()
            + ARC
            + self.groups.capacity() * size_of::<GroupSlots>()
            + self.fixed.capacity() * size_of::<usize>()
            + self
                .groups
                .iter()
                .zip(&descriptors.images)
                .filter(|(_, group)| group.elements.catalogue_owner().is_none())
                .map(|(slots, _)| arc(&slots.keys))
                .sum::<usize>()
    }
}
