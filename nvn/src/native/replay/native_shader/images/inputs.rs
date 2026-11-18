//! One draw's source/mapping proof for qualified handle-selection bytes.
use super::*;
use crate::native::replay::image_receipt::Reason;
use crate::native::virtual_pool::Span;

pub(in crate::native::replay::native_shader) struct Proof {
    command: (u64, u64, usize),
    cut: (u64, u64),
    mapping: u64,
    sources: Vec<[u8; 32]>,
    guest_rejection: Option<Reason>,
    attachments: Vec<Span>,
    attachment_ranges: Vec<(u64, u64)>,
    attachment_version: u64,
}

/// A scalar pass pins one fresh mapping. It cannot renew the operation's
/// original attachment footprint or acquire a new queued CPU cut.
pub(in crate::native::replay::native_shader) struct Read<'a> {
    proof: &'a Proof,
    mapping: u64,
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
        let mut guest_rejection = None;
        for source in sources {
            let analysis = source.analysis().map_err(compiler_error)?;
            if analysis.global_access & n::ACCESS_WRITE != 0 {
                guest_rejection.get_or_insert(Reason::StageGlobalWrite);
            }
            if analysis
                .images
                .iter()
                .any(|usage| usage.access & n::ACCESS_WRITE != 0)
            {
                guest_rejection.get_or_insert(Reason::StageImageWrite);
            }
            needed |= !analysis.image_handle_sources.is_empty()
                || handles::guest_constants(&analysis).next().is_some();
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
        let mut attachment_ranges = Vec::with_capacity(attachments.len());
        for attached in attachments {
            let texture = runtime
                .textures
                .get(&attached.serial.value())
                .ok_or(Error::Object(attached.serial.value()))?;
            let layout = crate::native::texture_layout::layout(&texture.desc).map_err(|error| {
                Error::Unsupported(format!("image handle attachment layout: {error:?}"))
            })?;
            attachment_ranges.push((texture.storage, layout.size));
        }
        // Resolve all attachment spans and their exact version under the same
        // catalog loan. Don't pin unrelated mappings for the entire draw.
        let catalog = runtime.pool_catalog()?;
        let mapping = catalog.mapping_generation();
        let mut backing = Vec::new();
        for &(address, size) in &attachment_ranges {
            match catalog.spans(address, size) {
                Ok(spans) => backing.extend(spans),
                Err(error) if unavailable_memory(&error) => {
                    return Ok((None, Reason::AttachmentMapping));
                }
                Err(error) => return Err(error),
            }
        }
        let attachment_version = catalog.mapping_version(&attachment_ranges)?;
        drop(catalog);
        let proof = Arc::new(Self {
            command,
            cut: (ticket, cpu),
            mapping,
            sources: sources.iter().map(|source| source.identity()).collect(),
            guest_rejection,
            attachments: backing,
            attachment_ranges,
            attachment_version,
        });
        if proof.current_cut(executor, runtime)? {
            Ok((Some(proof), Reason::Resolved))
        } else {
            Ok((None, Reason::StaleProof))
        }
    }

    pub(in crate::native::replay::native_shader) fn begin(
        &self,
        executor: &Executor,
        runtime: &Runtime,
        source: [u8; 32],
    ) -> Result<Result<Read<'_>, Reason>, Error> {
        if !self.sources.contains(&source) || !self.current_cut(executor, runtime)? {
            return Ok(Err(Reason::StaleProof));
        }
        let catalog = runtime.pool_catalog()?;
        let mapping = catalog.mapping_generation();
        if mapping != self.mapping
            && catalog.mapping_version(&self.attachment_ranges)? != self.attachment_version
        {
            return Ok(Err(Reason::AttachmentRemapped));
        }
        Ok(Ok(Read {
            proof: self,
            mapping,
        }))
    }

    fn current_cut(&self, executor: &Executor, runtime: &Runtime) -> Result<bool, Error> {
        Ok(executor.command_cursor == Some(self.command)
            && runtime
                .queued_input_revision()?
                .map(|(ticket, cpu, _, _)| (ticket, cpu))
                == Some(self.cut))
    }
}

impl Read<'_> {
    pub(in crate::native::replay::native_shader) fn current(
        &self,
        executor: &Executor,
        runtime: &Runtime,
    ) -> Result<bool, Error> {
        let mapping = runtime.pool_catalog()?.mapping_generation();
        Ok(mapping == self.mapping && self.proof.current_cut(executor, runtime)?)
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
        // CPU-owned driver, source-constant, handle and root banks are immutable
        // operation inputs, even when a stage writes guest memory. Words reads
        // those owners directly. Every guest-bank, nested-pointer or loaded
        // handle read reaches this gate and still needs the no-write proof.
        if let Some(reason) = self.proof.guest_rejection {
            return Ok(Some(reason));
        }
        let spans = match runtime.gpu_spans(range.address, range.size) {
            Ok(spans) => spans,
            Err(error) if unavailable_memory(&error) => return Ok(Some(Reason::InputMapping)),
            Err(error) => return Err(error),
        };
        let disjoint = spans.iter().all(|span| {
            self.proof.attachments.iter().all(|target| {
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
