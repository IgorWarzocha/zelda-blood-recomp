//! Immutable CPU layouts retained with the queue bindings that define them.
use super::banks::ImageBanks;
use super::{Error, Executor, Range, Runtime, bytes, n, storage_fault};
use std::{cell::RefCell, sync::Arc};

#[derive(Clone, Copy, Eq, PartialEq)]
enum DriverKey {
    Compute(n::DriverLayout),
    Graphics([u32; 6]),
}

impl DriverKey {
    fn current(executor: &Executor, info: n::ProgramInfo) -> Self {
        if info.stage == n::Stage::Compute {
            Self::Compute(info.driver)
        } else {
            Self::Graphics(
                executor
                    .graphics
                    .native_driver_words(info.stage.nvn_index()),
            )
        }
    }
}

#[derive(Clone)]
struct DriverBytes {
    key: DriverKey,
    base: Arc<[u8]>,
    dispatch: Option<([u32; 3], Arc<[u8]>)>,
}

#[derive(Clone, Default)]
struct StageBytes {
    driver: Option<DriverBytes>,
    textures: Option<Arc<[u8]>>,
    roots: Option<Arc<[u8]>>,
    fault: storage_fault::NativeBoundCache,
}

#[derive(Default)]
struct Counts {
    calls: u64,
    reused: u64,
    builds: [u64; 3],
    dispatch_copies: u64,
    bytes_created: u64,
    equal_rebinds: [u64; 3],
    fault_calls: u64,
    fault_reused: u64,
    fault_records_reused: u64,
    fault_catalog_unavailable: u64,
}

struct State {
    stages: [StageBytes; n::STAGE_COUNT],
    counts: Counts,
    report: bool,
}

impl State {
    fn observe(&mut self, reused: bool) {
        if !self.report {
            return;
        }
        self.counts.calls += 1;
        self.counts.reused += u64::from(reused);
        let counts = &self.counts;
        if counts.calls >= 1024 && counts.calls.is_power_of_two() {
            eprintln!(
                "nvn: retained native CPU banks calls={} reused={} c0_built={} c2_built={} c17_built={} dispatch_copies={} bytes_created={} equal_buffer_kept={} equal_root_kept={} equal_handle_kept={}; queue-owned immutable CPU bytes, exact equal-value rebinds preserve owners; guest admission and GPU roots remain fresh",
                counts.calls,
                counts.reused,
                counts.builds[0],
                counts.builds[1],
                counts.builds[2],
                counts.dispatch_copies,
                counts.bytes_created,
                counts.equal_rebinds[0],
                counts.equal_rebinds[1],
                counts.equal_rebinds[2],
            );
        }
    }
}

pub(in crate::native::replay) struct BankBytes {
    state: RefCell<Box<State>>,
    revision: u64,
}

impl Default for BankBytes {
    fn default() -> Self {
        Self {
            revision: 0,
            state: RefCell::new(Box::new(State {
                stages: std::array::from_fn(|_| StageBytes::default()),
                counts: Counts::default(),
                report: true,
            })),
        }
    }
}

impl Clone for BankBytes {
    fn clone(&self) -> Self {
        // A lookahead shadow shares immutable payloads, never invalidation state.
        Self {
            revision: self.revision,
            state: RefCell::new(Box::new(State {
                stages: self.state.borrow().stages.clone(),
                counts: Counts::default(),
                report: false,
            })),
        }
    }
}

impl BankBytes {
    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn image_inputs_match(
        &self,
        executor: &Executor,
        info: n::ProgramInfo,
        pinned: &ImageBanks,
        original: &ImageBanks,
    ) -> bool {
        if original.driver.is_none() && original.textures.is_none() && original.roots.is_none() {
            return true;
        }
        let state = self.state.borrow();
        let current = &state.stages[info.stage.nvn_index()];
        let same = |old: &Option<Arc<[u8]>>, current: Option<&Arc<[u8]>>| {
            old.as_ref()
                .is_none_or(|old| current.is_some_and(|current| Arc::ptr_eq(old, current)))
        };
        let driver_matches = original.driver.as_ref().is_none_or(|old| {
            let driver = pinned.driver.as_ref().or_else(|| {
                current
                    .driver
                    .as_ref()
                    .filter(|driver| driver.key == DriverKey::current(executor, info))
                    .map(|driver| &driver.base)
            });
            driver.is_some_and(|driver| Arc::ptr_eq(old, driver))
        });
        driver_matches
            && same(
                &original.textures,
                pinned.textures.as_ref().or(current.textures.as_ref()),
            )
            && same(
                &original.roots,
                pinned.roots.as_ref().or(current.roots.as_ref()),
            )
    }

    pub(in crate::native::replay) fn fault_geometry(
        &self,
        runtime: &Runtime,
        mappings: &mut storage_fault::NativeMappings,
        info: n::ProgramInfo,
        uniforms: &[Range],
        storage: &[Range],
    ) -> Arc<storage_fault::NativeBoundGeometry> {
        let mut state = self.state.borrow_mut();
        let (geometry, reused, unavailable) = state.stages[info.stage.nvn_index()].fault.select(
            runtime,
            mappings,
            info.driver,
            uniforms,
            storage,
        );
        if state.report {
            state.counts.fault_calls += 1;
            state.counts.fault_reused += u64::from(reused);
            state.counts.fault_records_reused += if reused { geometry.len() as u64 } else { 0 };
            state.counts.fault_catalog_unavailable += u64::from(unavailable);
            if state.counts.fault_calls >= 1024 && state.counts.fault_calls.is_power_of_two() {
                let retained: usize = state
                    .stages
                    .iter()
                    .map(|stage| stage.fault.retained())
                    .sum();
                let counts = &state.counts;
                eprintln!(
                    "nvn: retained native bound geometry calls={} reused={} records_reused={} retained_records={} catalog_unavailable={}; exact queue bindings/driver layout and live catalogue generation, provenance and verdicts remain fresh",
                    counts.fault_calls,
                    counts.fault_reused,
                    counts.fault_records_reused,
                    retained,
                    counts.fault_catalog_unavailable,
                );
            }
        }
        geometry
    }

    // Setters compare only the affected packed binding values. An equal
    // rebind changes no bank byte; it grants no queued source or resource proof.
    pub(in crate::native::replay) fn buffers_changed(&mut self, stage: usize, changed: bool) {
        self.revision += u64::from(changed);
        let state = self.state.get_mut();
        if !changed {
            state.counts.equal_rebinds[0] += u64::from(state.stages[stage].driver.is_some());
            return;
        }
        state.stages[stage].driver = None;
        state.stages[stage].fault = Default::default();
    }

    pub(in crate::native::replay) fn roots_changed(
        &mut self,
        stage: usize,
        table: usize,
        changed: bool,
    ) {
        self.revision += u64::from(changed);
        let state = self.state.get_mut();
        let bytes = &mut state.stages[stage];
        let compute = stage == n::Stage::Compute.nvn_index();
        if !changed {
            state.counts.equal_rebinds[1] += u64::from(
                (compute && bytes.driver.is_some()) || (table == 0 && bytes.roots.is_some()),
            );
            return;
        }
        if compute {
            bytes.driver = None;
        }
        if table == 0 {
            bytes.roots = None;
        }
    }

    pub(in crate::native::replay) fn handles_changed(
        &mut self,
        stage: usize,
        sampler: bool,
        changed: bool,
    ) {
        self.revision += u64::from(changed);
        let state = self.state.get_mut();
        let bytes = &mut state.stages[stage];
        let compute = stage == n::Stage::Compute.nvn_index();
        if !changed {
            state.counts.equal_rebinds[2] += u64::from(if compute {
                !sampler && bytes.driver.is_some()
            } else {
                bytes.textures.is_some()
            });
            return;
        }
        if compute {
            if !sampler {
                bytes.driver = None;
            }
        } else {
            bytes.textures = None;
        }
    }

    pub(super) fn driver(
        &self,
        executor: &Executor,
        info: n::ProgramInfo,
        groups: Option<[u32; 3]>,
    ) -> Result<Arc<[u8]>, Error> {
        let stage = info.stage.nvn_index();
        let key = DriverKey::current(executor, info);
        let mut state = self.state.borrow_mut();
        let mut reused = true;
        if state.stages[stage]
            .driver
            .as_ref()
            .is_none_or(|driver| driver.key != key)
        {
            // Preserve the original validation and packing order on every miss.
            let base: Arc<[u8]> = executor.native_driver(info)?.into();
            state.counts.builds[0] += 1;
            state.counts.bytes_created += base.len() as u64;
            state.stages[stage].driver = Some(DriverBytes {
                key,
                base,
                dispatch: None,
            });
            reused = false;
        }
        let driver = state.stages[stage].driver.as_mut().unwrap();
        let data = if let Some(groups) = groups {
            // Base validation precedes this error, as in the original Banks path.
            if info.stage != n::Stage::Compute {
                return Err(Error::Argument);
            }
            if driver
                .dispatch
                .as_ref()
                .is_none_or(|(prior, _)| *prior != groups)
            {
                let mut data = driver.base.to_vec();
                for (index, group) in groups.into_iter().enumerate() {
                    let at = 4 + index * 4;
                    data[at..at + 4].copy_from_slice(&group.to_le_bytes());
                }
                driver.dispatch = Some((groups, data.into()));
                reused = false;
                let data = driver.dispatch.as_ref().unwrap().1.clone();
                state.counts.dispatch_copies += 1;
                state.counts.bytes_created += data.len() as u64;
                data
            } else {
                driver.dispatch.as_ref().unwrap().1.clone()
            }
        } else {
            driver.base.clone()
        };
        state.observe(reused);
        Ok(data)
    }

    pub(super) fn textures(&self, executor: &Executor, stage: usize) -> Arc<[u8]> {
        let mut state = self.state.borrow_mut();
        let reused = state.stages[stage].textures.is_some();
        if !reused {
            let data: Arc<[u8]> = executor.native_texture_bank(stage).into();
            state.counts.builds[1] += 1;
            state.counts.bytes_created += data.len() as u64;
            state.stages[stage].textures = Some(data);
        }
        let data = state.stages[stage].textures.as_ref().unwrap().clone();
        state.observe(reused);
        data
    }

    pub(super) fn roots(&self, executor: &Executor, stage: usize) -> Arc<[u8]> {
        let mut state = self.state.borrow_mut();
        let reused = state.stages[stage].roots.is_some();
        if !reused {
            let data: Arc<[u8]> = bytes(executor.roots[stage][0]).into();
            state.counts.builds[2] += 1;
            state.counts.bytes_created += data.len() as u64;
            state.stages[stage].roots = Some(data);
        }
        let data = state.stages[stage].roots.as_ref().unwrap().clone();
        state.observe(reused);
        data
    }
}
