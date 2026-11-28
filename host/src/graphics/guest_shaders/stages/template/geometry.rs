//! Reuse pure queued geometry before materialization. Pointer table contents
//! and native mapping authority are separate, fresh ordered admissions.
use super::*;
use crate::graphics::guest_shaders::{
    banks::{
        BufferOwners, BufferProof,
        program::{CaptureTrace, CapturedBanks, SparseWrites},
    },
    roots::AccessBounds,
};

#[derive(Default)]
pub(super) struct Inputs {
    program: Weak<program::Program>,
    proof: Option<BufferProof>,
    bounds: Option<Arc<AccessBounds>>,
    captured: CapturedBanks,
    words: Option<program::SelectorWords>,
    geometry_banks: Option<Arc<Banks>>,
    geometry_slot0_epoch: u64,
    geometry: Option<(Launch, Arc<Geometry>)>,
    windows: Option<Arc<[Window]>>,
}

pub(super) struct Geometry {
    pub windows: Arc<[Window]>,
    pub tables: roots::indexed::Tables,
    pub hints: Arc<[Option<u64>]>,
    bank_independent: bool,
}

pub(super) struct Capture {
    pub banks: Arc<Banks>,
    pub words: Arc<[Option<u32>]>,
    pub sparse: SparseWrites,
    pub geometry: Arc<Geometry>,
    pub bound_loan: bool,
    pub geometry_loan: bool,
}

impl Inputs {
    /// The retained access bounds and weak binding-owner proof describe
    /// geometry only. Publication pressure cannot invalidate either.
    pub fn retire_snapshots(&mut self) -> impl Sized + use<> {
        let geometry = if self
            .geometry
            .as_ref()
            .is_some_and(|(_, geometry)| geometry.bank_independent)
        {
            None
        } else {
            self.geometry.take()
        };
        (
            std::mem::take(&mut self.captured),
            self.words.take(),
            self.geometry_banks.take(),
            geometry,
            self.windows.take(),
        )
    }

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
        let (banks, changed, sparse) = self.captured.capture(
            &program.banks,
            input,
            launch,
            CaptureTrace::sample(source, origin),
        )?;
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
        let mut same_bounds = bound_loan;
        if !bound_loan {
            if mask == 0 {
                same_bounds = self.bounds.is_some();
                if !same_bounds {
                    self.bounds = Some(AccessBounds::empty());
                }
            } else {
                let bounds = program.windows.capture_bounds(input)?;
                same_bounds = self
                    .bounds
                    .as_ref()
                    .is_some_and(|prior| prior.same(&bounds));
                if !same_bounds {
                    self.bounds = Some(Arc::new(bounds));
                }
            }
            self.proof = Some(owners.retain());
        }
        let slot0_epoch = self.captured.slot0_data_epoch();
        let slot0_unchanged = !program.geometry_uses_graphics_launch
            && slot0_epoch != 0
            && slot0_epoch == self.geometry_slot0_epoch;
        let same_banks = program.geometry_ignores_banks()
            || self.geometry_banks.as_ref().is_some_and(|prior| {
                Arc::ptr_eq(prior, &banks)
                    || program.same_geometry_banks(prior, &banks, slot0_unchanged)
            });
        let prior = self.geometry.as_ref();
        let same_launch = prior.is_some_and(|(old, _)| {
            *old == launch
                || (!program.geometry_uses_graphics_launch
                    && matches!((old, launch), (Launch::Graphics(_), Launch::Graphics(_))))
        });
        let geometry_loan = same_bounds && same_banks && same_launch;
        let geometry = if geometry_loan {
            prior.unwrap().1.clone()
        } else {
            let hints = program.hints(source, &banks, launch);
            let hints = match prior {
                Some((_, geometry)) if geometry.hints.as_ref() == hints => geometry.hints.clone(),
                _ => hints.into(),
            };
            let windows = program.windows.capture(
                &program.analysis,
                self.bounds.as_deref().unwrap(),
                &banks,
                source,
                launch,
                &program.scalar,
            );
            let tables =
                program
                    .tables
                    .capture(&program.analysis, &banks, source, launch, &program.scalar);
            Arc::new(Geometry {
                windows,
                tables,
                hints,
                bank_independent: program.geometry_ignores_banks(),
            })
        };
        self.geometry_banks = Some(banks.clone());
        self.geometry_slot0_epoch = slot0_epoch;
        self.geometry = Some((launch, geometry.clone()));
        Ok(Capture {
            banks,
            words,
            sparse,
            geometry,
            bound_loan,
            geometry_loan,
        })
    }

    pub fn operands(
        &mut self,
        banks: Arc<Banks>,
        geometry: &Geometry,
        extra: Vec<Window>,
    ) -> resident::Operands {
        let base = &geometry.windows;
        let windows = match &self.windows {
            Some(old) if extra.is_empty() && Arc::ptr_eq(old, base) => old.clone(),
            Some(old)
                if old.len() == base.len() + extra.len()
                    && &old[..base.len()] == base.as_ref()
                    && old[base.len()..] == extra =>
            {
                old.clone()
            }
            _ if extra.is_empty() => base.clone(),
            _ => {
                let mut windows = Vec::with_capacity(base.len() + extra.len());
                windows.extend_from_slice(base);
                windows.extend(extra);
                windows.into()
            }
        };
        self.windows = Some(windows.clone());
        resident::Operands {
            banks,
            windows,
            hints: geometry.hints.clone(),
        }
    }
}
