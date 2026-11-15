//! Dynamic colour output changes do not require another native executable.
use super::*;
use crate::gpu::game::graphics::NativeOutputState;

impl Native {
    pub(in crate::gpu) fn output_supported(&self) -> bool {
        self.output.is_some()
    }

    pub(in crate::gpu) fn output_states(&self) -> &'static [vk::DynamicState] {
        if self.output.is_some() {
            &[
                vk::DynamicState::COLOR_BLEND_ENABLE_EXT,
                vk::DynamicState::COLOR_BLEND_EQUATION_EXT,
                vk::DynamicState::COLOR_WRITE_MASK_EXT,
                vk::DynamicState::LOGIC_OP_ENABLE_EXT,
                vk::DynamicState::LOGIC_OP_EXT,
            ]
        } else {
            &[]
        }
    }

    pub(in crate::gpu) unsafe fn output(
        &self,
        command: vk::CommandBuffer,
        state: &NativeOutputState,
    ) {
        let logic = self.output.as_ref().expect("enabled native dynamic output");
        let count = state.len();
        unsafe {
            // Zero-colour storage/depth passes still execute their shaders.
            // The array commands require a nonzero attachment count.
            if count != 0 {
                self.dynamic
                    .cmd_set_color_blend_enable(command, 0, &state.enables()[..count]);
                self.dynamic
                    .cmd_set_color_blend_equation(command, 0, &state.equations()[..count]);
                self.dynamic
                    .cmd_set_color_write_mask(command, 0, &state.masks()[..count]);
            }
            self.dynamic
                .cmd_set_logic_op_enable(command, state.logic_op().is_some());
            logic.cmd_set_logic_op(command, state.logic_op().unwrap_or(vk::LogicOp::COPY));
        }
    }
}
