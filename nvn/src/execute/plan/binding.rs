//! Idle native binding products keep encoding and exact weak role recipes.
//! Only active borrowers keep the physical image/effect owners.
use super::*;
use crate::{
    TextureAccess, TextureRegion, WeakSurface, descriptor::WeakMaterial, execute::ImageRole,
};

pub(in crate::execute) struct Binding {
    pub(super) interface: Interface,
    materials: [Option<WeakMaterial>; 8],
    layouts: Option<crate::DescriptorLayout>,
    local: Local,
    effects: Box<[Effect]>,
    live: Mutex<Weak<Ready>>,
    pub(super) bound: Option<Arc<Bound>>,
    pub(in crate::execute) roles: Arc<[ImageRole]>,
    pub(super) stores: crate::output::AttachmentStores,
    pub(super) shader_writes: bool,
}

pub(super) struct Ready {
    pub(super) product: Arc<Binding>,
    pub(super) images: Vec<ImageUse>,
    pub(super) accesses: Arc<TextureEffects>,
}

struct Effect {
    image: WeakSurface,
    region: TextureRegion,
    read: bool,
    write: bool,
    overwrite: bool,
}

impl Effect {
    fn capture(access: &TextureAccess) -> Self {
        Self {
            image: access.surface.downgrade(),
            region: access.region,
            read: access.read,
            write: access.write,
            overwrite: access.overwrite,
        }
    }

    fn restore(&self) -> Option<TextureAccess> {
        Some(TextureAccess {
            surface: self.image.upgrade()?,
            region: self.region,
            read: self.read,
            write: self.write,
            overwrite: self.overwrite,
        })
    }
}

impl Binding {
    pub(super) fn build(
        p: &Pipeline,
        packet: &ShaderPacket,
        action: &Action,
        accesses: Option<&Arc<TextureEffects>>,
    ) -> Result<Arc<Ready>, Error> {
        let (images, stores) = images::collect(p, packet, action);
        let shader_writes = images.iter().any(|u| u.writes() && !u.attachment_only);
        let bound = p.bind(&packet.materials, action.binding_layouts())?;
        let accesses = accesses
            .cloned()
            .unwrap_or_else(|| Local::effects(p, action));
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
                effects: accesses.accesses().iter().map(Effect::capture).collect(),
                live: Mutex::new(live.clone()),
                stores,
                shader_writes,
                local: Local::new(p, action),
            }),
            images,
            accesses,
        }))
    }

    pub(super) fn lend(
        self: &Arc<Self>,
        accesses: Option<&Arc<TextureEffects>>,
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
        let accesses = match accesses {
            Some(accesses) => accesses.clone(),
            None if self.effects.is_empty() => Local::empty_effects(),
            None => {
                let effects = self
                    .effects
                    .iter()
                    .map(Effect::restore)
                    .collect::<Option<Vec<_>>>()
                    .ok_or(Error::Invalid("matched launch attachment expired"))?;
                Arc::new(TextureEffects::new(effects))
            }
        };
        let ready = Arc::new(Ready {
            product: self.clone(),
            images,
            accesses,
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
            + std::mem::size_of_val(self.effects.as_ref())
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
