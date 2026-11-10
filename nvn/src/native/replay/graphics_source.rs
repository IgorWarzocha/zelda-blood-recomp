//! Last successful graphics translation for an immutable program/stage pair.
//! ShaderService owns translation policy; unchanged live answers need neither
//! source preparation nor another deep copy of its cached artifact.
use super::{super::program::Stage, Error};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Source {
    pub shader: Arc<shader::TranslatedShader>,
    pub control: Arc<[u8]>,
    pub code: Arc<[u8]>,
}

struct Resolved {
    answers: shader::Answers,
    source: Source,
}

#[derive(Default)]
pub(super) struct Sources {
    // Runtime retains immutable program serials until shutdown. Keep only the
    // last successful answer/artifact pair for each stage of those programs.
    last: HashMap<(u64, u8), Resolved>,
}

impl Sources {
    pub(super) fn resolve(
        &mut self,
        serial: u64,
        stage: &Stage,
        answers: &shader::Answers,
        service: &mut shader::ShaderService,
    ) -> Result<Source, Error> {
        let key = (serial, stage.stage as u8);
        let previous = self.last.get(&key);
        if let Some(resolved) = previous.filter(|resolved| resolved.answers == *answers) {
            return Ok(resolved.source.clone());
        }
        let translated = service
            .get(&shader::ShaderRequest {
                stage: stage.stage,
                control: &stage.control,
                code: &stage.code,
                c1: &[],
                answers,
            })
            .map_err(Error::Shader)?;
        let source = Source {
            shader: Arc::new(translated),
            control: previous.map_or_else(
                || Arc::from(stage.control.as_slice()),
                |resolved| Arc::clone(&resolved.source.control),
            ),
            code: previous.map_or_else(
                || Arc::from(stage.code.as_slice()),
                |resolved| Arc::clone(&resolved.source.code),
            ),
        };
        // A failed request returns its error, never an artifact for old answers.
        self.last.insert(
            key,
            Resolved {
                answers: *answers,
                source: source.clone(),
            },
        );
        Ok(source)
    }
}
