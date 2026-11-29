//! Queue binding state and the native compiler's NVN2 constant banks.
use super::*;
mod payload;
mod policy {
    //! Native bank proofs use source-declared storage kinds and extents, not
    //! invocation word values. Only an actual launch patch changes their policy.
    use super::*;

    pub(super) enum Storage {
        Source { offset: usize, len: usize },
        Private(usize),
        Mutable,
    }

    pub(in crate::graphics::guest_shaders) struct Policy {
        readonly: u32,
        domain: bool,
        compute: bool,
        first_instance_constant: bool,
    }

    impl Policy {
        pub(super) fn new(analysis: &n::Analysis, storage: impl Fn(usize) -> Storage) -> Self {
            let mut domain = analysis.qualified_constant_bytes.is_some_and(|bytes| {
                matches!(storage(1), Storage::Source { offset, len }
                if offset == analysis.program.constants_offset as usize
                    && len == analysis.program.constants_bytes as usize
                    && offset.is_multiple_of(4) && len >= bytes as usize)
            });
            let mut readonly = 0;
            for used in &analysis.native_constants {
                let slot = usize::from(used.bank);
                let (private, covers) = match storage(slot) {
                    Storage::Source { offset, len } => (
                        true,
                        offset.is_multiple_of(4) && len >= used.minimum_bytes as usize,
                    ),
                    Storage::Private(len) if len != 0 => (true, len >= used.minimum_bytes as usize),
                    _ => (false, false),
                };
                readonly |= u32::from(private) << slot;
                domain &= used.minimum_bytes == 0 || covers;
            }
            Self {
                readonly,
                domain,
                compute: analysis.program.stage == n::Stage::Compute,
                first_instance_constant: analysis.first_instance_constant,
            }
        }

        pub fn binding_alignment(caps: &nvn::GpuCaps) -> u64 {
            caps.limits
                .min_uniform_buffer_offset_alignment
                .max(caps.limits.min_storage_buffer_offset_alignment)
        }

        pub fn project(&self, launch: Launch, caps: &nvn::GpuCaps) -> (u32, bool) {
            self.project_aligned(launch, Self::binding_alignment(caps))
        }

        pub fn project_aligned(&self, launch: Launch, alignment: u64) -> (u32, bool) {
            // Data buffers honour the device's storage/uniform alignments. The
            // ordered compute argument copy is private to its eventual reader.
            let patch = launch
                .driver_patch()
                .filter(|&patch| patch != (0x644, 4) || self.first_instance_constant);
            let mutable_c0 = patch.is_some() && !(self.compute && patch == Some((4, 12)));
            (
                self.readonly & !u32::from(mutable_c0),
                self.domain && alignment >= 4 && alignment.is_multiple_of(4),
            )
        }
    }
}
pub(super) use policy::Policy as ExecutableBankPolicy;
pub(super) mod program;
mod read;
mod tables;
pub(super) use payload::{Payload, PointerVisitError};
pub(in crate::graphics) use read::{BindingRead, BufferOwners, BufferProof};
pub(in crate::graphics) use tables::{BindingTable, DeferredHandles, TableSources};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TABLE_VERSION: AtomicU64 = AtomicU64::new(1);

fn next_table_version() -> u64 {
    NEXT_TABLE_VERSION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct Range {
    pub address: u64,
    pub size: u64,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Bindings {
    pub ubo: Table<Range, 18>,
    pub ssbo: Table<Range, 16>,
    pub textures: Table<u64, 128>,
    pub samplers: Table<u64, 128>,
    pub images: Table<u64, 32>,
    pub roots: Table<Table<u32, 64>, 8>,
}

// Recorded launches retain snapshots. A write forks only its own table;
// unchanged tables carry their identity into the next operand capture.
#[derive(Clone)]
pub(crate) struct Table<T, const N: usize>(Arc<TableData<T, N>>);

struct TableData<T, const N: usize> {
    values: [T; N],
    version: u64,
}

impl<T: Clone, const N: usize> Clone for TableData<T, N> {
    fn clone(&self) -> Self {
        Self {
            values: self.values.clone(),
            version: next_table_version(),
        }
    }
}

impl<T, const N: usize> Table<T, N> {
    // A capture pins only this monotonic version. Mutating a uniquely writable
    // table advances its version without cloning its inline values or allocating.
    fn version(&self) -> u64 {
        self.0.version
    }
}

impl<T: Default, const N: usize> Default for Table<T, N> {
    fn default() -> Self {
        Self(Arc::new(TableData {
            values: std::array::from_fn(|_| T::default()),
            version: next_table_version(),
        }))
    }
}

impl<T: PartialEq, const N: usize> PartialEq for Table<T, N> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.values == other.0.values
    }
}

impl<T, const N: usize> std::ops::Deref for Table<T, N> {
    type Target = [T; N];
    fn deref(&self) -> &Self::Target {
        &self.0.values
    }
}

impl<T: Clone, const N: usize> std::ops::DerefMut for Table<T, N> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        let table = Arc::make_mut(&mut self.0);
        table.version = next_table_version();
        &mut table.values
    }
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            ubo: Default::default(),
            ssbo: Default::default(),
            textures: Default::default(),
            samplers: Default::default(),
            images: Default::default(),
            roots: Default::default(),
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
            (Self::Bytes(a), Self::Bytes(b)) => a.same_owner(b),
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

    pub(super) fn visit_pointers<E>(
        &self,
        source: &n::Source,
        launch: Launch,
        bank: u8,
        byte: usize,
        len: usize,
        stride: usize,
        mut visit: impl FnMut(u64) -> Result<(), E>,
    ) -> Result<(), PointerVisitError<E>> {
        if stride == 0 || len < 8 || byte > len - 8 {
            return Err(PointerVisitError::Boundary);
        }
        let total_slots = (len - 8 - byte) / stride + 1;
        let last_at = byte + (total_slots - 1) * stride;
        if u32::try_from(last_at).is_err() {
            return Err(PointerVisitError::Boundary);
        }
        if (last_at as u32).checked_add(4).is_none() {
            return Err(PointerVisitError::Authority);
        }
        let patch = (bank == 0).then(|| launch.driver_patch()).flatten();
        if patch_overlaps_strided(byte, last_at, stride, patch) {
            return Err(PointerVisitError::Authority);
        }
        match self.banks.get(usize::from(bank)) {
            Some(Bank::Bytes(payload)) => {
                payload.visit_pointers(byte, last_at, stride, total_slots, &mut visit)
            }
            Some(Bank::Source {
                offset,
                len: src_len,
            }) => {
                let bytes = source
                    .code()
                    .get(
                        *offset
                            ..offset
                                .checked_add(*src_len)
                                .ok_or(PointerVisitError::Authority)?,
                    )
                    .ok_or(PointerVisitError::Authority)?;
                payload::visit_dense_pointers(bytes, byte, last_at, stride, &mut visit)
            }
            _ => Err(PointerVisitError::Authority),
        }
    }
}

fn patch_overlaps_strided(
    byte: usize,
    last_at: usize,
    stride: usize,
    patch: Option<(u64, u64)>,
) -> bool {
    let Some((offset, size)) = patch else {
        return false;
    };
    if size == 0 {
        return false;
    }
    let Some(high) = offset.checked_add(size) else {
        return true;
    };
    let byte = byte as u64;
    if byte >= high {
        return false;
    }
    let low = offset.saturating_sub(7);
    let first = if byte >= low {
        byte
    } else {
        let stride = stride as u64;
        let steps = (low - byte).div_ceil(stride);
        match steps.checked_mul(stride).and_then(|d| byte.checked_add(d)) {
            Some(at) => at,
            None => return false,
        }
    };
    first <= last_at as u64 && first < high
}

fn word(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
