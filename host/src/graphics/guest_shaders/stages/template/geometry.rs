//! Reuse captured constant banks, selector words, and declared buffer owners.
use super::*;
use crate::graphics::guest_shaders::{
    banks::{
        BufferOwners, BufferProof,
        program::{CapturedBanks, SparseWrites},
    },
    roots::{WindowBuf, empty_windows},
};

#[derive(Default)]
pub(super) struct Inputs {
    program: Weak<program::Program>,
    proof: Option<BufferProof>,
    bounds: Option<Arc<[Window]>>,
    captured: CapturedBanks,
    words: Option<program::SelectorWords>,
}

pub(super) struct Capture {
    pub banks: Arc<Banks>,
    pub words: Arc<[Option<u32>]>,
    pub sparse: SparseWrites,
    pub windows: Arc<[Window]>,
    pub bound_loan: bool,
}

impl Inputs {
    pub fn values(
        &mut self,
        source: &n::Source,
        program: &Arc<program::Program>,
        input: &dyn BindingRead,
        launch: Launch,
        origin: &'static str,
    ) -> Result<(Arc<Banks>, Arc<[Option<u32>]>, SparseWrites), BootFault> {
        if self.program.as_ptr() != Arc::as_ptr(program) {
            *self = Self {
                program: Arc::downgrade(program),
                ..Default::default()
            };
        }
        let _ = origin;
        let (banks, changed, sparse) = self.captured.capture(&program.banks, input, launch)?;
        let words = match &mut self.words {
            Some(previous)
                if program.same_handle_inputs(source, changed, previous, &banks, launch) =>
            {
                previous.launch = launch;
                if !Arc::ptr_eq(&previous.banks, &banks) {
                    previous.banks = banks.clone();
                }
                previous.words.clone()
            }
            _ => {
                let selected = program.handles(source, banks.clone(), launch);
                let words = selected.words.clone();
                self.words = Some(selected);
                words
            }
        };
        Ok((banks, words, sparse))
    }

    pub fn capture(
        &mut self,
        source: &n::Source,
        program: &Arc<program::Program>,
        input: &dyn BindingRead,
        launch: Launch,
    ) -> Result<Capture, BootFault> {
        let (banks, words, sparse) = self.values(source, program, input, launch, "ordered")?;
        let mask = program.windows.owner_mask();
        let owners = BufferOwners::new(input, mask);
        let bound_loan = self
            .proof
            .as_ref()
            .is_some_and(|proof| owners.matches(proof));
        if !bound_loan {
            if mask == 0 {
                if self.bounds.is_none() {
                    self.bounds = Some(empty_windows());
                }
            } else {
                let mut windows = WindowBuf::new();
                program.windows.capture_windows(&owners, &mut windows);
                if !self
                    .bounds
                    .as_deref()
                    .is_some_and(|prior| prior == windows.as_slice())
                {
                    self.bounds = Some(Arc::from(windows.as_slice()));
                }
            }
            self.proof = Some(owners.retain());
        }
        let windows = self.bounds.clone().unwrap();
        Ok(Capture {
            banks,
            words,
            sparse,
            windows,
            bound_loan,
        })
    }
}
