use super::{Error, Runtime};

impl Runtime {
    pub(in crate::native) fn query_view(
        &self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<bool, Error> {
        let Some(op) = name.strip_prefix("nvnTextureView") else {
            return Ok(false);
        };
        if !matches!(
            op,
            "GetLevels"
                | "GetLayers"
                | "GetFormat"
                | "GetTarget"
                | "GetSwizzle"
                | "GetDepthStencilMode"
                | "Compare"
        ) {
            return Ok(false);
        }
        let x = cpu.x;
        let v = self.read_view(x[0])?.ok_or(Error::Argument)?;
        let (set, values) = match op {
            "GetLevels" => (v.set_levels, vec![v.base_level as u32, v.levels as u32]),
            "GetLayers" => (v.set_layers, vec![v.min_layer as u32, v.layers as u32]),
            "GetFormat" => (v.set_format, vec![v.format as u32]),
            "GetTarget" => (v.set_target, vec![v.target as u32]),
            "GetSwizzle" => (v.set_swizzle, v.swizzle.map(u32::from).to_vec()),
            "GetDepthStencilMode" => (v.set_depth_stencil_mode, vec![v.depth_stencil_mode as u32]),
            "Compare" => {
                let w = self.read_view(x[1])?.ok_or(Error::Argument)?;
                let same = v.set_levels == w.set_levels
                    && v.set_layers == w.set_layers
                    && v.set_format == w.set_format
                    && v.set_target == w.set_target
                    && v.set_swizzle == w.set_swizzle
                    && v.set_depth_stencil_mode == w.set_depth_stencil_mode
                    && (!v.set_levels || (v.base_level, v.levels) == (w.base_level, w.levels))
                    && (!v.set_layers || (v.min_layer, v.layers) == (w.min_layer, w.layers))
                    && (!v.set_format || v.format == w.format)
                    && (!v.set_target || v.target == w.target)
                    && (!v.set_swizzle || v.swizzle == w.swizzle)
                    && (!v.set_depth_stencil_mode || v.depth_stencil_mode == w.depth_stencil_mode);
                cpu.x[0] = u64::from(same);
                return Ok(true);
            }
            _ => unreachable!(),
        };
        for (i, value) in values.iter().enumerate() {
            self.write(x[i + 1], &value.to_le_bytes())?;
        }
        cpu.x[0] = u64::from(set);
        Ok(true)
    }
}
