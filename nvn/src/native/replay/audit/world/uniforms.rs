//! Bounded CPU-visible prepared inputs for the selected material draw only.
use super::*;

const UNIFORM_PREFIX: usize = 4096;

impl Executor {
    pub(super) fn audit_world_uniforms(
        &mut self,
        runtime: &Runtime,
        pipeline: u64,
        shader: &shader::TranslatedShader,
        control: &[u8],
        code: &[u8],
    ) -> Result<(), Error> {
        if self
            .audit
            .world
            .as_ref()
            .unwrap()
            .uniforms
            .contains(&shader.cache_key)
        {
            return Ok(());
        }
        let count: usize = shader
            .uniform_buffers
            .iter()
            .map(|r| usize::from(r.count.max(1)))
            .sum();
        if count > 32 {
            return Err(Error::Unsupported(
                "world material capture exceeds 32 uniform bindings".into(),
            ));
        }
        let stage = crate::native::replay::descriptors::nvn_stage(shader.stage);
        self.audit.world.as_mut().unwrap().note(format!(
            "material-input key={:?} input={:?} source_variant={} pipeline={} stage={stage} source=prepared_CPU_visible_uniform_snapshot uniform_prefix_limit={UNIFORM_PREFIX}",
            shader.cache_key, shader.input_id, hex(&shader.source_variant), pipeline,
        ))?;
        for resource in &shader.uniform_buffers {
            for element in 0..resource.count.max(1) {
                let slot = i32::from(resource.slot) + i32::from(element);
                let (address, size, bytes) = match slot {
                    0 => {
                        let bank = shader.c0.map_or_else(
                            || self.driver_bank(stage),
                            |layout| self.c0(layout, stage),
                        );
                        let size = bank.as_ref().map_or(0, |bytes| bytes.len() as u64);
                        (
                            0,
                            size,
                            bank.map(|mut bytes| {
                                bytes.truncate(UNIFORM_PREFIX);
                                bytes
                            }),
                        )
                    }
                    1 => {
                        let offset =
                            u32::from_le_bytes(control[0x700..0x704].try_into().unwrap()) as usize;
                        let bytes = code.get(offset..).unwrap_or_default();
                        (
                            0,
                            bytes.len() as u64,
                            Ok(bytes[..bytes.len().min(UNIFORM_PREFIX)].to_vec()),
                        )
                    }
                    17 if stage != 2 => (
                        0,
                        256,
                        Ok(self.roots[stage][0]
                            .iter()
                            .flat_map(|w| w.to_le_bytes())
                            .collect()),
                    ),
                    3..=20 => {
                        let range = self.ubos[stage][(slot - 3) as usize];
                        (
                            range.address,
                            range.size,
                            runtime.uniform_read(
                                range.address,
                                range.size.min(UNIFORM_PREFIX as u64) as usize,
                            ),
                        )
                    }
                    _ => {
                        self.audit.world.as_mut().unwrap().note(format!("uniform key={:?} slot={slot} binding={} element={element} unavailable=unsupported_slot", shader.cache_key, resource.binding))?;
                        continue;
                    }
                };
                let world = self.audit.world.as_mut().unwrap();
                match bytes {
                    Ok(bytes) => {
                        let name = format!("material-{:?}-slot-{slot}-binding-{}-element-{element}.bin", shader.cache_key, resource.binding);
                        world.save(&name, &bytes)?;
                        world.note(format!("uniform key={:?} slot={slot} binding={} element={element} guest={address:#x} declared_bytes={size} captured_bytes={} file={name}",shader.cache_key,resource.binding,bytes.len()))?;
                    }
                    Err(error) => world.note(format!("uniform key={:?} slot={slot} binding={} element={element} guest={address:#x} declared_bytes={size} unavailable={error:?}",shader.cache_key,resource.binding))?,
                }
            }
        }
        self.audit
            .world
            .as_mut()
            .unwrap()
            .uniforms
            .insert(shader.cache_key);
        Ok(())
    }
}
