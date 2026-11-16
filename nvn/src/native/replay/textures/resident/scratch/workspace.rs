//! Retile consumers finish before the same queue overwrites this workspace.
use super::*;

// Leave room for old capacities and an admitted command's transient conversion.
// A larger image retains the ordinary completion-owned scratch route.
const RETAINED_BUDGET: u64 = BUDGET / 2;

#[derive(Clone, Copy)]
struct Buffer {
    id: u64,
    capacity: u64,
    allocation_bytes: u64,
}

#[derive(Default)]
pub(super) struct Workspace {
    buffers: [Option<Buffer>; 2],
    uses: u64,
    reuses: u64,
    allocations: u64,
    transient_uses: u64,
}

impl Workspace {
    pub(super) fn bytes(&self) -> u64 {
        self.buffers
            .iter()
            .flatten()
            .map(|b| b.allocation_bytes)
            .sum()
    }
}

pub(in crate::native::replay::textures) struct Prepared {
    pub(in crate::native::replay::textures) linear: u64,
    pub(in crate::native::replay::textures) tiled: Option<u64>,
    retiring: Vec<Buffer>,
}

impl Executor {
    pub(in crate::native::replay::textures) fn tiled_image_workspace(
        &mut self,
        linear: u64,
        tiled: u64,
    ) -> Result<Prepared, Error> {
        self.image_conversion_workspace(linear, Some(tiled))
    }

    pub(in crate::native::replay::textures) fn linear_image_workspace(
        &mut self,
        linear: u64,
    ) -> Result<Prepared, Error> {
        self.image_conversion_workspace(linear, None)
    }

    fn image_conversion_workspace(
        &mut self,
        linear: u64,
        tiled: Option<u64>,
    ) -> Result<Prepared, Error> {
        let capacity = |size: u64| {
            size.max(256)
                .checked_next_power_of_two()
                .ok_or(Error::Argument)
        };
        let requested = [Some(capacity(linear)?), tiled.map(capacity).transpose()?];
        let old = self.bridge_scratch.workspace.buffers;
        // An unused retained tiled slot is still a real physical allocation.
        // A direct conversion cannot hide that capacity from bridge admission.
        let capacities: [u64; 2] = std::array::from_fn(|i| {
            old[i]
                .map_or(0, |b| b.capacity)
                .max(requested[i].unwrap_or(0))
        });
        let retained = capacities[0]
            .checked_add(capacities[1])
            .ok_or(Error::Argument)?
            <= RETAINED_BUDGET;
        let mut selected = if retained { old } else { [None, None] };
        let mut created = Vec::new();
        for i in 0..2 {
            let Some(requested) = requested[i] else {
                continue;
            };
            if selected[i].is_some_and(|b| b.capacity >= requested) {
                continue;
            }
            let result = (|| {
                let id = self.id()?;
                self.gpu
                    .create_buffer(id, requested)
                    .map_err(Error::Renderer)?;
                let allocation_bytes = match self.gpu.buffer_allocation_bytes(id) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        let _ = self.gpu.destroy_buffer(id);
                        return Err(Error::Renderer(error));
                    }
                };
                Ok(Buffer {
                    id,
                    capacity: requested,
                    allocation_bytes,
                })
            })();
            match result {
                Ok(buffer) => {
                    created.push(buffer);
                    selected[i] = Some(buffer);
                }
                Err(error) => {
                    for buffer in created {
                        let _ = self.gpu.destroy_buffer(buffer.id);
                    }
                    return Err(error);
                }
            }
        }
        let retained = retained
            && selected
                .iter()
                .flatten()
                .fold(0u64, |bytes, b| bytes.saturating_add(b.allocation_bytes))
                <= RETAINED_BUDGET;
        let retiring = if retained {
            self.bridge_scratch.workspace.buffers = selected;
            old.into_iter()
                .enumerate()
                .filter_map(|(i, old)| {
                    old.filter(|old| selected[i].is_none_or(|selected| old.id != selected.id))
                })
                .collect()
        } else {
            // Existing retained slots remain live even when a new pair's real
            // memory requirements exceed the cache limit. Retire only new IDs.
            created.clone()
        };
        let workspace = &mut self.bridge_scratch.workspace;
        workspace.uses += 1;
        workspace.reuses += u64::from(created.is_empty());
        workspace.allocations += created.len() as u64;
        workspace.transient_uses += u64::from(!retained);
        if workspace.uses.is_power_of_two() {
            eprintln!(
                "nvn: retained retile workspace uses={} reused={} buffer_allocations={} oversized_transients={} live_bytes={} retained_budget={RETAINED_BUDGET}; queue-ordered conversion and immediate copy-out, capacity remains charged to bridge admission",
                workspace.uses,
                workspace.reuses,
                workspace.allocations,
                workspace.transient_uses,
                workspace.bytes(),
            );
        }
        Ok(Prepared {
            linear: selected[0].ok_or(Error::Argument)?.id,
            tiled: tiled.map(|_| selected[1].unwrap().id),
            retiring,
        })
    }

    pub(in crate::native::replay::textures) fn finish_tiled_image_workspace(
        &mut self,
        prepared: Prepared,
    ) -> Result<(), Error> {
        let bytes = prepared.retiring.iter().map(|b| b.allocation_bytes).sum();
        let mut result = Ok(());
        for buffer in prepared.retiring {
            if let Err(error) = self.gpu.destroy_buffer(buffer.id) {
                result = Err(Error::Renderer(error));
            }
        }
        result?;
        if bytes != 0 {
            // This conversion/copy-out follows every old workspace use. Actual
            // completion conservatively bounds replaced/transient retirement.
            let recorded = self.gpu.recorded().ok_or(Error::Argument)?;
            let lease = self.bridge_scratch.retain(recorded, bytes);
            self.gpu.retain_until_complete(lease);
        }
        Ok(())
    }
}
