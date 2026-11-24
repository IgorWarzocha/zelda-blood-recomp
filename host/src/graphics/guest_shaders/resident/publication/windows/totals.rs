//! Accumulate actual work with this metadata worker's preparation counters.
use super::Device;

pub(super) struct Work<'a> {
    device: &'a Device,
    pub product_lends: usize,
    pub product_builds: usize,
    pub row_loans: usize,
    pub coverage_queries: usize,
    pub exact_lends: usize,
    pub row_admissions: usize,
    pub piece_uses: usize,
    pub directory_rows: usize,
}
impl<'a> Work<'a> {
    pub fn new(device: &'a Device) -> Self {
        Self {
            device,
            product_lends: 0,
            product_builds: 0,
            row_loans: 0,
            coverage_queries: 0,
            exact_lends: 0,
            row_admissions: 0,
            piece_uses: 0,
            directory_rows: 0,
        }
    }
}
impl Drop for Work<'_> {
    fn drop(&mut self) {
        self.device.window_work([
            self.product_lends,
            self.product_builds,
            self.row_loans,
            self.coverage_queries,
            self.exact_lends,
            self.row_admissions,
            self.piece_uses,
            self.directory_rows,
        ]);
    }
}
