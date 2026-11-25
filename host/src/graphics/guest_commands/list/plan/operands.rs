//! A launch invocation borrows the compiled local state and the original caller.
use super::super::Context;
use super::graphics::{GraphicsProjection, OwnedGraphicsProjection};
use super::owners::LocalOwners;
use crate::graphics::{
    guest_commands::{bindings::BindingProjection, graphics::GraphicsRead},
    guest_memory::DescriptorPool,
};
use std::{collections::BTreeMap, sync::Arc};

pub(in crate::graphics::guest_commands) struct LaunchOperands<'a> {
    local: &'a LocalOwners,
    incoming: &'a Context,
    values: &'a BTreeMap<u64, u64>,
    graphics: GraphicsProjection<'a>,
}

impl<'a> LaunchOperands<'a> {
    pub(super) fn new(
        local: &'a LocalOwners,
        incoming: &'a Context,
        values: &'a BTreeMap<u64, u64>,
    ) -> Self {
        Self {
            local,
            incoming,
            values,
            graphics: GraphicsProjection {
                local: &local.graphics,
                incoming: &incoming.graphics,
            },
        }
    }

    pub(in crate::graphics::guest_commands) fn graphics(&self) -> &dyn GraphicsRead {
        &self.graphics
    }

    pub(in crate::graphics::guest_commands) fn owned_graphics(&self) -> OwnedGraphicsProjection {
        self.graphics.owned()
    }

    pub(in crate::graphics::guest_commands) fn bindings(
        &self,
        stage: usize,
    ) -> BindingProjection<'a> {
        BindingProjection::new(
            &self.local.bindings,
            &self.incoming.registers,
            self.values,
            stage,
        )
    }

    pub(in crate::graphics::guest_commands) fn source(
        &self,
        stage: usize,
    ) -> Option<&'a Arc<shader::native::Source>> {
        self.local.bindings.source(&self.incoming.registers, stage)
    }

    pub(in crate::graphics::guest_commands) fn strides(
        &self,
    ) -> super::super::texture_copy::Strides {
        let mut strides = self.incoming.strides;
        strides.merge(self.local.strides);
        strides
    }

    pub(in crate::graphics::guest_commands) fn textures(&self) -> Option<&'a DescriptorPool> {
        self.local.bindings.texture_owner().map_or(
            self.incoming.registers.patch.texture_pool.as_ref(),
            |index| {
                self.local.patches[index]
                    .registers
                    .patch
                    .texture_pool
                    .as_ref()
            },
        )
    }

    pub(in crate::graphics::guest_commands) fn samplers(&self) -> Option<&'a DescriptorPool> {
        self.local.bindings.sampler_owner().map_or(
            self.incoming.registers.patch.sampler_pool.as_ref(),
            |index| {
                self.local.patches[index]
                    .registers
                    .patch
                    .sampler_pool
                    .as_ref()
            },
        )
    }
}
