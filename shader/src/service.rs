//! Shader-service stub.
//!
//! Host setters are recorded. Translation, cache lookup, and reflection are
//! refused with [`ServiceError::NotConnected`]: no translator is wired, and
//! this crate does not lower Ampere programs.

use crate::types::{HostCaps, InputId, ShaderRequest, TranslatedShader, CONTROL_BYTES};

/// Why a shader-service call did not return a shader.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServiceError {
    /// `set_host` has not run. Host setters precede translation requests.
    HostUnset,
    /// Control was not the `0x880`-byte NVN section.
    BadControl,
    /// This scaffold has no translator process and no shader cache.
    NotConnected,
    /// A translator ran and rejected the program. The stub never produces this.
    TranslationFailed,
}

/// Background get. A failed translation is [`ServiceError::TranslationFailed`],
/// not a third arm, so "not ready yet" stays distinct from "done and rejected".
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AsyncLookup {
    Ready(TranslatedShader),
    Pending,
}

/// Counts corresponding to the C service counters. The stub has done none of them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ServiceCounts {
    pub keys: u64,
    pub translated: u64,
    pub async_done: u64,
    pub failures: u64,
}

/// In-process stand-in for `gfx_shader_*`.
///
/// `matrix_max_shared == Some(0)` means the cooperative-matrix contract was
/// explicitly disabled. `None` means `set_matrix_host` has not been called.
#[derive(Clone, Debug, Default)]
pub struct ShaderService {
    host: Option<HostCaps>,
    geometry_subgroup: Option<u32>,
    matrix_max_shared: Option<u32>,
}

impl ShaderService {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_host(&mut self, caps: HostCaps) {
        self.host = Some(caps);
    }

    pub fn set_geometry_host(&mut self, subgroup: u32) {
        self.geometry_subgroup = Some(subgroup);
    }

    /// `0` disables the native cooperative-matrix contract.
    pub fn set_matrix_host(&mut self, max_shared_memory: u32) {
        self.matrix_max_shared = Some(max_shared_memory);
    }

    pub fn host(&self) -> Option<HostCaps> {
        self.host
    }

    pub fn geometry_subgroup(&self) -> Option<u32> {
        self.geometry_subgroup
    }

    pub fn matrix_max_shared(&self) -> Option<u32> {
        self.matrix_max_shared
    }

    pub fn get(&mut self, request: &ShaderRequest<'_>) -> Result<TranslatedShader, ServiceError> {
        self.gate(request)?;
        Err(ServiceError::NotConnected)
    }

    pub fn get_async(&mut self, request: &ShaderRequest<'_>) -> Result<AsyncLookup, ServiceError> {
        self.gate(request)?;
        Err(ServiceError::NotConnected)
    }

    pub fn await_shader(
        &mut self,
        request: &ShaderRequest<'_>,
    ) -> Result<TranslatedShader, ServiceError> {
        self.gate(request)?;
        Err(ServiceError::NotConnected)
    }

    /// Load by input id. `translate` asks for a miss to be translated; the stub
    /// still has nowhere to load from.
    pub fn load_input(
        &mut self,
        id: InputId,
        translate: bool,
    ) -> Result<Option<TranslatedShader>, ServiceError> {
        let _ = id;
        if translate {
            self.require_host()?;
        }
        Err(ServiceError::NotConnected)
    }

    pub fn counts(&self) -> ServiceCounts {
        ServiceCounts::default()
    }

    fn require_host(&self) -> Result<(), ServiceError> {
        if self.host.is_none() {
            Err(ServiceError::HostUnset)
        } else {
            Ok(())
        }
    }

    fn gate(&self, request: &ShaderRequest<'_>) -> Result<(), ServiceError> {
        self.require_host()?;
        if request.control.len() != CONTROL_BYTES {
            return Err(ServiceError::BadControl);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Answers, HostCaps, InputId, Stage, SubgroupSizes, CONTROL_BYTES};

    fn caps() -> HostCaps {
        HostCaps {
            float64: true,
            storage_align: 16,
            subgroup: SubgroupSizes {
                vertex: 32,
                fragment: 32,
                compute: 64,
            },
            gather_bits: 0,
        }
    }

    fn request<'a>(control: &'a [u8], answers: &'a Answers) -> ShaderRequest<'a> {
        ShaderRequest {
            stage: Stage::Fragment,
            control,
            code: &[],
            c1: &[],
            answers,
        }
    }

    #[test]
    fn host_setters_stick_and_zero_matrix_stays_set() {
        let mut svc = ShaderService::new();
        assert_eq!(svc.host(), None);
        svc.set_host(caps());
        svc.set_geometry_host(32);
        svc.set_matrix_host(0);
        assert_eq!(svc.host(), Some(caps()));
        assert_eq!(svc.geometry_subgroup(), Some(32));
        assert_eq!(svc.matrix_max_shared(), Some(0));
        assert_eq!(svc.counts(), ServiceCounts::default());
    }

    #[test]
    fn translation_requires_host_then_a_full_control_section() {
        let mut svc = ShaderService::new();
        let answers = Answers::default();
        let short = [0u8; 4];
        assert_eq!(
            svc.get(&request(&short, &answers)),
            Err(ServiceError::HostUnset)
        );

        svc.set_host(caps());
        assert_eq!(
            svc.get(&request(&short, &answers)),
            Err(ServiceError::BadControl)
        );

        let control = vec![0u8; CONTROL_BYTES];
        let full = request(&control, &answers);
        assert_eq!(svc.get(&full), Err(ServiceError::NotConnected));
        assert_eq!(svc.get_async(&full), Err(ServiceError::NotConnected));
        assert_eq!(svc.await_shader(&full), Err(ServiceError::NotConnected));
    }

    #[test]
    fn load_by_input_id_translates_only_after_host_setup() {
        let mut svc = ShaderService::new();
        let id = InputId::from([7u8; 32]);
        assert_eq!(svc.load_input(id, false), Err(ServiceError::NotConnected));
        assert_eq!(svc.load_input(id, true), Err(ServiceError::HostUnset));
        svc.set_host(caps());
        assert_eq!(svc.load_input(id, true), Err(ServiceError::NotConnected));
    }
}
