//! Last successful translation bound to each immutable native program serial.
//! ShaderService still owns translation/cache policy; this avoids preparing the
//! same source again when the complete live answer record is unchanged.
use super::{super::program::Stage, Error};
use std::collections::HashMap;
use std::sync::Arc;

struct Resolved {
    answers: shader::Answers,
    shader: Arc<shader::TranslatedShader>,
}

#[derive(Default)]
pub(super) struct Sources {
    // Runtime retains immutable Program serials until shutdown. Exactly one
    // answer/artifact pair per resolved program has the same bounded lifetime.
    last: HashMap<u64, Resolved>,
}

impl Sources {
    pub(super) fn resolve(
        &mut self,
        serial: u64,
        source: &Stage,
        answers: &shader::Answers,
        service: &mut shader::ShaderService,
    ) -> Result<Arc<shader::TranslatedShader>, Error> {
        if let Some(resolved) = self
            .last
            .get(&serial)
            .filter(|resolved| resolved.answers == *answers)
        {
            return Ok(Arc::clone(&resolved.shader));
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
        self.last.insert(
            serial,
            Resolved {
                answers: *answers,
                shader: Arc::clone(&shader),
            },
        );
        Ok(shader)
    }
}
