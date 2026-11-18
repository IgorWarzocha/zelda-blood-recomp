//! Raw query results are captured once before a slot can be recycled. The
//! renderer and independent completion owner share that immutable capture.
use super::super::submission::DeviceLifetime;
use super::{Counters, segment::Delta};
use crate::Error;
use ash::vk;
use std::sync::{Arc, Mutex, atomic::Ordering};

pub(in super::super) enum Pools {
    Segment(Counters),
    Timestamp(vk::QueryPool),
}
#[derive(Clone, Copy)]
pub(super) enum Raw {
    Delta(Delta),
    Timestamp(u64),
}
struct State {
    pools: Option<Pools>,
    result: Option<Result<Raw, Error>>,
}
pub(in super::super) struct Query {
    state: Mutex<State>,
    lifetime: Arc<DeviceLifetime>,
}
impl Query {
    pub fn new(pools: Pools, lifetime: Arc<DeviceLifetime>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                pools: Some(pools),
                result: None,
            }),
            lifetime,
        })
    }

    fn capture(&self, state: &mut State) -> Result<Raw, Error> {
        if let Some(result) = state.result {
            return result;
        }
        let device = &self.lifetime.logical.device;
        let result = match state.pools.as_ref().ok_or(Error::Phase)? {
            Pools::Segment(pools) => pools.collect(device).map(Raw::Delta),
            Pools::Timestamp(pool) => {
                let mut value = [0u64];
                unsafe {
                    device.get_query_pool_results(
                        *pool,
                        0,
                        &mut value,
                        vk::QueryResultFlags::TYPE_64,
                    )
                }
                .map(|_| Raw::Timestamp(value[0]))
                .map_err(|_| Error::Fence)
            }
        };
        state.result = Some(result);
        if result.is_err() {
            self.lifetime.faulted.store(true, Ordering::Release);
        }
        result
    }

    /// Call only with physical proof covering this query's recording.
    pub(super) fn read(&self) -> Result<Raw, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Device)?;
        self.capture(&mut state)
    }

    /// The completed renderer slot may recycle only after capturing results.
    /// Exported actions keep the cache, never a handle that can be reset later.
    pub fn recycle(&self) -> Result<Option<Pools>, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Device)?;
        self.capture(&mut state)?;
        Ok(state.pools.take())
    }
}
impl Drop for Query {
    fn drop(&mut self) {
        // A recording/in-flight slot retains an Arc until hardware completion
        // or successful device-idle teardown, including when an export drops.
        let state = self.state.get_mut().unwrap_or_else(|p| p.into_inner());
        if let Some(pools) = state.pools.take() {
            match pools {
                Pools::Segment(mut pools) => pools.destroy(&self.lifetime.logical.device),
                Pools::Timestamp(pool) => unsafe {
                    self.lifetime.logical.device.destroy_query_pool(pool, None)
                },
            }
        }
    }
}
