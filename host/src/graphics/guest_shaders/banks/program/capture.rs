//! One recorded site retains its latest logical bank products. The source
//! owns run order and destinations. The submitting projection owns live words.
use super::super::tables::TableProof;
use super::*;

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct CapturedBanks {
    banks: Option<Arc<Banks>>,
    driver: Option<[u32; 6]>,
    runs: Vec<Option<TableProof>>,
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
        let same_guests = program.guest_uniforms != 0
            && input
                .table_sources(BindingTable::Uniform, program.guest_uniforms, false)
                .qualify(&mut self.guest_uniforms, |_| {});

        for (slot, operation) in &program.operations {
            let old = self.banks.as_ref().map(|banks| &banks.banks[*slot]);
            let new = match operation {
                Operation::Source { .. } if old.is_some() => continue,
                Operation::Source { offset, len } => Bank::Source {
                    offset: *offset,
                    len: *len,
                },
                Operation::Guest(_) if same_guests => continue,
                Operation::Guest(i) => Bank::Guest(input.uniform(*i)?),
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
                    let Some(payload) = bytes.capture(
                        input,
                        current,
                        old,
                        words,
                        *slot != 0 || self.driver == driver,
                        &mut sparse,
                    )?
                    else {
                        continue;
                    };
                    Bank::Bytes(payload)
                }
            };
            if old.is_some_and(|old| old.same_value(&new)) {
                continue;
            }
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
    ) -> Result<Option<Payload>, BootFault> {
        let sparse = self.sparse && input.sparse_tables();
        // At most eight root tables and four resource tables in a compute
        // driver bank. Each bit qualifies an entire prefix of up to 128 slots.
        let mut changed = 0u16;
        for (i, (run, proof)) in self.runs.iter().zip(proofs).enumerate() {
            let sources = run.sources(input, sparse);
            if !sources.qualify(proof, |visit| {
                input.deferred_words(run.input, run.count, visit)
            }) {
                changed |= 1 << i;
            }
        }
        if previous.is_some() && same_launch && changed == 0 {
            return Ok(None);
        }
        let prior = match previous {
            Some(Bank::Bytes(Payload::Sparse(prior))) if sparse => Some(prior.words()),
            _ => None,
        };
        let mut out = if sparse {
            Output::Sparse(Vec::new())
        } else {
            Output::Dense(vec![0; self.len])
        };
        for (i, run) in self.runs.iter().enumerate() {
            if changed & (1 << i) == 0
                && let Some(prior) = prior
                && let Output::Sparse(words) = &mut out
            {
                // Sparse programs prove disjoint runs and literal/launch
                // destinations. Keep only the old words of this exact run.
                let end = run.at + usize::from(run.count) * usize::from(run.stride);
                let first = prior.partition_point(|&(at, _)| usize::from(at) < run.at);
                let rest = &prior[first..];
                words.extend_from_slice(
                    &rest[..rest.partition_point(|&(at, _)| usize::from(at) < end)],
                );
            } else {
                run.write(&mut out, input, run.sources(input, sparse).active())?;
            }
        }
        if self.driver_literal {
            out.word(0x610, 2047f32.to_bits());
        }
        for (&at, value) in self.launch.iter().zip(launch) {
            out.word(at, value);
        }
        if let Output::Sparse(words) = &out {
            stats.banks += 1;
            stats.dense_bytes += self.len as u64;
            stats.words += words.len() as u64;
        }
        Ok(Some(out.finish(self.len)?))
    }
}

impl Run {
    fn sources<'a>(&self, input: &'a dyn BindingRead, sparse: bool) -> TableSources<'a> {
        input.table_sources(self.input, u128::MAX >> (128 - self.count), sparse)
    }
}
