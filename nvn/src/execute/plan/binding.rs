//! Idle native binding products keep encoding and exact weak role recipes.
//! Only active borrowers keep the physical image owners.
use super::{Action, Bound, Error, ImageUse, Local, Pipeline, ShaderPacket, images};
use crate::{
    StorageImageBinding, descriptor::HeapPlan, execute::ImageRole, texture::View as TextureViewImpl,
};
use ash::vk;
use std::sync::{Arc, Mutex, Weak};

/// A heap binding is qualified by its original device-owned schema, not a PSO.
pub(super) enum Interface {
    Heap {
        schema: Arc<HeapPlan>,
        stages: vk::ShaderStageFlags,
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
            },
            None => Self::Set(p.clone()),
        }
    }

    pub fn matches(&self, p: &Pipeline) -> bool {
        match self {
            Self::Heap { schema, stages } => {
                *stages == p.0.stages
                    && p.0
                        .heap
                        .as_ref()
                        .is_some_and(|next| Arc::ptr_eq(schema, next))
            }
            Self::Set(prior) => Arc::ptr_eq(&prior.0, &p.0),
        }
    }
}

struct StorageKey {
    binding: u32,
    element: u32,
    write: bool,
    view: Weak<TextureViewImpl>,
}

impl StorageKey {
    fn from(b: &StorageImageBinding) -> Self {
        Self {
            binding: b.binding,
            element: b.element,
            write: b.write,
            view: Arc::downgrade(&b.view.0),
        }
    }

    fn matches(&self, other: &StorageImageBinding) -> bool {
        self.binding == other.binding
            && self.element == other.element
            && self.write == other.write
            && self.view.strong_count() != 0
            && self.view.as_ptr() == Arc::as_ptr(&other.view.0)
    }

    fn is_live(&self) -> bool {
        self.view.strong_count() != 0
    }
}

pub(in crate::execute) struct Binding {
    pub(super) interface: Interface,
    storage: Box<[StorageKey]>,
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
        let bound = p.bind(&packet.storage_images)?;
        let local = local();
        Ok(Arc::new_cyclic(|live| Ready {
            product: Arc::new(Self {
                interface: Interface::new(p),
                storage: packet.storage_images.iter().map(StorageKey::from).collect(),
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

    pub(super) fn lend(self: &Arc<Self>) -> Result<Arc<Ready>, Error> {
        let mut current = self.live.lock().unwrap();
        if let Some(ready) = current.upgrade() {
            return Ok(ready);
        }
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
        Ok(ready)
    }

    pub(super) fn matches(
        &self,
        p: &Pipeline,
        storage_images: &[StorageImageBinding],
        action: &Action,
    ) -> bool {
        self.interface.matches(p)
            && self.local.matches(p, action)
            && self.storage.len() == storage_images.len()
            && self
                .storage
                .iter()
                .zip(storage_images)
                .all(|(old, current)| old.matches(current))
    }

    pub(super) fn expired_storage(&self) -> bool {
        self.storage.iter().any(|s| !s.is_live())
    }

    pub(super) fn set_backing(&self) -> bool {
        matches!(self.bound.as_deref(), Some(Bound::Set(_)))
    }

    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.local.metadata_bytes()
            + std::mem::size_of_val(self.roles.as_ref())
            + std::mem::size_of_val(self.storage.as_ref())
    }
}
