//! One recorded site retains its latest logical bank products. The source
//! owns run order and destinations. The submitting projection owns live words.
use super::super::tables::TableProof;
use super::*;

thread_local! {
    static THREAD_SPARSE_SCRATCH: std::cell::RefCell<Vec<(u16, u32)>> =
        std::cell::RefCell::new(Vec::with_capacity(256));
}

#[inline]
fn take_sparse_scratch(min_cap: usize) -> Vec<(u16, u32)> {
    THREAD_SPARSE_SCRATCH.with(|cell| {
        let mut buf = std::mem::take(&mut *cell.borrow_mut());
        if buf.capacity() < min_cap {
            buf.reserve(min_cap - buf.capacity());
        }
        buf
    })
}

#[inline]
fn return_sparse_scratch(mut buf: Vec<(u16, u32)>) {
    buf.clear();
    if buf.capacity() <= 4096 {
        THREAD_SPARSE_SCRATCH.with(|cell| {
            let mut slot = cell.borrow_mut();
            if buf.capacity() >= slot.capacity() {
                *slot = buf;
            }
        });
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct CapturedBanks {
    banks: Option<Arc<Banks>>,
    driver: Option<[u32; 6]>,
    runs: smallvec::SmallVec<[Option<TableProof>; 8]>,
    guest_uniforms: Option<TableProof>,
}

impl CapturedBanks {
    pub fn capture(
        &mut self,
        program: &Program,
        input: &dyn BindingRead,
        launch: Launch,
    ) -> Result<(Arc<Banks>, u32, SparseWrites), BootFault> {
        let result = self.update(program, input, launch);
        if result.is_err() {
            // A later run may fault after an earlier run renewed its proof.
            // No such proof may qualify the previous successful banks.
            *self = Self::default();
        }
        result
    }

    fn update(
        &mut self,
        program: &Program,
        input: &dyn BindingRead,
        launch: Launch,
    ) -> Result<(Arc<Banks>, u32, SparseWrites), BootFault> {
        self.runs.resize_with(program.runs, || None);
        let mut proofs = self.runs.as_mut_slice();
        let mut changed = None;
        let mut changed_slots = 0;
        let mut sparse = SparseWrites::default();
        let mut driver = None;
        let guest_sources = (program.guest_uniforms != 0)
            .then(|| input.table_sources(BindingTable::Uniform, program.guest_uniforms, false));
        let same_guests = guest_sources.as_ref().is_some_and(|sources| {
            sources.qualify(BindingTable::Uniform, &mut self.guest_uniforms)
        });

        for (slot, operation) in &program.operations {
            let old = self.banks.as_ref().map(|banks| &banks.banks[*slot]);
            let new = match operation {
                Operation::Source { .. } if old.is_some() => continue,
                Operation::Source { offset, len } => Bank::Source {
                    offset: *offset,
                    len: *len,
                },
                Operation::Guest(_) if same_guests => continue,
                Operation::Guest(i) => {
                    let bank =
                        Bank::Guest(guest_sources.as_ref().unwrap().bindings_for(*i).ubo[*i]);
                    if old.is_some_and(|old| old.same_value(&bank)) {
                        continue;
                    }
                    bank
                }
                Operation::Bytes(bytes) => {
                    let words = if *slot == 0 {
                        let words = program.launch_words(launch)?;
                        driver = Some(words);
                        words
                    } else {
                        [0; 6]
                    };
                    let (current, rest) = proofs.split_at_mut(bytes.runs.len());
                    proofs = rest;
                    let (bank, _data_changed) = bytes.capture(
                        input,
                        current,
                        old,
                        words,
                        *slot != 0 || self.driver == driver,
                        &mut sparse,
                    )?;
                    let bank = bank.map(Bank::Bytes);
                    let new = bank
                        .as_ref()
                        .is_some_and(|bank| old.is_none_or(|old| !old.same_value(bank)));
                    if !new {
                        continue;
                    }
                    bank.unwrap()
                }
            };
            changed_slots |= 1 << slot;
            changed
                .get_or_insert_with(|| self.banks.as_deref().cloned().unwrap_or_else(empty))
                .banks[*slot] = new;
        }
        if let Some(banks) = changed {
            self.banks = Some(Arc::new(banks));
        }
        self.driver = driver;
        let banks = self.banks.get_or_insert_with(|| Arc::new(empty())).clone();
        Ok((banks, changed_slots, sparse))
    }
}

fn empty() -> Banks {
    Banks {
        banks: std::array::from_fn(|_| Bank::Empty),
    }
}

impl Bytes {
    fn capture(
        &self,
        input: &dyn BindingRead,
        proofs: &mut [Option<TableProof>],
        previous: Option<&Bank>,
        launch: [u32; 6],
        same_launch: bool,
        stats: &mut SparseWrites,
    ) -> Result<(Option<Payload>, bool), BootFault> {
        let sparse = self.sparse && input.sparse_tables();
        let prior = match previous {
            Some(Bank::Bytes(Payload::Sparse(prior))) if sparse => Some(prior.words()),
            _ => None,
        };
        let mut literal_emitted = false;
        let mut launch_cursor = 0usize;
        let emit_before = |out: &mut Output,
                           limit: usize,
                           literal_emitted: &mut bool,
                           launch_cursor: &mut usize| {
            // 0x610 strictly precedes all graphics launch offsets [0x644..=0x8f0].
            if self.driver_literal && !*literal_emitted && 0x610 < limit {
                out.word(0x610, 2047f32.to_bits());
                *literal_emitted = true;
            }
            while let Some(&at) = self.launch.get(*launch_cursor)
                && at < limit
            {
                out.word(at, launch[*launch_cursor]);
                *launch_cursor += 1;
            }
        };
        let allocate = || {
            if sparse {
                Output::Sparse(take_sparse_scratch(prior.map_or(64, |p| p.len() + 8)))
            } else {
                Output::Dense(vec![0; self.len])
            }
        };
        let mut out = (previous.is_none() || !same_launch).then(allocate);
        // At most eight root tables and four resource tables in a compute
        // driver bank. Each bit qualifies an entire prefix of up to 128 slots.
        let mut changed = 0u16;
        for (i, (run, proof)) in self.runs.iter().zip(proofs).enumerate() {
            let sources = run.sources(input, sparse);
            let same = sources.qualify(run.input, proof);
            if !same {
                changed |= 1 << i;
                if out.is_none() {
                    let mut rebuilt = allocate();
                    for unchanged in &self.runs[..i] {
                        if sparse {
                            emit_before(
                                &mut rebuilt,
                                unchanged.at,
                                &mut literal_emitted,
                                &mut launch_cursor,
                            );
                        }
                        if let Some(prior) = prior {
                            unchanged.copy_sparse(&mut rebuilt, prior);
                        } else {
                            // Overlapping dense destinations must replay the
                            // prefix; each run cannot borrow its own words.
                            unchanged.write(&mut rebuilt, &unchanged.sources(input, sparse))?;
                        }
                    }
                    out = Some(rebuilt);
                }
            }
            if let Some(out) = &mut out {
                if sparse {
                    emit_before(out, run.at, &mut literal_emitted, &mut launch_cursor);
                }
                if same && let Some(prior) = prior {
                    run.copy_sparse(out, prior);
                } else {
                    run.write(out, &sources)?;
                }
            }
        }
        let data_changed = previous.is_none() || changed != 0;
        let Some(mut out) = out else {
            return Ok((None, false));
        };
        if sparse {
            emit_before(
                &mut out,
                usize::MAX,
                &mut literal_emitted,
                &mut launch_cursor,
            );
        } else {
            if self.driver_literal {
                out.word(0x610, 2047f32.to_bits());
            }
            for (&at, value) in self.launch.iter().zip(launch) {
                out.word(at, value);
            }
        }
        if let Output::Sparse(words) = out {
            if prior == Some(words.as_slice()) {
                return_sparse_scratch(words);
                return Ok((None, false));
            }
            stats.banks += 1;
            stats.dense_bytes += self.len as u64;
            stats.words += words.len() as u64;
            let exact = words.to_vec();
            return_sparse_scratch(words);
            return Ok((
                Some(Payload::Sparse(nvn::SparseData::new_prevalidated_sorted(
                    self.len, exact,
                ))),
                data_changed,
            ));
        }
        Ok((Some(out.finish(self.len)), data_changed))
    }
}

impl Run {
    fn copy_sparse(&self, out: &mut Output, prior: &[(u16, u32)]) {
        let Output::Sparse(words) = out else {
            unreachable!()
        };
        // The compiled sparse layout proves run and literal/launch disjointness.
        let end = self.at + usize::from(self.count) * usize::from(self.stride);
        let first = prior.partition_point(|&(at, _)| usize::from(at) < self.at);
        let rest = &prior[first..];
        let borrowed = &rest[..rest.partition_point(|&(at, _)| usize::from(at) < end)];
        words.extend_from_slice(borrowed);
    }

    fn sources<'a>(&self, input: &'a dyn BindingRead, sparse: bool) -> TableSources<'a> {
        input.table_sources(self.input, u128::MAX >> (128 - self.count), sparse)
    }
}
