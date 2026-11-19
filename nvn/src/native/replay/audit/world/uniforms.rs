//! Bounded immutable queued CPU inputs, never live RAM or GPU-observed uniforms.
use super::*;
use crate::native::DeviceSession;

const UNIFORM_PREFIX: u64 = 4096;

impl Executor {
    pub(super) fn audit_world_uniforms(
        &mut self,
        runtime: &DeviceSession,
        pipeline: u64,
        source: &shader::native::Source,
    ) -> Result<(), Error> {
        let key = shader::CacheKey::from(source.identity());
        if self.audit.world.as_ref().unwrap().uniforms.contains(&key) {
            return Ok(());
        }
        let info = source
            .info()
            .map_err(|error| Error::Unsupported(format!("native world source: {error:?}")))?;
        let stage = info.stage.nvn_index();
        self.audit.world.as_mut().unwrap().note(format!(
            "material-input native_source={key:?} pipeline={pipeline} stage={stage} source=immutable_queued_CPU_prefixes not_GPU_observed=true uniform_prefix_limit={UNIFORM_PREFIX}"
        ))?;
        for (index, range) in self.active.ubos[stage].into_iter().enumerate() {
            if range.address == 0 || range.size == 0 {
                continue;
            }
            let prefix = crate::native::replay::Range {
                address: range.address,
                size: range.size.min(UNIFORM_PREFIX),
            };
            let observed = (|| {
                let mut bytes = Vec::new();
                for part in self.queued_pool_inputs(runtime, prefix)? {
                    if part.completed_gpu || part.output.start != bytes.len() as u64 {
                        return Ok(None);
                    }
                    let count = usize::try_from(part.output.end - part.output.start)
                        .map_err(|_| Error::Argument)?;
                    let end = part.offset.checked_add(count).ok_or(Error::Argument)?;
                    bytes.extend_from_slice(
                        part.bytes.get(part.offset..end).ok_or(Error::Argument)?,
                    );
                }
                Ok::<_, Error>((bytes.len() as u64 == prefix.size).then_some(bytes))
            })();
            let world = self.audit.world.as_mut().unwrap();
            match observed {
                Ok(Some(bytes)) => {
                    let name = format!("material-{key:?}-slot-{}.bin", index + 3);
                    world.save(&name, &bytes)?;
                    world.note(format!("uniform key={key:?} slot={} guest={:#x} declared_bytes={} captured_bytes={} file={name}", index + 3, range.address, range.size, bytes.len()))?;
                }
                Ok(None) => world.note(format!("uniform key={key:?} slot={} unavailable=GPU_owned_or_incomplete_queued_CPU_prefix", index + 3))?,
                Err(error) => world.note(format!("uniform key={key:?} slot={} unavailable={error:?}", index + 3))?,
            }
        }
        self.audit.world.as_mut().unwrap().uniforms.insert(key);
        Ok(())
    }
}
