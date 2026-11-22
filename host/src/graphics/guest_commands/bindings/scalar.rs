//! The same typed immediate binding write serves both SDK entry routes.
use super::{Registers, Slot, Value};
use crate::graphics::guest_commands::arguments::{self, Invalid};
use crate::graphics::guest_shaders::Range;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) enum Kind {
    Uniform,
    Storage,
    Texture,
    Sampler,
    Image,
}

#[derive(Clone, Copy)]
enum Scalar {
    Buffer(Range),
    Handle(u64),
}

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) struct Write {
    stage: usize,
    slot: Slot,
    value: Scalar,
}

impl Kind {
    pub(in crate::graphics::guest_commands) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "nvnCommandBufferBindUniformBuffer" => Self::Uniform,
            "nvnCommandBufferBindStorageBuffer" => Self::Storage,
            "nvnCommandBufferBindTexture" | "nvnCommandBufferBindSeparateTexture" => Self::Texture,
            "nvnCommandBufferBindSeparateSampler" => Self::Sampler,
            "nvnCommandBufferBindImage" => Self::Image,
            _ => return None,
        })
    }

    pub(in crate::graphics::guest_commands) fn decode(
        self,
        x: &[u64; 32],
    ) -> Result<Write, Invalid> {
        let stage = arguments::count(x[1], 7)?;
        let (slot, limit, buffer) = match self {
            Self::Uniform => (Slot::Uniform as fn(usize) -> Slot, 18, true),
            Self::Storage => (Slot::Storage as fn(usize) -> Slot, 16, true),
            Self::Texture => (Slot::Texture as fn(usize) -> Slot, 128, false),
            Self::Sampler => (Slot::Sampler as fn(usize) -> Slot, 128, false),
            Self::Image => (Slot::Image as fn(usize) -> Slot, 32, false),
        };
        let index = arguments::count(x[2], limit)?;
        if index == limit {
            return Err(if buffer {
                Invalid::BufferSlot
            } else {
                Invalid::DescriptorSlot
            });
        }
        let value = if buffer {
            Scalar::Buffer(arguments::buffer(
                x[3],
                x[4],
                matches!(self, Self::Uniform),
            )?)
        } else {
            Scalar::Handle(x[3])
        };
        Ok(Write {
            stage,
            slot: slot(index),
            value,
        })
    }
}

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) enum Unavailable {
    Deferred,
    MissingMask,
    SharedMask,
    SharedBindings,
    SharedTable,
}

impl Write {
    /// No writes occur here. The original recorder mutex prevents another
    /// setter from cloning a qualified unique owner before apply consumes it.
    pub(in crate::graphics::guest_commands) fn ready(
        self,
        registers: &mut Registers,
    ) -> Result<(), Unavailable> {
        let current = &mut registers.stages[self.stage];
        if current.deferred.is_some() {
            return Err(Unavailable::Deferred);
        }
        let Some(mask) = &mut registers.patch.writes[self.stage] else {
            return Err(Unavailable::MissingMask);
        };
        if !mask.contains(self.slot) && Arc::get_mut(mask).is_none() {
            return Err(Unavailable::SharedMask);
        }
        let changed = match (self.slot, self.value) {
            (Slot::Uniform(i), Scalar::Buffer(v)) => current.bindings.ubo[i] != v,
            (Slot::Storage(i), Scalar::Buffer(v)) => current.bindings.ssbo[i] != v,
            (Slot::Texture(i), Scalar::Handle(v)) => current.bindings.textures[i] != v,
            (Slot::Sampler(i), Scalar::Handle(v)) => current.bindings.samplers[i] != v,
            (Slot::Image(i), Scalar::Handle(v)) => current.bindings.images[i] != v,
            _ => return Err(Unavailable::SharedTable),
        };
        if !changed {
            return Ok(());
        }
        let Some(bindings) = Arc::get_mut(&mut current.bindings) else {
            return Err(Unavailable::SharedBindings);
        };
        let ready = match self.slot {
            Slot::Uniform(_) => bindings.ubo.try_mut().is_some(),
            Slot::Storage(_) => bindings.ssbo.try_mut().is_some(),
            Slot::Texture(_) => bindings.textures.try_mut().is_some(),
            Slot::Sampler(_) => bindings.samplers.try_mut().is_some(),
            Slot::Image(_) => bindings.images.try_mut().is_some(),
            _ => false,
        };
        ready.then_some(()).ok_or(Unavailable::SharedTable)
    }

    pub(in crate::graphics::guest_commands) fn apply(self, registers: &mut Registers) {
        let value = match self.value {
            Scalar::Buffer(v) => Value::Buffer(v),
            Scalar::Handle(v) => Value::Handle(v),
        };
        registers.set(self.stage, self.slot, value);
    }
}
