//! Admit words in their original order; combine only adjacent non-mutating reads.
use super::{batch::Key, *};

const MAX_WORDS: usize = 64;

struct Word {
    range: Range,
    span: Span,
    binding: (u64, u64, u64),
    coverage: [u64; 3],
    pool: (u64, u64),
    version: u64,
}

struct Request {
    command: Command,
    caller: Caller,
    selected: bool,
    traced: bool,
    words: Vec<Word>,
    blocked: Option<ReplayEpoch>,
}

impl Executor {
    pub(in crate::native::replay) fn request_native_pointer_reads(
        &mut self,
        runtime: &Runtime,
        caller: Caller,
        source: [u8; 32],
        mut ranges: Vec<Range>,
        transients: &mut Vec<u64>,
    ) -> Result<(), Error> {
        let Some(command) = self.command_cursor.filter(|_| !ranges.is_empty()) else {
            return Ok(());
        };
        let mut request = Request {
            command,
            caller,
            selected: crate::native::asynchronous::root_receipt::selected(source),
            traced: self
                .native_pointer_reads
                .trace
                .as_mut()
                .is_some_and(|trace| trace.get_mut().selected(command)),
            words: Vec::new(),
            blocked: None,
        };
        ranges.sort_unstable_by_key(|range| key(*range));
        ranges.dedup_by_key(|range| key(*range));
        for range in ranges {
            if let Err(error) = request.admit(self, runtime, range, transients) {
                // Even a later suspension preserves this successful prefix.
                if !error.renderer_failure() {
                    request.flush(self, runtime)?;
                }
                return Err(error);
            }
        }
        request.flush(self, runtime)?;
        if let Some(epoch) = request.blocked {
            let reads = &self.native_pointer_reads;
            if reads.requested.is_power_of_two() {
                eprintln!(
                    "nvn: ordered native pointer readbacks requested={} resolved={} command={command:?} epoch={}; exact queued/GPU scalar bytes, consumer not issued",
                    reads.requested, reads.resolved, epoch.0
                );
            }
            return Err(Error::blocked_on_replay(epoch));
        }
        Ok(())
    }
}

fn key(range: Range) -> Key {
    (range.address, range.size)
}

impl Request {
    fn admit(
        &mut self,
        executor: &mut Executor,
        runtime: &Runtime,
        range: Range,
        transients: &mut Vec<u64>,
    ) -> Result<(), Error> {
        if !matches!(range.size, 4 | 8) {
            return Err(Error::Argument.context("ordered scalar width"));
        }
        if let Some(word) = executor
            .native_pointer_reads
            .commands
            .get_mut()
            .get(&self.command)
            .and_then(|reads| reads.get(&key(range)))
            .filter(|word| word.bytes.is_none())
        {
            let epoch = word.epoch;
            self.flush(executor, runtime)?;
            self.blocked = Some(epoch);
            return Ok(());
        }
        let (span, mapping, pool) = {
            let catalog = runtime.pool_catalog()?;
            let resolved = catalog
                .resolve_range(range.address, range.size)
                .and_then(|range| match range.single_span() {
                    Some(span) => Ok(Some(span)),
                    None => range.spans().map(|spans| match spans.as_slice() {
                        [span] => Some(*span),
                        _ => None,
                    }),
                });
            let span = match resolved {
                Ok(Some(span)) => span,
                _ => {
                    if self.selected {
                        eprintln!(
                            "nvn: selected ordered scalar source command={:?} address={:#x} bytes={} outcome=not-one-backing-span resolution={resolved:?}",
                            self.command, range.address, range.size,
                        );
                    }
                    return Ok(());
                }
            };
            let (_, pool) = catalog.find(range.address)?;
            (span, catalog.mapping_generation(), pool)
        };
        if range.address == 0 {
            return Err(Error::Unsupported("unbound buffer descriptor".into()));
        }
        // Image admission can record a conversion across a whole allocation.
        // Flush before it (or before any queued source seed), not after it.
        let bridge = executor
            .texture_residents
            .overlapping(&[span])
            .next()
            .is_some();
        if bridge {
            self.flush(executor, runtime)?;
        }
        let binding = executor.range_span(runtime, span)?;
        let mapped = Some((mapping, span));
        let (available, coverage, inputs) =
            executor.queued_candidate_coverage(runtime, range, mapped)?;
        if runtime.pool_catalog()?.mapping_generation() != mapping {
            // Neither the old admitted owner nor a new logical mapping can
            // supply proof for the other's queued source. Retry before issue.
            return Err(Error::blocked_on_replay(runtime.active_replay_epoch()?));
        }
        if !available {
            executor.native_pointer_reads.unavailable += 1;
            let count = executor.native_pointer_reads.unavailable;
            if self.selected || count <= 8 || count.is_power_of_two() {
                let native_sources = executor
                    .pools
                    .by_id(binding.0)
                    .ok_or(Error::Object(binding.0))?
                    .shadow
                    .packet_source_facts(runtime, binding.1, binding.2)?;
                let cut = runtime.queued_native_input_cut()?.map(|cut| cut.key());
                let command = self.command;
                eprintln!(
                    "nvn: ordered native pointer source unavailable count={count} command={command:?} address={:#x} bytes={} backing={} offset={:#x} native_binding={binding:?} queued_cpu_retired_copy_gpu_hole_bytes={coverage:?} cut={cut:?} packet_native_sources={native_sources:?}; no complete exact queued CPU/live GPU/checked retired-output coverage, read not issued",
                    range.address, range.size, span.serial, span.offset,
                );
                diagnostics::unavailable(executor, runtime, command, range, span, binding);
            }
            return Ok(());
        }
        let seeds = !inputs.is_empty();
        if seeds {
            self.flush(executor, runtime)?;
        }
        let binding = executor.seed_pool_inputs(runtime, binding, inputs, transients)?;
        let version = runtime.native_content_version(span.serial, span.offset, span.size)?;
        self.words.push(Word {
            range,
            span,
            binding,
            coverage,
            pool: (pool.serial, pool.generation),
            version,
        });
        if bridge || seeds || self.words.len() == MAX_WORDS {
            self.flush(executor, runtime)?;
        }
        Ok(())
    }

    fn flush(&mut self, executor: &mut Executor, runtime: &Runtime) -> Result<(), Error> {
        if self.words.is_empty() {
            return Ok(());
        }
        let buffers: Vec<_> = self
            .words
            .iter()
            .map(|word| vk::BufferReadback {
                buffer: word.binding.0,
                offset: word.binding.1,
                size: word.range.size,
            })
            .collect();
        let epoch = runtime.active_replay_epoch()?;
        // Renderer admission keeps this packet and CPU-acquire cut active
        // throughout the request; capture one identity for the whole cohort.
        let cut = runtime
            .queued_native_input_cut()?
            .map(|cut| cut.key())
            .ok_or(Error::Argument)?;
        let ticket = executor
            .gpu
            .record_buffer_readbacks(&buffers)
            .map_err(Error::Renderer)?;
        let recorded = ticket.recorded();
        let event = platform::frame_trace::event_enabled("ordered_scalar_readback");
        let (queue, submission, cursor) = self.command;
        let caller = self.caller;
        let command = self.command;
        let batch_words = self.words.len();
        let reads = &mut executor.native_pointer_reads;
        let words = reads.commands.get_mut().entry(command).or_default();
        let mut keys = Vec::with_capacity(batch_words);
        for word in self.words.drain(..) {
            let Word {
                range,
                span,
                binding,
                coverage,
                pool,
                version,
            } = word;
            if event {
                let covering_writer = runtime.scalar_writer_class(span);
                platform::frame_trace::event(
                    "ordered_scalar_readback",
                    format_args!(
                        "queue={queue} submission={submission} cursor={cursor} caller={caller:?} epoch={} size={} backing={} offset={} version={version} binding={binding:?} coverage={coverage:?} recorded={recorded:?} batch_words={batch_words} covering_writer={covering_writer:?}",
                        epoch.0, range.size, span.serial, span.offset,
                    ),
                );
            }
            let key = key(range);
            keys.push(key);
            words.insert(
                key,
                Read {
                    cut,
                    address: range.address,
                    span,
                    pool_serial: pool.0,
                    generation: pool.1,
                    version,
                    copies: None,
                    epoch,
                    pending: Some(recorded),
                    bytes: None,
                    relocated: false,
                    issued: Cell::new(
                        self.traced.then_some(trace::Issued {
                            caller,
                            gpu_only_buffer: (coverage == [0, 0, range.size]
                                && binding.1 == span.offset
                                && binding.2 == span.size)
                                .then_some(binding.0),
                        }),
                    ),
                },
            );
            reads.requested += 1;
            if self.selected || reads.requested.is_power_of_two() {
                eprintln!(
                    "nvn: ordered native pointer source admitted command={command:?} address={:#x} bytes={} backing={} offset={:#x} version={version} native_binding={binding:?} queued_cpu_retired_copy_gpu_hole_bytes={coverage:?}; exact queued copy/producer coverage, immutable readback recorded before consumer",
                    range.address, range.size, span.serial, span.offset,
                );
            }
        }
        reads
            .batches
            .push(batch::Batch::new(command, epoch, keys, ticket));
        self.blocked = Some(epoch);
        Ok(())
    }
}
