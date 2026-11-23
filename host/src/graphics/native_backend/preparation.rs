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
}

impl Preparation {
    pub(in crate::graphics) fn new(owner: SharedDevice, native: nvn::Preparation) -> Self {
        Self {
            native,
            owner,
            mappings: Cell::new(0),
            cold_images: Cell::new(0),
        }
    }

    pub(in crate::graphics) fn factory(&self) -> impl Fn() -> Self + Send + Sync + use<> {
        let owner = self.owner.clone();
        let native = self.native.clone();
        move || Self::new(owner.clone(), native.clone())
    }

    pub(in crate::graphics) fn fork(&self) -> Self {
        Self::new(self.owner.clone(), self.native.clone())
    }

    pub(in crate::graphics) fn include_counters(&self, (mappings, images): (usize, usize)) {
        self.mappings.set(self.mappings.get() + mappings);
        self.cold_images.set(self.cold_images.get() + images);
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

    pub(in crate::graphics) fn counters(&self) -> (usize, usize) {
        (self.mappings.get(), self.cold_images.get())
    }

    pub fn binding(&self, at: u64, bytes: u64) -> Result<nvn::PhysicalSlice, nvn::Error> {
        self.mapped(|device| device.binding(at, bytes))
    }

    pub fn binding_tail(&self, at: u64) -> Result<nvn::PhysicalSlice, nvn::Error> {
        self.mapped(|device| device.binding_tail(at))
    }

    pub fn binding_parts(
        &self,
        at: u64,
        bytes: u64,
        holes: &mut Vec<nvn::MapVacancy>,
    ) -> Result<Vec<(u64, nvn::PhysicalSlice)>, nvn::Error> {
        self.mapped(|device| device.binding_parts(at, bytes, holes))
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

    pub fn barrier_program(&self) -> Result<nvn::Program, nvn::Error> {
        self.native.barrier_program()
    }
}

impl Deref for Preparation {
    type Target = nvn::Preparation;
    fn deref(&self) -> &Self::Target {
        &self.native
    }
}
