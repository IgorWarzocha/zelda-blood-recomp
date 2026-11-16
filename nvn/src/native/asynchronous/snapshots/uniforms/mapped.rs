//! Call-local mapping geometry; every source and ownership observation stays fresh.
use super::*;
use crate::native::virtual_pool::Span;

pub(in crate::native) struct InputGeometry {
    address: u64,
    size: u64,
    generation: u64,
    spans: Vec<Span>,
}

impl InputGeometry {
    pub(in crate::native) fn spans(&self) -> &[Span] {
        &self.spans
    }
}

impl Runtime {
    pub(in crate::native) fn input_geometry(
        &self,
        address: u64,
        size: u64,
    ) -> Result<InputGeometry, Error> {
        let catalog = self.pool_catalog()?;
        let spans = catalog
            .spans(address, size)
            .map_err(|error| error.context(format!("resolve GPU range {address:#x}+{size:#x}")))?;
        Ok(InputGeometry {
            address,
            size,
            generation: catalog.mapping_generation(),
            spans,
        })
    }

    pub(in crate::native) fn captured_input_parts_mapped(
        &self,
        geometry: &InputGeometry,
    ) -> Result<Vec<CapturedInputPart>, Error> {
        // A remap retains ordinary fresh resolution and its typed failures.
        // No catalogue guard crosses the following visibility observation.
        if self.pool_catalog()?.mapping_generation() != geometry.generation {
            return self.captured_input_parts(geometry.address, geometry.size);
        }
        self.captured_input_parts_in_spans(&geometry.spans)
            .map(|value| value.0)
    }
}
