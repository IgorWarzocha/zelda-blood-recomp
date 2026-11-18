//! One draw's source/mapping proof for readonly handle-selection bytes.
use super::*;
use crate::native::replay::image_receipt::Reason;
use crate::native::virtual_pool::Span;

pub(in crate::native::replay::native_shader) struct Proof {
    command: (u64, u64, usize),
    cut: (u64, u64),
    mapping: u64,
    sources: Vec<[u8; 32]>,
    attachments: Vec<Span>,
}

impl Proof {
    pub(in crate::native::replay::native_shader) fn new(
        executor: &Executor,
        runtime: &Runtime,
        sources: &[&n::Source],
        attachments: &[crate::record::AttachedTexture],
    ) -> Result<(Option<Arc<Self>>, Reason), Error> {
        if sources.is_empty() {
            return Ok((None, Reason::NoFacts));
        }
        let mut needed = false;
        for source in sources {
            let analysis = source.analysis().map_err(compiler_error)?;
            if analysis.global_access & n::ACCESS_WRITE != 0 {
                return Ok((None, Reason::StageGlobalWrite));
            }
            if analysis
                .images
                .iter()
                .any(|usage| usage.access & n::ACCESS_WRITE != 0)
            {
                return Ok((None, Reason::StageImageWrite));
            }
            needed |= !analysis.image_handle_sources.is_empty();
        }
        if !needed {
            return Ok((None, Reason::NoFacts));
        }
        let Some(command) = executor.command_cursor else {
            return Ok((None, Reason::NoCommand));
        };
        let Some((ticket, cpu, _, _)) = runtime.queued_input_revision()? else {
            return Ok((None, Reason::NoCut));
        };
        let mapping = runtime.pool_catalog()?.mapping_generation();
        let mut backing = Vec::new();
        for attached in attachments {
            let texture = runtime
                .textures
                .get(&attached.serial.value())
                .ok_or(Error::Object(attached.serial.value()))?;
            let layout = crate::native::texture_layout::layout(&texture.desc).map_err(|error| {
                Error::Unsupported(format!("image handle attachment layout: {error:?}"))
            })?;
            match runtime.gpu_spans(texture.storage, layout.size) {
                Ok(spans) => backing.extend(spans),
                Err(error) if unavailable_memory(&error) => {
                    return Ok((None, Reason::AttachmentMapping));
                }
                Err(error) => return Err(error),
            }
        }
        let proof = Arc::new(Self {
            command,
            cut: (ticket, cpu),
            mapping,
            sources: sources.iter().map(|source| source.identity()).collect(),
            attachments: backing,
        });
        if proof.current(executor, runtime)? {
            Ok((Some(proof), Reason::Resolved))
        } else {
            Ok((None, Reason::StaleProof))
        }
    }

    pub(in crate::native::replay::native_shader) fn source(
        &self,
        executor: &Executor,
        runtime: &Runtime,
        source: [u8; 32],
    ) -> Result<bool, Error> {
        Ok(self.sources.contains(&source) && self.current(executor, runtime)?)
    }

    pub(in crate::native::replay::native_shader) fn current(
        &self,
        executor: &Executor,
        runtime: &Runtime,
    ) -> Result<bool, Error> {
        Ok(executor.command_cursor == Some(self.command)
            && runtime.pool_catalog()?.mapping_generation() == self.mapping
            && runtime
                .queued_input_revision()?
                .map(|(ticket, cpu, _, _)| (ticket, cpu))
                == Some(self.cut))
    }

    pub(in crate::native::replay::native_shader) fn rejection(
        &self,
        executor: &Executor,
        runtime: &Runtime,
        range: Range,
    ) -> Result<Option<Reason>, Error> {
        if !self.current(executor, runtime)? || range.size == 0 {
            return Ok(Some(Reason::StaleProof));
        }
        let spans = match runtime.gpu_spans(range.address, range.size) {
            Ok(spans) => spans,
            Err(error) if unavailable_memory(&error) => return Ok(Some(Reason::InputMapping)),
            Err(error) => return Err(error),
        };
        let disjoint = spans.iter().all(|span| {
            self.attachments.iter().all(|target| {
                let overlaps = |a: u64, b: u64| {
                    a < b.saturating_add(target.size) && b < a.saturating_add(span.size)
                };
                !(span.serial == target.serial && overlaps(span.offset, target.offset)
                    || span
                        .cpu_address
                        .zip(target.cpu_address)
                        .is_some_and(|(a, b)| overlaps(a, b)))
            })
        });
        if !disjoint {
            Ok(Some(Reason::AttachmentAlias))
        } else if !self.current(executor, runtime)? {
            Ok(Some(Reason::StaleProof))
        } else {
            Ok(None)
        }
    }
}
