//! Post-write value proofs, separate from admission of the selected pointee.
use super::*;
use std::{collections::VecDeque, sync::Arc};

const UPDATE_BYTES: usize = 64 * 1024;
const ENTRIES: usize = 256;
const RETAINED_BYTES: usize = 2 * 1024 * 1024;

type Binding = (u64, u64, u64);
type CopyPiece = (Binding, Binding, u64);

fn disjoint_destinations(bindings: impl IntoIterator<Item = Binding>) -> bool {
    let mut bindings: Vec<_> = bindings.into_iter().collect();
    bindings.sort_unstable();
    bindings.windows(2).all(|pair| {
        let (buffer, offset, size) = pair[0];
        buffer != pair[1].0 || offset.checked_add(size).is_some_and(|end| end <= pair[1].1)
    })
}

#[derive(Clone)]
enum Payload {
    Update(Arc<[u8]>, usize),
    Fill([u8; 4], usize),
}

impl Payload {
    fn offset(&self, delta: u64) -> Option<Self> {
        Some(match self {
            Self::Update(bytes, offset) => {
                Self::Update(bytes.clone(), offset.checked_add(delta.try_into().ok()?)?)
            }
            Self::Fill(word, phase) => Self::Fill(*word, (phase + (delta & 3) as usize) & 3),
        })
    }

    fn word(&self) -> Option<[u8; 8]> {
        match self {
            Self::Update(bytes, at) => bytes.get(*at..at.checked_add(8)?)?.try_into().ok(),
            Self::Fill(word, phase) => Some(std::array::from_fn(|i| word[(phase + i) & 3])),
        }
    }

    fn charge(&self) -> usize {
        match self {
            Self::Update(bytes, _) => bytes.len(),
            Self::Fill(_, _) => 0,
        }
    }
}

pub(in crate::native::replay) struct Move {
    destination: Binding,
    payload: Payload,
}

struct Receipt {
    binding: Binding,
    serial: u64,
    version: u64,
    copies: u64,
    epoch: ReplayEpoch,
    payload: Payload,
}

#[derive(Default)]
pub(super) struct Ledger {
    receipts: VecDeque<Receipt>,
    bytes: usize,
    selected: Cell<u64>,
}

impl Ledger {
    fn insert(&mut self, receipt: Receipt) {
        self.bytes += receipt.payload.charge();
        self.receipts.push_back(receipt);
        while self.receipts.len() > ENTRIES || self.bytes > RETAINED_BYTES {
            self.bytes -= self.receipts.pop_front().unwrap().payload.charge();
        }
    }

    fn current(
        &self,
        executor: &Executor,
        runtime: &Runtime,
        (buffer, offset, size): Binding,
    ) -> Result<Option<&Receipt>, Error> {
        let Some(receipt) = self.receipts.iter().rev().find(|receipt| {
            receipt.binding.0 == buffer
                && offset
                    .checked_sub(receipt.binding.1)
                    .and_then(|delta| delta.checked_add(size))
                    .is_some_and(|end| end <= receipt.binding.2)
        }) else {
            return Ok(None);
        };
        let Some(pool) = executor
            .pools
            .get(&receipt.serial)
            .filter(|pool| pool.id == buffer)
        else {
            return Ok(None);
        };
        Ok(
            (runtime.native_content_version(receipt.serial, offset, size)? == receipt.version
                && pool.shadow.input_copy_version(offset, size)? == receipt.copies)
                .then_some(receipt),
        )
    }
}

impl Executor {
    fn remember_pointer_values(&mut self, runtime: &Runtime, movement: Move) -> Result<(), Error> {
        let (id, offset, size) = movement.destination;
        if size == 0 || self.command_cursor.is_none() {
            return Ok(());
        }
        let pool = self.pools.by_id(id).ok_or(Error::Object(id))?;
        // This owner has no canonical CPU alias. Do not infer physical
        // contents from a live CPU pointer or an unselected captured delta.
        if pool.shadow.span.cpu_address.is_some() {
            return Ok(());
        }
        let serial = pool.shadow.span.serial;
        self.native_pointer_reads.relocations.insert(Receipt {
            binding: movement.destination,
            serial,
            version: runtime.native_content_version(serial, offset, size)?,
            copies: pool.shadow.input_copy_version(offset, size)?,
            epoch: runtime.active_replay_epoch()?,
            payload: movement.payload,
        });
        Ok(())
    }

    pub(in crate::native::replay) fn remember_pointer_update(
        &mut self,
        runtime: &Runtime,
        plans: &[Binding],
        bytes: &[u8],
    ) -> Result<(), Error> {
        if bytes.len() > UPDATE_BYTES
            || self.command_cursor.is_none()
            || plans.len() > 1 && !disjoint_destinations(plans.iter().copied())
        {
            return Ok(());
        }
        let mut at = 0;
        for &destination in plans {
            let end = at + usize::try_from(destination.2).map_err(|_| Error::Argument)?;
            if self
                .pools
                .by_id(destination.0)
                .is_some_and(|pool| pool.shadow.span.cpu_address.is_none())
            {
                let payload = bytes.get(at..end).ok_or(Error::Argument)?;
                self.remember_pointer_values(
                    runtime,
                    Move {
                        destination,
                        payload: Payload::Update(Arc::from(payload), 0),
                    },
                )?;
            }
            at = end;
        }
        Ok(())
    }

    pub(in crate::native::replay) fn remember_pointer_fill(
        &mut self,
        runtime: &Runtime,
        plans: &[Binding],
        word: u32,
    ) -> Result<(), Error> {
        if plans.len() > 1 && !disjoint_destinations(plans.iter().copied()) {
            return Ok(());
        }
        for &destination in plans {
            self.remember_pointer_values(
                runtime,
                Move {
                    destination,
                    payload: Payload::Fill(word.to_le_bytes(), 0),
                },
            )?;
        }
        Ok(())
    }

    pub(in crate::native::replay) fn pointer_copy_proofs(
        &self,
        runtime: &Runtime,
        plans: &[CopyPiece],
    ) -> Result<Vec<Move>, Error> {
        let mut proven = Vec::new();
        if self.command_cursor.is_none()
            || self.native_pointer_reads.relocations.receipts.is_empty()
            || plans.len() > 1
                && !disjoint_destinations(plans.iter().map(|&(_, destination, _)| destination))
        {
            return Ok(proven);
        }
        for &(source, destination, _) in plans {
            if let Some(proof) = self
                .native_pointer_reads
                .relocations
                .current(self, runtime, source)?
                && let Some(payload) = proof.payload.offset(source.1 - proof.binding.1)
            {
                proven.push(Move {
                    destination,
                    payload,
                });
            }
        }
        Ok(proven)
    }

    pub(in crate::native::replay) fn remember_pointer_copies(
        &mut self,
        runtime: &Runtime,
        moves: Vec<Move>,
    ) -> Result<(), Error> {
        for movement in moves {
            self.remember_pointer_values(runtime, movement)?;
        }
        Ok(())
    }
}

impl Reads {
    pub(super) fn relocated(
        &self,
        executor: &Executor,
        runtime: &Runtime,
        command: Command,
        range: Range,
    ) -> Result<Option<[u8; 8]>, Error> {
        if self.relocations.receipts.is_empty() || range.size != 8 {
            return Ok(None);
        }
        let (mapping, span, pool_info) = {
            let catalog = runtime.pool_catalog()?;
            let Ok(mapped) = catalog.resolve_range(range.address, range.size) else {
                return Ok(None);
            };
            let Some(span) = mapped
                .single_span()
                .filter(|span| span.size == range.size && span.cpu_address.is_none())
            else {
                return Ok(None);
            };
            (catalog.mapping_generation(), span, mapped.info())
        };
        let Some(pool) = executor.pools.get(&span.serial) else {
            return Ok(None);
        };
        let binding = (pool.id, span.offset, span.size);
        let Some(proof) = self.relocations.current(executor, runtime, binding)? else {
            return Ok(None);
        };
        if executor
            .texture_residents
            .overlapping(&[span])
            .next()
            .is_some()
        {
            return Ok(None);
        }
        // Ordinary source precedence and pending writers still apply. A
        // proof describes private native bytes, not an image or CPU copy.
        runtime.counter_span_dependency(&[span])?;
        runtime.canonical_image_consumer_boundary(&[span], runtime.replay_recording)?;
        let Some(cut) = runtime.queued_native_input_cut()?.map(|cut| cut.key()) else {
            return Ok(None);
        };
        let plan = executor.queued_input_plan_prepared(runtime, range, Some((mapping, span)))?;
        if !plan.copies.is_empty()
            || !plan.gpu_fully_owned()
            || runtime.pool_catalog()?.mapping_generation() != mapping
            || self
                .relocations
                .current(executor, runtime, binding)?
                .is_none()
        {
            return Ok(None);
        }
        let Some(bytes) = proof
            .payload
            .offset(span.offset - proof.binding.1)
            .and_then(|p| p.word())
        else {
            return Ok(None);
        };
        // Promote a command-local dependency, never a fault-checked CPU
        // receipt. Copies during later admission must restart this command.
        self.commands
            .borrow_mut()
            .entry(command)
            .or_default()
            .insert(
                (range.address, range.size),
                Read {
                    cut,
                    address: range.address,
                    span,
                    pool_serial: pool_info.serial,
                    generation: pool_info.generation,
                    version: proof.version,
                    copies: Some(proof.copies),
                    epoch: proof.epoch,
                    pending: None,
                    bytes: Some(bytes),
                    relocated: true,
                    issued: Cell::new(None),
                },
            );
        let selected = self.relocations.selected.get() + 1;
        self.relocations.selected.set(selected);
        if selected.is_power_of_two() {
            eprintln!(
                "nvn: producer-proven nested pointers selected={selected}; ordered GPU transfer value, original cut, exact copy lineage; pointee admission and executed shader guards retained"
            );
        }
        Ok(Some(bytes))
    }
}
