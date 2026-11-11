//! Exact live translations bound to each immutable native program serial.
//! ShaderService still owns translation/cache policy; this avoids preparing the
//! same source again when the complete live answer record is unchanged.
use super::source_variants::Variants;
use super::{super::program::Stage, Error};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Sources {
    variants: Variants<u64, Arc<shader::TranslatedShader>>,
}

impl Sources {
    pub(super) fn resolve(
        &mut self,
        serial: u64,
        source: &Stage,
        answers: &shader::Answers,
        service: &mut shader::ShaderService,
    ) -> Result<Arc<shader::TranslatedShader>, Error> {
        if let Some(shader) = self.variants.get("compute", serial, answers) {
            return Ok(shader);
        }
        let translated = service
            .get(&shader::ShaderRequest {
                stage: source.stage,
                control: &source.control,
                code: &source.code,
                c1: &[],
                answers,
            })
            .map_err(Error::Shader)?;
        if translated.source_variant == [0; 32] {
            return Err(Error::Unsupported(
                "compute request returned no exact full-answer source variant".into(),
            ));
        }
        let shader = Arc::new(translated);
        // Failed requests never replace the previous successful binding, and
        // never fall back to it for a different answer record.
        self.variants.insert(
            serial,
            *answers,
            Arc::clone(&shader),
            shader.spirv.len() * std::mem::size_of::<u32>(),
        );
        Ok(shader)
    }
}
