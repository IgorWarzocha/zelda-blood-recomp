//! A real source owner retains immutable decoding across cache eviction.
use super::*;
use crate::interface::{Artifact, Specialization};

#[derive(Clone)]
pub struct DecodedSource {
    // Keep the weak cache entry discoverable while any real source owns it.
    _entry: Arc<Entry>,
    prepared: Arc<Prepared>,
    control: Arc<[u8]>,
    code: Arc<[u8]>,
}

impl std::fmt::Debug for DecodedSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedSource")
            .field("program", &self.prepared.analysis.program)
            .finish_non_exhaustive()
    }
}

impl DecodedSource {
    /// The complete immutable byte pair owns one decoded program and analysis.
    /// Runtime resource values and paired task decoration never enter it.
    pub fn new(control: Arc<[u8]>, code: Arc<[u8]>) -> std::result::Result<Self, Error> {
        let entry = acquire(&control, &code)?;
        let prepared = entry.prepared.get().unwrap().as_ref().unwrap().clone();
        Ok(Self {
            _entry: entry,
            prepared,
            control,
            code,
        })
    }

    pub fn analysis(&self) -> Arc<Analysis> {
        Arc::clone(&self.prepared.analysis)
    }

    /// Reuse source facts while keeping task layout and specialization private
    /// to this compilation. Byte API validation and error ordering are shared.
    pub fn compile(
        &self,
        task: Option<(&[u8], &[u8])>,
        specialization: &Specialization,
    ) -> std::result::Result<Artifact, Error> {
        crate::compile_using(&self.control, &self.code, task, specialization, || {
            Ok(Arc::clone(&self.prepared))
        })
    }
}
