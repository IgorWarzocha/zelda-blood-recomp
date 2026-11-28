//! Host memory pressure, cgroup limits, and compilation admission.

mod admission;
mod cgroup;
mod pressure;

pub use admission::{
    CompilationPermit, CompilationWait, DriverAdmission, DriverAdmissionRequest, DriverKind,
    IsolatedAdmissionRequest,
};
pub use pressure::{
    HeapRelease, HeapUsage, MemoryPressure, heap_usage, memory_headroom, memory_pressure,
    release_idle_heap, resident_bytes,
};
