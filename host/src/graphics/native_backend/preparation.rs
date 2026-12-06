//! Detached native preparation owns no queue or broad device guard.
//! Guest addresses are admitted briefly under the original shared mapping owner;
//! every returned slice retains its full origin and holes retain vacancies.
use super::*;
use std::{cell::Cell, ops::Deref};

pub(in crate::graphics) struct Preparation {
    native: nvn::Preparation,
    owner: SharedDevice,
    mappings: Cell<usize>,
    cold_images: Cell<usize>,
    coverage: Cell<[usize; 3]>,
    windows: Cell<[usize; 8]>,
}

#[derive(Clone, Copy)]
pub(in crate::graphics) struct Counts {
    pub mappings: usize,
    pub cold_images: usize,
    pub coverage: [usize; 3],
    pub windows: [usize; 8],
}

impl Preparation {
    /// Use the original recorder result for immutable gate input geometry.
    /// Do not extend a reservation read lease through a deferred job or
    /// queue behind a real metadata writer.
    pub(in crate::graphics) fn finish_conditional(
        &self,
        recording: nvn::Recording,
        workers: &nvn::RecordingPool,
        resources: &crate::graphics::guest_memory::ReadResources,
    ) -> Result<(nvn::Program, crate::graphics::guest_memory::IssuePlan), nvn::Error> {
        let owner = std::sync::Arc::downgrade(&self.owner);
        let projection = resources.issue_plan();
        let plan = crate::graphics::guest_memory::IssuePlan::default();
        let output = plan.clone();
        let program = self.native.finish_retained_projecting(
            recording,
            workers,
            Some(Box::new(move |program| {
                let Some(owner) = owner.upgrade() else { return };
                let Ok(Some(_metadata)) = owner.metadata.try_read() else {
                    return;
                };
                projection.finish(output, program);
            })),
        )?;
        Ok((program, plan))
    }

    /// Seal and project an unconditional chunk inline on the calling worker,
    /// pre-encoding eligible chunks directly into `Product::Ready`.
    pub(in crate::graphics) fn finish_chunk_inline(
        &self,
        recording: nvn::Recording,
        resources: &crate::graphics::guest_memory::ReadResources,
        retain: bool,
    ) -> Result<nvn::Program, nvn::Error> {
        let owner = std::sync::Arc::downgrade(&self.owner);
        let projection = resources.issue_plan();
        self.native.finish_chunk_inline(
            recording,
            retain,
            Some(Box::new(move |program| {
                let Some(owner) = owner.upgrade() else { return };
                let Ok(Some(_metadata)) = owner.metadata.try_read() else {
                    return;
                };
                projection.finish_retained(program);
            })),
        )
    }

    /// Publish an immutable structural input plan alongside the worker-sealed
    /// ordinary source result so queue issue skips synchronous `Plan::build`.
    /// Routed inline on the calling worker (`retain = true` so reusable lists
    /// keep self-contained tail outputs).
    pub(in crate::graphics) fn finish_retained_planned(
        &self,
        recording: nvn::Recording,
        _workers: &nvn::RecordingPool,
        resources: &crate::graphics::guest_memory::ReadResources,
    ) -> Result<nvn::Program, nvn::Error> {
        self.finish_chunk_inline(recording, resources, true)
    }

    pub(in crate::graphics) fn new(owner: SharedDevice, native: nvn::Preparation) -> Self {
        Self {
            native,
            owner,
            mappings: Cell::new(0),
            cold_images: Cell::new(0),
            coverage: Cell::new([0; 3]),
            windows: Cell::new([0; 8]),
        }
    }

    pub(in crate::graphics) fn fork(&self) -> Self {
        Self::new(self.owner.clone(), self.native.clone())
    }

    pub(in crate::graphics) fn include_counters(&self, counts: Counts) {
        self.mappings.set(self.mappings.get() + counts.mappings);
        self.cold_images
            .set(self.cold_images.get() + counts.cold_images);
        let mut coverage = self.coverage.get();
        for (out, value) in coverage.iter_mut().zip(counts.coverage) {
            *out += value;
        }
        self.coverage.set(coverage);
        self.window_work(counts.windows);
    }

    pub(in crate::graphics) fn window_work(&self, work: [usize; 8]) {
        let mut windows = self.windows.get();
        for (out, value) in windows.iter_mut().zip(work) {
            *out += value;
        }
        self.windows.set(windows);
    }

    fn mapped<T>(
        &self,
        admit: impl FnOnce(&nvn::Preparation) -> Result<T, nvn::Error>,
    ) -> Result<T, nvn::Error> {
        self.mappings.set(self.mappings.get() + 1);
        admit(&self.native)
    }

    pub(in crate::graphics) fn cold_image<T>(
        &self,
        role: &'static str,
        create: impl FnOnce(&mut nvn::Device) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        self.cold_images.set(self.cold_images.get() + 1);
        let _span = platform::frame_trace::Span::begin(
            "nvn_prepare_cold_image",
            format_args!("role={role}"),
        );
        let mut guest = lock_preparation_device(&self.owner, role)?;
        create(&mut guest.device)
    }

    pub(in crate::graphics) fn counters(&self) -> Counts {
        Counts {
            mappings: self.mappings.get(),
            cold_images: self.cold_images.get(),
            coverage: self.coverage.get(),
            windows: self.windows.get(),
        }
    }

    pub fn binding(&self, at: u64, bytes: u64) -> Result<nvn::PhysicalSlice, nvn::Error> {
        self.mapped(|device| device.binding(at, bytes))
    }

    pub fn binding_tail(&self, at: u64) -> Result<nvn::PhysicalSlice, nvn::Error> {
        self.mapped(|device| device.binding_tail(at))
    }

    pub fn binding_coverage(
        &self,
        at: u64,
        bytes: u64,
        holes: &mut Vec<nvn::MapVacancy>,
    ) -> Result<nvn::BindingCoverage, nvn::Error> {
        let before = holes.len();
        let result = self.mapped(|device| device.binding_coverage(at, bytes, holes))?;
        let mut coverage = self.coverage.get();
        coverage[usize::from(matches!(&result, nvn::BindingCoverage::Sparse(_)))] += 1;
        coverage[2] += holes.len() - before;
        self.coverage.set(coverage);
        Ok(result)
    }

    pub fn null_check(
        &self,
        at: u64,
        element: nvn::PhysicalSlice,
    ) -> Result<nvn::NullCheck, nvn::Error> {
        self.native
            .null_check_physical(self.binding(at, 32)?, element)
    }

    pub fn barrier_program_scoped(
        &self,
        barrier: nvn::Barrier,
    ) -> Result<nvn::Program, nvn::Error> {
        self.native.barrier_program_scoped(barrier)
    }
}

impl Deref for Preparation {
    type Target = nvn::Preparation;
    fn deref(&self) -> &Self::Target {
        &self.native
    }
}
