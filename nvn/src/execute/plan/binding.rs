//! Idle native binding products keep encoding and exact weak role recipes.
//! Only active borrowers keep the physical image owners.
use super::{
    Action, Bound, DescriptorMaterial, Error, ImageUse, Local, Pipeline, ShaderPacket, images,
    stats,
};
use crate::{
    descriptor::{HeapPlan, WeakMaterial},
    execute::ImageRole,
};
use ash::vk;
use std::sync::{Arc, Mutex, Weak};

/// A heap binding is qualified by its original device-owned schema, not a PSO.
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

pub(in crate::execute) struct Binding {
    pub(super) interface: Interface,
    materials: [Option<WeakMaterial>; 8],
    layouts: Option<crate::DescriptorLayout>,
    pub(super) local: Arc<Local>,
    live: Mutex<Weak<Ready>>,
    pub(super) bound: Option<Arc<Bound>>,
    pub(in crate::execute) roles: Arc<[ImageRole]>,
    pub(super) stores: crate::output::AttachmentStores,
    pub(super) shader_writes: bool,
}

pub(super) struct Ready {
    pub(super) product: Arc<Binding>,
    pub(super) images: Vec<ImageUse>,
}

impl Binding {
    pub(super) fn build(
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
        local: impl FnOnce() -> Arc<Local>,
    ) -> Result<Arc<Ready>, Error> {
        let (images, stores) = images::collect(p, packet, action);
        let shader_writes = images.iter().any(|u| u.writes() && !u.attachment_only);
        let bound = p.bind(&packet.materials, action.binding_layouts())?;
        let local = local();
        Ok(Arc::new_cyclic(|live| Ready {
            product: Arc::new(Self {
                interface: Interface::new(p),
                materials: packet
                    .materials
                    .each_ref()
                    .map(|row| row.as_ref().map(DescriptorMaterial::downgrade)),
                layouts: action.binding_layouts().cloned(),
                bound,
                roles: images.iter().map(ImageRole::capture).collect(),
                live: Mutex::new(live.clone()),
                stores,
                shader_writes,
                local,
            }),
            images,
        }))
    }

    pub(super) fn lend(
        self: &Arc<Self>,
        loan: Option<&mut &'static str>,
    ) -> Result<Arc<Ready>, Error> {
        let mut current = self.live.lock().unwrap();
        if let Some(ready) = current.upgrade() {
            if let Some(loan) = loan {
                *loan = "live_wrapper";
            }
            return Ok(ready);
        }
        // Only a matched current Action and material tuple enter here. They
        // own every original incarnation; these upgrades grant no mapping or
        // byte authority. No target/descriptor/effect union is recomputed.
        let images = self
            .roles
            .iter()
            .map(ImageRole::restore)
            .collect::<Option<Vec<_>>>()
            .ok_or(Error::Invalid("matched launch image expired"))?;
        let ready = Arc::new(Ready {
            product: self.clone(),
            images,
        });
        *current = Arc::downgrade(&ready);
        if let Some(loan) = loan {
            *loan = "restored_wrapper";
        }
        stats::wrapper_restore();
        Ok(ready)
    }

    pub(super) fn matches(
        &self,
        p: &Pipeline,
        materials: &[Option<DescriptorMaterial>; 8],
        layouts: Option<&crate::DescriptorLayout>,
        action: &Action,
    ) -> Result<(), stats::BindingMiss> {
        use stats::BindingMiss as M;
        if !self.interface.matches(p) {
            return Err(M::Schema);
        }
        if !self.local.matches(p, action) {
            return Err(M::Targets);
        }
        if self.layouts.as_ref() != layouts {
            return Err(M::Layout);
        }
        if !self
            .materials
            .iter()
            .zip(materials)
            .all(|(old, current)| match (old, current) {
                (Some(old), Some(current)) => old.matches(current),
                (None, None) => true,
                _ => false,
            })
        {
            return Err(M::Rows);
        }
        Ok(())
    }

    pub(super) fn expired_material(&self) -> bool {
        self.materials
            .iter()
            .flatten()
            .any(|material| !material.is_live())
    }

    pub(super) fn set_backing(&self) -> bool {
        matches!(self.bound.as_deref(), Some(Bound::Set(_)))
    }

    pub(super) fn bytes(&self, packet: &ShaderPacket) -> usize {
        std::mem::size_of::<Self>()
            + self.local.metadata_bytes()
            + std::mem::size_of_val(self.roles.as_ref())
            + self
                .layouts
                .as_ref()
                .map_or(0, |l| std::mem::size_of_val(l.as_ref()))
            + if self.set_backing() {
                packet
                    .materials
                    .iter()
                    .flatten()
                    .map(DescriptorMaterial::retained_metadata_bytes)
                    .sum()
            } else {
                0
            }
    }
}
