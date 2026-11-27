//! Immutable shader inputs keep their address until actual values change.
//! Buffer ownership, including every native Span, excludes overwrite in flight.
use crate::{
    Error, PhysicalInputs, PhysicalReadRole, PhysicalSlice, PhysicalUse, Preparation,
    allocation::Span,
};
use std::sync::Arc;
mod bank;
mod retirement;
mod sparse;
mod storage;
mod words;
use retirement::Origin;
pub use retirement::{DormantInputs, DormantReceipt};
pub use sparse::SparseData;
use storage::Slot;
pub(crate) use storage::{PhysicalCharge, Store};

/// Original CPU-published words for a shader root whose address is private
/// and whose header cannot be patched by a GPU producer.
#[derive(Clone)]
pub struct ImmutableRoot {
    pub(crate) source_address: u64,
    pub(crate) words: Arc<[u32]>,
    pub(crate) len: usize,
}

impl ImmutableRoot {
    pub(crate) fn bytes(&self) -> &[u8] {
        // Publication's exact words in the runtime's little-endian ABI.
        assert!(cfg!(target_endian = "little"));
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast(), self.len) }
    }
}

#[derive(Default)]
pub struct DataPublication {
    current: Option<Slot>,
    store: std::sync::Weak<Store>,
    inputs: PhysicalInputs,
}

impl Drop for DataPublication {
    fn drop(&mut self) {
        self.inputs = PhysicalInputs::default();
        if let (Some(slot), Some(store)) = (self.current.take(), self.store.upgrade()) {
            store.retire(slot);
        }
    }
}

impl Preparation {
    /// Advisory gate for packet-side retries. A fresh control retirement can
    /// still run ordinary nomination, which also prunes expired tickets.
    pub fn has_dormant_input_room(&self) -> bool {
        self.0.publications.has_dormant_input_room()
    }

    pub fn nominate_dormant_inputs(
        &self,
        owner: &Arc<dyn DormantInputs>,
        receipt: &Arc<DormantReceipt>,
        prior_refusal: bool,
    ) -> bool {
        let origin = if prior_refusal {
            Origin::RetryPacket
        } else {
            Origin::FirstPacket
        };
        self.0.publications.nominate(owner, receipt, origin)
    }
}

impl DataPublication {
    /// Keep the physical row with the original value publication. This is an
    /// input-group loan only; publish still checks every changed bank view.
    pub fn inputs(&mut self, slice: PhysicalSlice, read_role: PhysicalReadRole) -> PhysicalInputs {
        if self
            .inputs
            .last()
            .is_none_or(|old| old.read_role != read_role || !old.range.same_range(&slice))
        {
            let inputs: PhysicalInputs = vec![PhysicalUse {
                range: slice,
                write: false,
                read_role,
            }]
            .into();
            if self.current.as_ref().is_none_or(|slot| {
                !Arc::ptr_eq(&slot.buffer, &inputs.last().unwrap().range.span.buffer)
                    || inputs.last().unwrap().range.span.offset != 0
                    || inputs.last().unwrap().range.size() != slot.len as u64
            }) {
                return inputs;
            }
            self.inputs = inputs;
        }
        self.inputs.clone()
    }

    /// No existing store means the packet owns first registration, not a retry.
    pub fn nominate_dormant_inputs(
        &self,
        owner: &Arc<dyn DormantInputs>,
        receipt: &Arc<DormantReceipt>,
    ) -> Option<bool> {
        self.store
            .upgrade()
            .map(|store| store.nominate(owner, receipt, Origin::Control))
    }

    pub fn retained(&self) -> bool {
        self.current.is_some()
    }

    /// The caller already owns the exact unchanged input generation.
    pub fn lend(&self, device: &Preparation) -> Result<Option<PhysicalSlice>, Error> {
        let Some(slot) = &self.current else {
            return Ok(None);
        };
        if !Arc::ptr_eq(&slot.buffer.ctx, device.context()) {
            return Err(Error::WrongDevice);
        }
        device.0.publications.lent();
        Ok(Some(slot.slice()))
    }

    /// Publish a view of the original validated sparse input. Unselected and
    /// omitted words are zero; prior native consumers keep their old value.
    pub fn publish_sparse(
        &mut self,
        device: &Preparation,
        data: &SparseData,
        prefix: usize,
        fixed: Option<&Arc<[std::ops::Range<u32>]>>,
        ignored: [u32; 3],
    ) -> Result<PhysicalSlice, Error> {
        let probe = data.trace_publication();
        if self.current.as_ref().is_some_and(|slot| {
            slot.shadow
                .bank()
                .is_some_and(|bank| bank.is_sparse(data, prefix, fixed, ignored))
        }) {
            let slice = self
                .lend(device)?
                .ok_or(Error::Invalid("missing bank publication"))?;
            sparse_trace(probe, "owner_loan", &slice, 0, 0);
            return Ok(slice);
        }
        let input = bank::Bank::sparse(data, prefix, fixed, ignored)?;
        self.publish_input(device, input.len(), input, probe)
    }

    /// Borrow the original immutable dense bank without making sparse pairs.
    /// The selected view and original Arc become the physical value receipt.
    pub fn publish_bytes(
        &mut self,
        device: &Preparation,
        data: &Arc<[u8]>,
        prefix: usize,
        fixed: Option<&Arc<[std::ops::Range<u32>]>>,
        ignored: [u32; 3],
    ) -> Result<PhysicalSlice, Error> {
        if self.current.as_ref().is_some_and(|slot| {
            slot.shadow
                .bank()
                .is_some_and(|bank| bank.is_dense(data, prefix, fixed, ignored))
        }) {
            return self
                .lend(device)?
                .ok_or(Error::Invalid("missing bank publication"));
        }
        let input = bank::Bank::dense(data, prefix, fixed, ignored)?;
        self.publish_input(device, input.len(), input, None)
    }

    /// Each original typed row supplies its complete words. The width proof
    /// comes from the type, not an extra traversal of the input.
    pub fn publish_rows<R, const WORDS: usize>(
        &mut self,
        device: &Preparation,
        rows: &[R],
        words: fn(&R) -> [u32; WORDS],
    ) -> Result<PhysicalSlice, Error> {
        let len = rows
            .len()
            .checked_mul(WORDS)
            .and_then(|n| n.checked_mul(4))
            .ok_or(Error::Invalid("resident publication record size"))?;
        self.publish_input(
            device,
            len,
            words::Dense::new(len, rows.iter().flat_map(words))?,
            None,
        )
    }

    pub fn publish_root<const WORDS: usize>(
        &mut self,
        device: &Preparation,
        words: [u32; WORDS],
    ) -> Result<(PhysicalSlice, Option<ImmutableRoot>), Error> {
        let root = self.publish_rows(device, std::slice::from_ref(&words), |words| *words)?;
        let receipt = self.current.as_ref().and_then(|slot| {
            let words::Shadow::Dense(words) = &slot.shadow else {
                return None;
            };
            Some(ImmutableRoot {
                source_address: root.address(),
                words: words.clone(),
                len: slot.len,
            })
        });
        Ok((root, receipt))
    }

    fn publish_input(
        &mut self,
        device: &Preparation,
        len: usize,
        input: impl words::Input,
        probe: Option<u64>,
    ) -> Result<PhysicalSlice, Error> {
        let store = &device.0.publications;
        // Only consumers may prevent exclusive overwrite. The publication's
        // own optional row group must not masquerade as an in-flight lease.
        self.inputs = PhysicalInputs::default();
        if let Some(slot) = &self.current {
            if !Arc::ptr_eq(&slot.buffer.ctx, device.context()) {
                return Err(Error::WrongDevice);
            }
            // Exclusive storage can merge old and new words directly. Only
            // an in-flight slot needs a no-change decision before forking.
            if slot.len == len && Arc::strong_count(&slot.buffer) != 1 && input.same(&slot.shadow) {
                store.lent();
                let slice = slot.slice();
                sparse_trace(probe, "value_loan", &slice, 0, 0);
                return Ok(slice);
            }
        }
        let mut slot = self.current.take();
        if slot.as_ref().is_some_and(|slot| {
            slot.buffer.size < len as u64
                || slot.shadow.form() != input.form()
                || Arc::strong_count(&slot.buffer) != 1
        }) {
            store.retire(slot.take().unwrap());
        }
        let (mut slot, kind, initialized) = match slot {
            Some(slot) => (slot, "overwrite", 0),
            None => match store.acquire(device.context(), len, input.form())? {
                Some((slot, initialized)) => (
                    slot,
                    if initialized == 0 {
                        "recycled"
                    } else {
                        "allocated"
                    },
                    initialized,
                ),
                None => {
                    self.store = Arc::downgrade(store);
                    let span = device.0.shader_data.reserve(device.context(), len)?;
                    let mut writes = 0;
                    crate::program::shader_data::initialize(&span, |_, bytes| {
                        writes = input.initialize(bytes);
                        Ok(())
                    })?;
                    store.unretained(len as u64, writes);
                    let slice = PhysicalSlice::private(span, false);
                    sparse_trace(probe, "arena", &slice, writes, len as u64);
                    return Ok(slice);
                }
            },
        };
        let written = slot.update(len, input)?;
        let slice = slot.slice();
        self.current = Some(slot);
        self.store = Arc::downgrade(store);
        store.published();
        sparse_trace(probe, kind, &slice, written, initialized);
        Ok(slice)
    }
}

impl Slot {
    fn slice(&self) -> PhysicalSlice {
        PhysicalSlice::private(
            Span {
                buffer: self.buffer.clone(),
                offset: 0,
                len: self.len as u64,
            },
            false,
        )
    }

    fn update(&mut self, len: usize, input: impl words::Input) -> Result<u64, Error> {
        let shadow = &mut self.shadow;
        let old_len = self.len;
        let changed = crate::upload_arena::Mapped::exclusive(&self.buffer, |bytes| {
            input.update(shadow, bytes, old_len)
        })?;
        self.len = len;
        self.counts.write(changed);
        Ok(changed)
    }
}

fn sparse_trace(
    probe: Option<u64>,
    kind: &str,
    slice: &PhysicalSlice,
    written: u64,
    initialized: u64,
) {
    if let Some(value) = probe {
        platform::frame_trace::event(
            "nvn_sparse_bank",
            format_args!(
                "phase=publication value={value} kind={kind} address={} bytes={} written_bytes={written} initialized_bytes={initialized}",
                slice.address(),
                slice.size(),
            ),
        );
    }
}
