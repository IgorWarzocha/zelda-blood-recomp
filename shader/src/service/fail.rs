//! Counted failures.

use super::error::ServiceError;
use super::state::State;
use crate::request::PrepareError;
use crate::types::CacheKey;

pub(crate) fn count(state: &mut State, err: ServiceError) -> ServiceError {
    state.failures += 1;
    err
}

pub(crate) fn fail_key(state: &mut State, key: CacheKey, err: ServiceError) -> ServiceError {
    state.failed.insert(key);
    count(state, err)
}

pub(crate) fn map_prepare(err: PrepareError) -> ServiceError {
    match err {
        PrepareError::AmpereNotLowered => ServiceError::AmpereNotLowered,
        PrepareError::HostContract => ServiceError::HostContract,
        PrepareError::BadProgram(text) => ServiceError::BadProgram(text),
    }
}
