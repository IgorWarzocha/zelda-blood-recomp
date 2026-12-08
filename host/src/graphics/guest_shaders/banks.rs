//! Queue binding state and the native compiler's NVN2 constant banks.
use super::*;
mod policy {
    //! Native bank proofs use source-declared storage kinds and extents, not
    //! invocation word values. A launch patch only changes policy if this
    //! stage can read a physical word the patch would write.
    use super::*;

    pub(in crate::graphics::guest_shaders) struct Policy {
        readonly: u32,
        qualified: u32,
        first_instance_constant: bool,
        mesh_group_reads: u8,
    }

    impl Policy {
        pub(super) fn new(analysis: &n::Analysis) -> Self {
            let (readonly, qualified) = n::static_constant_policy(analysis);
            Self {
                readonly,
                qualified,
                first_instance_constant: analysis.first_instance_constant,
                mesh_group_reads: analysis.mesh_group_reads,
            }
        }

        pub fn binding_alignment(caps: &nvn::GpuCaps) -> u64 {
            caps.limits
                .min_uniform_buffer_offset_alignment
                .max(caps.limits.min_storage_buffer_offset_alignment)
        }

        pub fn project(&self, launch: Launch, caps: &nvn::GpuCaps) -> (u32, u32) {
            self.project_aligned(launch, Self::binding_alignment(caps))
        }

        pub fn project_aligned(&self, launch: Launch, alignment: u64) -> (u32, u32) {
            // Data buffers honour the device's storage/uniform alignments. The
            // ordered compute argument copy is private to its eventual reader.
            let mutable_c0 = match launch {
                Launch::GraphicsIndirect(_) => self.first_instance_constant,
                Launch::MeshIndirect {
                    first_in_driver, ..
                } => {
                    let writes = if first_in_driver { 0b1111 } else { 0b111 };
                    // The same original physical read mask gates the actual
                    // indirect copy. Indexed or unbounded uses set all bits.
                    self.mesh_group_reads & writes != 0
                }
                _ => false,
            };
            let aligned = alignment >= 4 && alignment.is_multiple_of(4);
            (
                self.readonly & !u32::from(mutable_c0),
                if aligned { self.qualified } else { 0 },
            )
        }
    }
}
pub(super) use policy::Policy as ExecutableBankPolicy;
pub(super) mod program;
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::graphics) enum BindingTable {
    Uniform,
    Storage,
    Texture,
    Sampler,
    Image,
    Root(usize),
}

#[derive(Clone)]
pub(super) enum Payload {
    Dense(Box<[u8]>),
    Sparse {
        len: usize,
        words: Box<[(u16, u32)]>,
    },
}

impl Payload {
    pub(super) fn from_sparse(len: usize, words: Vec<(u16, u32)>) -> Self {
        Self::Sparse {
            len,
            words: words.into_boxed_slice(),
        }
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Dense(bytes) => bytes.len(),
            Self::Sparse { len, .. } => *len,
        }
    }

    pub(super) fn word(&self, at: usize) -> Option<u32> {
        match self {
            Self::Dense(bytes) => bytes
                .get(at..at.checked_add(4)?)
                .map(|w| u32::from_le_bytes(w.try_into().unwrap())),
            Self::Sparse { len, words } => {
                if at.checked_add(4)? > *len {
                    return None;
                }
                let idx = words.binary_search_by_key(&(at as u16), |&(pos, _)| pos);
                Some(idx.map_or(0, |i| words[i].1))
            }
        }
    }

    pub(super) fn dense(&self) -> Vec<u8> {
        match self {
            Self::Dense(bytes) => bytes.to_vec(),
            Self::Sparse { len, words } => {
                let mut out = vec![0u8; *len];
                for &(at, value) in words.iter() {
                    let at = usize::from(at);
                    if at + 4 <= *len {
                        word(&mut out, at, value);
                    }
                }
                out
            }
        }
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Dense(a), Self::Dense(b)) => a == b,
            (
                Self::Sparse { len: la, words: wa },
                Self::Sparse { len: lb, words: wb },
            ) => la == lb && wa == wb,
            _ => self.dense() == other.dense(),
        }
    }
}

static NEXT_TABLE_VERSION: AtomicU64 = AtomicU64::new(1);

#[inline]
fn next_table_version() -> u64 {
    const BLOCK: u64 = 1 << 16;
    thread_local! {
        static RANGE: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    }
    RANGE.with(|cell| {
        let (mut cur, mut end) = cell.get();
        if cur == end {
            cur = NEXT_TABLE_VERSION.fetch_add(BLOCK, Ordering::Relaxed);
            end = cur + BLOCK;
        }
        cell.set((cur + 1, end));
        cur
    })
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct Range {
    pub address: u64,
    pub size: u64,
}

pub(crate) trait EmptyArray<const N: usize>: Sized + 'static {
    const EMPTY: &'static [Self; N];
}

impl EmptyArray<18> for Range {
    const EMPTY: &'static [Self; 18] = &[Range {
        address: 0,
        size: 0,
    }; 18];
}

impl EmptyArray<16> for Range {
    const EMPTY: &'static [Self; 16] = &[Range {
        address: 0,
        size: 0,
    }; 16];
}

impl EmptyArray<32> for u64 {
    const EMPTY: &'static [Self; 32] = &[0; 32];
}

impl EmptyArray<64> for u32 {
    const EMPTY: &'static [Self; 64] = &[0; 64];
}

impl EmptyArray<8> for Table<u32, 64> {
    const EMPTY: &'static [Self; 8] = &[const { Table::empty() }; 8];
}

#[derive(Clone, PartialEq)]
pub(crate) struct Bindings {
    pub ubo: Table<Range, 18>,
    pub ssbo: Table<Range, 16>,
    pub textures: ChunkedTable<u64, 32, 4>,
    pub samplers: ChunkedTable<u64, 32, 4>,
    pub images: Table<u64, 32>,
    pub roots: Table<Table<u32, 64>, 8>,
}

// Recorded launches retain snapshots. `None` represents the immutable all-zero
// version-0 table with zero heap allocations and zero refcount traffic on clone
// or drop; mutating forks only the touched table.
#[derive(Clone)]
pub(crate) struct Table<T, const N: usize>(Option<Arc<TableData<T, N>>>);

struct TableData<T, const N: usize> {
    values: [T; N],
    version: u64,
}

impl<T: Clone, const N: usize> Clone for TableData<T, N> {
    fn clone(&self) -> Self {
        Self {
            values: self.values.clone(),
            version: self.version,
        }
    }
}

impl<T, const N: usize> Table<T, N> {
    pub(crate) const fn empty() -> Self {
        Self(None)
    }

    // A capture pins only this monotonic version. Mutating a uniquely writable
    // table advances its version without cloning its inline values or allocating.
    #[inline]
    fn version(&self) -> u64 {
        self.0.as_ref().map_or(0, |t| t.version)
    }

    #[inline]
    pub(crate) fn same_ptr(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl<T: EmptyArray<N>, const N: usize> Default for Table<T, N> {
    #[inline]
    fn default() -> Self {
        Self(None)
    }
}

impl<T: PartialEq + EmptyArray<N>, const N: usize> PartialEq for Table<T, N> {
    fn eq(&self, other: &Self) -> bool {
        self.same_ptr(other) || **self == **other
    }
}

impl<T: EmptyArray<N>, const N: usize> std::ops::Deref for Table<T, N> {
    type Target = [T; N];
    #[inline]
    fn deref(&self) -> &Self::Target {
        match &self.0 {
            Some(table) => &table.values,
            None => T::EMPTY,
        }
    }
}

impl<T: Clone + PartialEq + EmptyArray<N>, const N: usize> Table<T, N> {
    #[inline]
    pub(crate) fn set(&mut self, index: usize, value: T) {
        if self[index] != value {
            (&mut **self)[index] = value;
        }
    }

    #[inline]
    pub(crate) fn set_slice(&mut self, first: usize, values: &[T]) {
        let end = first + values.len();
        if &self[first..end] != values {
            (&mut **self)[first..end].clone_from_slice(values);
        }
    }
}

impl<T: Clone + EmptyArray<N>, const N: usize> std::ops::DerefMut for Table<T, N> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        let arc = self.0.get_or_insert_with(|| {
            Arc::new(TableData {
                values: T::EMPTY.clone(),
                version: 0,
            })
        });
        let table = Arc::make_mut(arc);
        table.version = next_table_version();
        &mut table.values
    }
}

/// 2-level COW table for 128-entry descriptor tables (4 chunks × 32 entries =
/// 256 bytes per COW copy instead of 1032 bytes). Untouched chunks stay `None`
/// so Stage clone/drop avoids bouncing global empty-chunk Arc refcounts.
#[derive(Clone)]
pub(crate) struct ChunkedTable<T, const CHUNK: usize, const CHUNKS: usize> {
    chunks: [Option<Arc<[T; CHUNK]>>; CHUNKS],
    version: u64,
}

impl<T, const CHUNK: usize, const CHUNKS: usize> ChunkedTable<T, CHUNK, CHUNKS> {
    pub(crate) const fn empty() -> Self {
        Self {
            chunks: [const { None }; CHUNKS],
            version: 0,
        }
    }

    #[inline]
    fn version(&self) -> u64 {
        self.version
    }

    #[inline]
    pub(crate) fn same_chunk(&self, other: &Self, chunk: usize) -> bool {
        match (&self.chunks[chunk], &other.chunks[chunk]) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl<T: EmptyArray<CHUNK>, const CHUNK: usize, const CHUNKS: usize> ChunkedTable<T, CHUNK, CHUNKS> {
    #[inline]
    pub(crate) fn chunk_slice(&self, chunk: usize) -> &[T; CHUNK] {
        self.chunks[chunk].as_deref().unwrap_or(T::EMPTY)
    }
}

impl<T: Copy + PartialEq + EmptyArray<CHUNK>, const CHUNK: usize, const CHUNKS: usize>
    ChunkedTable<T, CHUNK, CHUNKS>
{
    #[inline]
    pub(crate) fn set(&mut self, index: usize, value: T) {
        let chunk = index / CHUNK;
        let offset = index % CHUNK;
        if self.chunk_slice(chunk)[offset] != value {
            let arc = self.chunks[chunk].get_or_insert_with(|| Arc::new(*T::EMPTY));
            Arc::make_mut(arc)[offset] = value;
            self.version = next_table_version();
        }
    }

    /// Write a contiguous slice of slots, forking each touched chunk at most
    /// once and advancing the monotonic table version once if any slot changed.
    pub(crate) fn set_slice(&mut self, first: usize, values: &[T]) {
        let mut changed = false;
        let mut cursor = first;
        let mut remaining = values;
        while !remaining.is_empty() {
            let chunk = cursor / CHUNK;
            let offset = cursor % CHUNK;
            let take = (CHUNK - offset).min(remaining.len());
            let slice = &remaining[..take];
            if &self.chunk_slice(chunk)[offset..offset + take] != slice {
                let arc = self.chunks[chunk].get_or_insert_with(|| Arc::new(*T::EMPTY));
                Arc::make_mut(arc)[offset..offset + take].copy_from_slice(slice);
                changed = true;
            }
            cursor += take;
            remaining = &remaining[take..];
        }
        if changed {
            self.version = next_table_version();
        }
    }

    /// Merge masked slots of `chunk` from `other` with at most one COW fork.
    /// Returns `true` if any slot in this chunk changed.
    #[inline]
    pub(crate) fn merge_chunk_bits(&mut self, chunk: usize, bits: u32, other: &Self) -> bool {
        if bits == 0 || self.same_chunk(other, chunk) {
            return false;
        }
        if bits == u32::MAX {
            if self.chunk_slice(chunk) == other.chunk_slice(chunk) {
                return false;
            }
            self.chunks[chunk] = other.chunks[chunk].clone();
            return true;
        }
        let src = other.chunk_slice(chunk);
        let cur = self.chunk_slice(chunk);
        let mut rem = bits;
        let mut first_diff = None;
        while rem != 0 {
            let idx = rem.trailing_zeros() as usize;
            rem &= rem - 1;
            if cur[idx] != src[idx] {
                first_diff = Some((idx, rem));
                break;
            }
        }
        let Some((idx, mut rem)) = first_diff else {
            return false;
        };
        let arc = self.chunks[chunk].get_or_insert_with(|| Arc::new(*T::EMPTY));
        let dst = Arc::make_mut(arc);
        dst[idx] = src[idx];
        while rem != 0 {
            let i = rem.trailing_zeros() as usize;
            rem &= rem - 1;
            dst[i] = src[i];
        }
        true
    }

    #[inline]
    pub(crate) fn bump_version(&mut self) {
        self.version = next_table_version();
    }
}

impl<T: EmptyArray<CHUNK>, const CHUNK: usize, const CHUNKS: usize> std::ops::Index<usize>
    for ChunkedTable<T, CHUNK, CHUNKS>
{
    type Output = T;
    #[inline]
    fn index(&self, index: usize) -> &Self::Output {
        &self.chunk_slice(index / CHUNK)[index % CHUNK]
    }
}

impl<T: PartialEq + EmptyArray<CHUNK>, const CHUNK: usize, const CHUNKS: usize> PartialEq
    for ChunkedTable<T, CHUNK, CHUNKS>
{
    fn eq(&self, other: &Self) -> bool {
        (0..CHUNKS)
            .all(|i| self.same_chunk(other, i) || self.chunk_slice(i) == other.chunk_slice(i))
    }
}

impl Default for Bindings {
    #[inline]
    fn default() -> Self {
        Self {
            ubo: Table::empty(),
            ssbo: Table::empty(),
            textures: ChunkedTable::empty(),
            samplers: ChunkedTable::empty(),
            images: Table::empty(),
            roots: Table::empty(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Launch {
    Compute([u32; 3]),
    /// The consumer must patch bytes 4..16 of C0 from the actual indirect
    /// argument buffer, after its writer and before the dispatch.
    ComputeIndirect,
    Graphics([u32; 6]),
    /// Only one native draw's BaseInstance may patch this C0 value. A
    /// multi-draw indirect caller needs independent roots or builtin lowering.
    GraphicsIndirect([u32; 6]),
    MeshIndirect {
        first_in_driver: bool,
        first_in_root: bool,
    },
}

impl Launch {
    pub(super) fn driver_patch(self) -> Option<(u64, u64)> {
        match self {
            Self::ComputeIndirect => Some((4, 12)),
            Self::GraphicsIndirect(_) => Some((0x644, 4)),
            Self::MeshIndirect {
                first_in_driver, ..
            } => Some((0x8e0, if first_in_driver { 20 } else { 12 })),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub(super) enum Bank {
    Empty,
    Bytes(Payload),
    /// Reuse the retained source allocation instead of copying C1 per draw.
    Source {
        offset: usize,
        len: usize,
    },
    Guest(Range),
}

#[derive(Clone)]
pub(super) struct Banks {
    pub banks: [Bank; n::CBUF_COUNT],
}

impl Bank {
    pub(super) fn same_owner(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Empty, Self::Empty) => true,
            (Self::Guest(a), Self::Guest(b)) => a == b,
            (Self::Source { offset: a, len: x }, Self::Source { offset: b, len: y }) => {
                a == b && x == y
            }
            (Self::Bytes(a), Self::Bytes(b)) => a.same(b),
            _ => false,
        }
    }

    pub(super) fn same_value(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bytes(a), Self::Bytes(b)) => a.same(b),
            _ => self.same_owner(other),
        }
    }
}

pub(super) fn validate_layout(info: n::ProgramInfo) -> Result<(), BootFault> {
    let layout = info.driver;
    if layout.kind == n::DriverKind::Compute
        && (layout.roots.iter().any(|&n| n > 64)
            || layout.uniform_buffers > 16
            || layout.storage_buffers > 16
            || layout.textures > 128
            || layout.images > 32
            || layout.image_start() as usize + usize::from(layout.images) * 8 > 0x800)
    {
        return Err(fault("NVN compute tables exceed C0"));
    }
    Ok(())
}

impl Banks {
    pub(crate) fn word(
        &self,
        source: &n::Source,
        launch: Launch,
        bank: u8,
        byte: u32,
    ) -> Option<u32> {
        self.immutable_word(source, launch.driver_patch(), bank, byte)
    }

    pub(super) fn immutable_word(
        &self,
        source: &n::Source,
        patch: Option<(u64, u64)>,
        bank: u8,
        byte: u32,
    ) -> Option<u32> {
        if bank == 0
            && let Some((offset, size)) = patch
        {
            let byte = u64::from(byte);
            if byte < offset + size && offset < byte + 4 {
                return None;
            }
        }
        let bytes = match self.banks.get(usize::from(bank))? {
            Bank::Empty | Bank::Guest(_) => return None,
            Bank::Bytes(bytes) => return bytes.word(byte as usize),
            Bank::Source { offset, len } => {
                source.code().get(*offset..offset.checked_add(*len)?)?
            }
        };
        let start = byte as usize;
        Some(u32::from_le_bytes(
            bytes.get(start..start.checked_add(4)?)?.try_into().ok()?,
        ))
    }
}

fn word(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
