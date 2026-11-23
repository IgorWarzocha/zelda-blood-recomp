//! The original stage's affine windows and hint binding stay paired when an
//! ordered draw substitutes one complete read-only storage range.
use super::*;
use std::sync::Mutex;

pub(super) struct Stage {
    slot: usize,
    root: u64,
    state: n::RootState,
    spans: Arc<[n::MemorySpan]>,
    hints: Arc<[Option<u64>]>,
    candidates: Box<[PhysicalSlice]>,
    current: Mutex<Option<Product>>,
}

struct Product {
    address: u64,
    guest: u64,
    root: u64,
    slices: Vec<PhysicalSlice>,
    _captured: PhysicalSlice,
}

impl Stage {
    #[cfg(target_os = "linux")]
    pub(super) fn nominate(
        device: &Device,
        input: &PacketInputs<'_>,
        windows: &windows::Resolved,
        state: &n::RootState,
        root: u64,
    ) -> Option<Arc<dyn nvn::ReadonlyStorageStage>> {
        if input.artifact.stage == n::Stage::Compute || !device.imports_guest_storage() {
            return None;
        }
        let spans = windows.spans.get()?;
        if spans.len() > 128 || input.operands.hints.len() > 256 {
            return None;
        }
        let candidates = windows
            .uses
            .iter()
            .filter_map(|usage| {
                let range = &usage.range;
                let guest = range.diagnostic_guest_address()?;
                let row = spans.get(spans.partition_point(|row| row.guest < guest))?;
                (!usage.write
                    && (128..=32768).contains(&range.size())
                    && row.guest == guest
                    && row.physical == range.address()
                    && row.bytes == range.size()
                    && row.access == n::ACCESS_READ)
                    .then(|| range.clone())
            })
            .collect::<Vec<_>>();
        (!candidates.is_empty()).then(|| {
            Arc::new(Self {
                slot: input.artifact.stage.native_index(),
                root,
                state: state.clone(),
                spans: spans.clone(),
                hints: input.operands.hints.clone(),
                candidates: candidates.into_boxed_slice(),
                current: Default::default(),
            }) as Arc<dyn nvn::ReadonlyStorageStage>
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn nominate(
        _device: &Device,
        _input: &PacketInputs<'_>,
        _windows: &windows::Resolved,
        _state: &n::RootState,
        _root: u64,
    ) -> Option<Arc<dyn nvn::ReadonlyStorageStage>> {
        None
    }
}

impl nvn::ReadonlyStorageStage for Stage {
    fn candidates(&self) -> &[PhysicalSlice] {
        &self.candidates
    }
    fn slot(&self) -> usize {
        self.slot
    }
    fn original_root(&self) -> u64 {
        self.root
    }
    fn replace(
        &self,
        device: &nvn::Preparation,
        original: &PhysicalSlice,
        captured: &PhysicalSlice,
    ) -> Result<(u64, Vec<PhysicalSlice>), nvn::Error> {
        let mut current = self
            .current
            .lock()
            .map_err(|_| nvn::Error::Invalid("storage root cache poisoned"))?;
        let guest = original
            .diagnostic_guest_address()
            .ok_or(nvn::Error::Invalid(
                "storage range has no original guest address",
            ))?;
        if let Some(product) = current.as_ref()
            && product.address == captured.address()
            && product.guest == guest
        {
            return Ok((product.root, product.slices.clone()));
        }
        let mut rows = self.spans.to_vec();
        let index = rows.partition_point(|row| row.guest < guest);
        let row = rows
            .get_mut(index)
            .filter(|row| {
                row.guest == guest
                    && row.physical == original.address()
                    && row.bytes == original.size()
                    && row.access == n::ACCESS_READ
            })
            .ok_or(nvn::Error::Invalid(
                "captured range does not replace one complete read-only row",
            ))?;
        row.physical = captured.address();
        let mut state = self.state.clone();
        let directory = device.constant(&roots::words(rows.iter().flat_map(|row| row.words())))?;
        state.memory_address = directory.address();
        let mut slices = vec![directory];
        let hints = roots::hint_spans(&self.hints, &rows);
        if !hints.is_empty() {
            let hint = device.constant(&roots::words(hints.iter().flat_map(|row| row.words())))?;
            state.hint_address = hint.address();
            slices.push(hint);
        }
        let root = device.constant(&roots::words(state.words()))?;
        let address = root.address();
        slices.push(root);
        let result = (address, slices.clone());
        *current = Some(Product {
            address: captured.address(),
            guest,
            root: address,
            slices,
            _captured: captured.clone(),
        });
        Ok(result)
    }
}
