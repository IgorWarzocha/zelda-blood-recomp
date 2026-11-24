//! Retain native row geometry only while this window product consumes it.
use super::*;

#[derive(Default)]
pub(super) struct Rows(Vec<Row>);
struct Row {
    binding: nvn::BindingSpan,
    used: bool,
    furthest: usize,
}

impl Rows {
    pub fn begin(&mut self) {
        for row in &mut self.0 {
            row.used = false;
        }
        self.repair(0);
    }

    pub fn bind(&mut self, device: &Device, range: Range) -> Option<PhysicalSlice> {
        let requested_end = range.address.checked_add(range.size)?;
        if range.size == 0 {
            return None;
        }
        loop {
            let end = self
                .0
                .partition_point(|row| row.binding.start() <= range.address);
            let index = self.0.get(end.checked_sub(1)?)?.furthest;
            let row = &mut self.0[index];
            if row.binding.end() < requested_end {
                return None;
            }
            if let Some(slice) = row.binding.bind(device, range.address, range.size) {
                row.used = true;
                return Some(slice);
            }
            // Bounds already fit. This exact owner was revoked or absent at
            // the consumer's cut. Reopen it without walking unrelated spans.
            self.0.remove(index);
            self.repair(index);
        }
    }

    pub fn admit(&mut self, binding: nvn::BindingSpan) {
        let start = binding.start();
        let row = Row {
            binding,
            used: true,
            furthest: 0,
        };
        let index = match self
            .0
            .binary_search_by_key(&start, |row| row.binding.start())
        {
            Ok(index) => {
                self.0[index] = row;
                index
            }
            Err(index) => {
                self.0.insert(index, row);
                index
            }
        };
        self.repair(index);
    }

    // Overlapping affine runs can start inside a longer original run. Keep
    // the longest eligible end directly, without scanning earlier candidates.
    fn repair(&mut self, start: usize) {
        let mut furthest = if start == 0 {
            0
        } else {
            self.0[start - 1].furthest
        };
        for index in start..self.0.len() {
            if self.0[index].binding.end() > self.0[furthest].binding.end() {
                furthest = index;
            }
            self.0[index].furthest = furthest;
        }
    }

    pub fn finish(mut self) -> Self {
        self.0.retain(|row| row.used);
        self
    }
}
