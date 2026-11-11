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
    pub(super) fn resolve_many(
        &mut self,
        requests: &[(u64, &Stage, shader::Answers)],
        service: &mut shader::ShaderService,
    ) -> Result<Vec<Source>, Error> {
        let mut sources = (0..requests.len()).map(|_| None).collect::<Vec<_>>();
        let mut missing = Vec::new();
        let mut work = Vec::new();
        for (index, (serial, stage, answers)) in requests.iter().enumerate() {
            if let Some(resolved) = self
                .last
                .get(&(*serial, stage.stage as u8))
                .filter(|resolved| resolved.answers == *answers)
            {
                sources[index] = Some(resolved.source.clone());
            } else {
                missing.push(index);
                work.push(shader::ShaderRequest {
                    stage: stage.stage,
                    control: &stage.control,
                    code: &stage.code,
                    c1: &[],
                    answers,
                });
            }
        }
        if !work.is_empty() {
            let translated = service.get_many(&work).map_err(Error::Shader)?;
            if translated.len() != missing.len() {
                return Err(Error::Unsupported(
                    "incomplete live graphics shader batch".into(),
                ));
            }
            for (index, translated) in missing.into_iter().zip(translated) {
                let (serial, stage, answers) = &requests[index];
                sources[index] = Some(self.publish(*serial, stage, answers, translated)?);
            }
        }
        sources
            .into_iter()
            .map(|source| {
                source.ok_or_else(|| {
                    Error::Unsupported("missing live graphics shader dependency".into())
                })
            })
            .collect()
    }

    fn publish(
        &mut self,
        serial: u64,
        stage: &Stage,
        answers: &shader::Answers,
        translated: shader::TranslatedShader,
    ) -> Result<Source, Error> {
        let key = (serial, stage.stage as u8);
        let previous = self.last.get(&key);
        if translated.source_variant == [0; 32] {
            return Err(Error::Unsupported(
                "graphics request returned no exact full-answer source variant".into(),
            ));
        }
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
