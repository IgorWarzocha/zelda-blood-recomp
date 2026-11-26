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
    ) -> Result<(Arc<Banks>, u32), BootFault> {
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
    ) -> Result<(Arc<Banks>, u32), BootFault> {
        self.runs.resize_with(program.runs, || None);
        let mut proofs = self.runs.as_mut_slice();
        let mut changed = None;
        let mut changed_slots = 0;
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
                Operation::Private(bytes) => {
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
                    )?
                    else {
                        continue;
                    };
                    Bank::Private(payload)
                }
            };
            if old.is_some_and(|old| old.same_owner(&new)) {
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
        Ok((banks, changed_slots))
    }
}

fn empty() -> Banks {
    Banks {
        banks: std::array::from_fn(|_| Bank::Empty),
    }
}

impl PrivateBank {
    fn capture(
        &self,
        input: &dyn BindingRead,
        proofs: &mut [Option<TableProof>],
        previous: Option<&Bank>,
        launch: [u32; 6],
        same_launch: bool,
    ) -> Result<Option<Arc<nvn::constant_input::Inputs>>, BootFault> {
        use nvn::constant_input::Inputs;
        let prior = match previous {
            Some(Bank::Private(inputs)) => Some(inputs),
            _ => None,
        };
        let mut changed = match prior {
            None => Some(Inputs::new(&self.layout, launch)),
            Some(previous) if !same_launch => {
                let mut next = (**previous).clone();
                next.set_launch(launch);
                Some(next)
            }
            _ => None,
        };
        let sparse = self.layout.sparse && input.sparse_tables();
        for (index, (run, proof)) in self.runs.iter().zip(proofs).enumerate() {
            let sources = input.table_sources(run.input, u128::MAX >> (128 - run.count), sparse);
            if sources.qualify(proof, |visit| {
                input.deferred_words(run.input, run.count, visit)
            }) {
                continue;
            }
            let values = run.capture(input, sources.active())?;
            if !prior.is_some_and(|old| old.run_matches(index, &values)) {
                changed
                    .get_or_insert_with(|| (**prior.unwrap()).clone())
                    .set_run(index, values);
            }
        }
        Ok(changed.map(Arc::new))
    }
}

impl Run {
    fn capture(
        &self,
        input: &dyn BindingRead,
        active: u128,
    ) -> Result<nvn::constant_input::Run, BootFault> {
        use nvn::constant_input::Run;
        match self.input {
            BindingTable::Uniform | BindingTable::Storage => Run::buffers(active, |i| {
                let range = match self.input {
                    BindingTable::Uniform => input.uniform(i)?,
                    _ => input.storage(i)?,
                };
                let bytes = u32::try_from(range.size)
                    .map_err(|_| fault("NVN binding size exceeds driver ABI"))?;
                Ok((range.address, bytes))
            }),
            BindingTable::Texture => Run::handles(active, |i| input.texture(i)),
            BindingTable::Sampler => Run::handles(active, |i| input.sampler(i)),
            BindingTable::Image => Run::handles(active, |i| input.image(i)),
            BindingTable::Root(bank) => Run::roots(active, |i| input.root(bank, i)),
        }
    }
}
