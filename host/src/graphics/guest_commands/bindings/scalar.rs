//! The same typed immediate binding write serves both SDK entry routes.
use super::{Registers, Slot};
use crate::graphics::guest_commands::arguments::{self, Invalid};
use crate::graphics::guest_shaders::Range;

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
    pub(in crate::graphics::guest_commands) const fn named(name: &str) -> Option<Self> {
        Some(match name.as_bytes() {
            b"nvnCommandBufferBindUniformBuffer" => Self::Uniform,
            b"nvnCommandBufferBindStorageBuffer" => Self::Storage,
            b"nvnCommandBufferBindTexture" | b"nvnCommandBufferBindSeparateTexture" => {
                Self::Texture
            }
            b"nvnCommandBufferBindSeparateSampler" => Self::Sampler,
            b"nvnCommandBufferBindImage" => Self::Image,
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

impl Write {
    #[inline]
    pub(in crate::graphics::guest_commands) fn matches(&self, registers: &Registers) -> bool {
        if !registers.patch.contains(self.stage, self.slot) {
            return false;
        }
        let stage = &registers.stages[self.stage];
        if stage.deferred_tables & super::Stage::table_bit(self.slot) != 0
            && stage
                .deferred
                .as_ref()
                .is_some_and(|s| s.contains_key(&self.slot))
        {
            return false;
        }
        match (self.slot, self.value) {
            (Slot::Uniform(i), Scalar::Buffer(v)) => stage.bindings.ubo[i] == v,
            (Slot::Storage(i), Scalar::Buffer(v)) => stage.bindings.ssbo[i] == v,
            (Slot::Texture(i), Scalar::Handle(v)) => stage.bindings.textures[i] == v,
            (Slot::Sampler(i), Scalar::Handle(v)) => stage.bindings.samplers[i] == v,
            (Slot::Image(i), Scalar::Handle(v)) => stage.bindings.images[i] == v,
            _ => false,
        }
    }

    #[inline]
    pub(in crate::graphics::guest_commands) fn apply(self, registers: &mut Registers) {
        match self.value {
            Scalar::Buffer(v) => registers.set_buffer(self.stage, self.slot, v),
            Scalar::Handle(v) => registers.set_handle(self.stage, self.slot, v),
        }
    }
}
