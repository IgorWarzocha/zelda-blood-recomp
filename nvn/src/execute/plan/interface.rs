//! A heap binding is qualified by its original device-owned schema, not a PSO.
use super::*;
use crate::descriptor::HeapPlan;
use ash::vk;

pub(super) enum Interface {
    Heap {
        schema: Arc<HeapPlan>,
        stages: vk::ShaderStageFlags,
        // Diagnostic only: a different address proves a cross-pipeline lend.
        // Address reuse can undercount this field, never grant eligibility.
        origin: usize,
    },
    Set(Pipeline),
}

impl Interface {
    pub fn key(p: &Pipeline) -> (bool, usize, u32) {
        match &p.0.heap {
            Some(schema) => (true, Arc::as_ptr(schema) as usize, p.0.stages.as_raw()),
            None => (false, p.identity(), 0),
        }
    }
    pub fn new(p: &Pipeline) -> Self {
        match &p.0.heap {
            Some(schema) => Self::Heap {
                schema: schema.clone(),
                stages: p.0.stages,
                origin: p.identity(),
            },
            None => Self::Set(p.clone()),
        }
    }

    pub fn matches(&self, p: &Pipeline) -> bool {
        match self {
            Self::Heap { schema, stages, .. } => {
                // HeapPlans publishes a schema only within its creating Context,
                // keyed on every BindingLayout field. This is also the original
                // native mapping and push-data layout used by the snapshot.
                *stages == p.0.stages
                    && p.0
                        .heap
                        .as_ref()
                        .is_some_and(|next| Arc::ptr_eq(schema, next))
            }
            Self::Set(prior) => Arc::ptr_eq(&prior.0, &p.0),
        }
    }

    pub fn lends_schema(&self, p: &Pipeline) -> bool {
        matches!(self, Self::Heap { origin, .. } if *origin != p.identity())
    }
}
