//! Queue binding state and the native compiler's NVN2 constant banks.
use super::*;
mod payload;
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
mod read;
mod tables;
pub(super) use payload::Payload;
pub(in crate::graphics) use read::{BindingRead, BufferOwners, BufferProof};
use std::sync::atomic::{AtomicU64, Ordering};
pub(in crate::graphics) use tables::{BindingTable, DeferredHandles, TableSources};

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
}

fn word(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
