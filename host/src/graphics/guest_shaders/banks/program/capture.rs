//! One recorded site retains its latest logical bank products. The source
//! owns run order and destinations. The submitting projection owns live words.
use super::super::tables::TableProof;
use super::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_shaders) struct CaptureTrace {
    source: [u8; 32],
    origin: &'static str,
    capture: u64,
}

impl CaptureTrace {
    pub fn sample(source: &n::Source, origin: &'static str) -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if !platform::frame_trace::event_enabled("nvn_sparse_bank") {
            return None;
        }
        let capture = NEXT.fetch_add(1, Relaxed);
        (capture < 97 * 2048 && capture.is_multiple_of(97)).then(|| Self {
            source: source.identity(),
            origin,
            capture,
        })
    }
}

#[derive(Default)]
struct BankTrace {
    changed_mask: u16,
    rebuilt: bool,
    launch_changed: bool,
    copied_runs: u32,
    copied_words: usize,
    built_words: usize,
}

impl BankTrace {
    fn report(
        &self,
        trace: CaptureTrace,
        slot: usize,
        runs: usize,
        bank: Option<&Bank>,
        changed: bool,
    ) {
        let Some(Bank::Bytes(Payload::Sparse(data))) = bank else {
            return;
        };
        let value = data.nominate_capture_trace();
        platform::frame_trace::event(
            "nvn_sparse_bank",
            format_args!(
                "phase=capture origin={} capture={} source={} slot={slot} value={value} runs={runs} changed_mask={} launch_changed={} rebuilt={} replaced={changed} copied_runs={} copied_words={} built_words={} selected_words={} logical_bytes={}",
                trace.origin,
                trace.capture,
                super::super::super::startup::hex(trace.source),
                self.changed_mask,
                self.launch_changed,
                self.rebuilt,
                self.copied_runs,
                self.copied_words,
                self.built_words,
                data.words().len(),
                data.len(),
            ),
        );
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct CapturedBanks {
    banks: Option<Arc<Banks>>,
    driver: Option<[u32; 6]>,
    slot0_data_epoch: u64,
    runs: Vec<Option<TableProof>>,
    guest_uniforms: Option<TableProof>,
}

impl CapturedBanks {
    pub fn slot0_data_epoch(&self) -> u64 {
        self.slot0_data_epoch
    }

    pub fn capture(
        &mut self,
        program: &Program,
        input: &dyn BindingRead,
        launch: Launch,
        trace: Option<CaptureTrace>,
    ) -> Result<(Arc<Banks>, u32, SparseWrites), BootFault> {
        let result = self.update(program, input, launch, trace);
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
        trace: Option<CaptureTrace>,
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
                Operation::Guest(i) => {
                    let bank = Bank::Guest(input.uniform(*i)?);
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
                    let mut probe = trace.map(|_| BankTrace::default());
                    let (bank, data_changed) = bytes.capture(
                        input,
                        current,
                        old,
                        words,
                        *slot != 0 || self.driver == driver,
                        &mut sparse,
                        probe.as_mut(),
                    )?;
                    if *slot == 0 && data_changed {
                        self.slot0_data_epoch = self.slot0_data_epoch.wrapping_add(1).max(1);
                    }
                    let bank = bank.map(Bank::Bytes);
                    let new = bank
                        .as_ref()
                        .is_some_and(|bank| old.is_none_or(|old| !old.same_value(bank)));
                    if let Some((trace, probe)) = trace.zip(probe) {
                        let selected = if new { bank.as_ref() } else { old };
                        probe.report(trace, *slot, bytes.runs.len(), selected, new);
                    }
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
        mut trace: Option<&mut BankTrace>,
    ) -> Result<(Option<Payload>, bool), BootFault> {
        let sparse = self.sparse && input.sparse_tables();
        let prior = match previous {
            Some(Bank::Bytes(Payload::Sparse(prior))) if sparse => Some(prior.words()),
            _ => None,
        };
        let allocate = || {
            if sparse {
                Output::Sparse(Vec::with_capacity(prior.map_or(64, |p| p.len().max(32))))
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
            let same = sources.qualify(proof, |visit| {
                input.deferred_words(run.input, run.count, visit)
            });
            if !same {
                changed |= 1 << i;
                if out.is_none() {
                    let mut rebuilt = allocate();
                    for unchanged in &self.runs[..i] {
                        if let Some(prior) = prior {
                            unchanged.copy_sparse(&mut rebuilt, prior, &mut trace);
                        } else {
                            // Overlapping dense destinations must replay the
                            // prefix; each run cannot borrow its own words.
                            unchanged.write(
                                &mut rebuilt,
                                input,
                                &unchanged.sources(input, sparse),
                            )?;
                        }
                    }
                    out = Some(rebuilt);
                }
            }
            if let Some(out) = &mut out {
                if same && let Some(prior) = prior {
                    run.copy_sparse(out, prior, &mut trace);
                } else {
                    run.write(out, input, &sources)?;
                }
            }
        }
        if let Some(trace) = &mut trace {
            trace.changed_mask = changed;
            trace.launch_changed = !same_launch;
        }
        let data_changed = previous.is_none() || changed != 0;
        let Some(mut out) = out else {
            return Ok((None, false));
        };
        if self.driver_literal {
            out.word(0x610, 2047f32.to_bits());
        }
        for (&at, value) in self.launch.iter().zip(launch) {
            out.word(at, value);
        }
        if let Output::Sparse(words) = &out {
            if let Some(trace) = &mut trace {
                trace.rebuilt = true;
                trace.built_words = words.len();
            }
            stats.banks += 1;
            stats.dense_bytes += self.len as u64;
            stats.words += words.len() as u64;
        }
        Ok((Some(out.finish(self.len)?), data_changed))
    }
}

impl Run {
    fn copy_sparse(
        &self,
        out: &mut Output,
        prior: &[(u16, u32)],
        trace: &mut Option<&mut BankTrace>,
    ) {
        let Output::Sparse(words) = out else {
            unreachable!()
        };
        // The compiled sparse layout proves run and literal/launch disjointness.
        let end = self.at + usize::from(self.count) * usize::from(self.stride);
        let first = prior.partition_point(|&(at, _)| usize::from(at) < self.at);
        let rest = &prior[first..];
        let borrowed = &rest[..rest.partition_point(|&(at, _)| usize::from(at) < end)];
        words.extend_from_slice(borrowed);
        if let Some(trace) = trace {
            trace.copied_runs += 1;
            trace.copied_words += borrowed.len();
        }
    }

    fn sources<'a>(&self, input: &'a dyn BindingRead, sparse: bool) -> TableSources<'a> {
        input.table_sources(self.input, u128::MAX >> (128 - self.count), sparse)
    }
}
