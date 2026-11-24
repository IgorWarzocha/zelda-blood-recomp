use crate::CpuReadLoan;

impl super::AddressSpace {
    /// Observe already CPU-readable bytes while retaining the original mapping
    /// and guard/history owner. Missing native guard support declines. This
    /// neither admits CPU pages nor freezes concurrent native CPU writes.
    pub fn diagnostic_cpu_read<T>(&self, read: impl FnOnce(&CpuReadLoan<'_>) -> T) -> Option<T> {
        self.host.diagnostic_cpu_read(read)
    }
}
