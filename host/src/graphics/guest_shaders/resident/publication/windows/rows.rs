//! Retain native row geometry only while this window product consumes it.
use super::*;

#[derive(Default)]
pub(super) struct Rows(Vec<Row>);
struct Row {
    binding: nvn::BindingRow,
    used: bool,
}

impl Rows {
    pub fn begin(&mut self, device: &Device) {
        self.0.retain_mut(|row| {
            row.used = false;
            row.binding.current(device)
        });
    }

    pub fn bind(&mut self, device: &Device, range: Range) -> Option<PhysicalSlice> {
        let end = self
            .0
            .partition_point(|row| row.binding.start() <= range.address);
        let row = self.0.get_mut(end.checked_sub(1)?)?;
        let slice = row.binding.bind(device, range.address, range.size)?;
        row.used = true;
        Some(slice)
    }

    pub fn admit(&mut self, binding: nvn::BindingRow) {
        let start = binding.start();
        let row = Row {
            binding,
            used: true,
        };
        match self
            .0
            .binary_search_by_key(&start, |row| row.binding.start())
        {
            Ok(index) => self.0[index] = row,
            Err(index) => self.0.insert(index, row),
        }
    }

    pub fn finish(mut self) -> Self {
        self.0.retain(|row| row.used);
        self
    }
}
