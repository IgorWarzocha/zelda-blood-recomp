//! Retain the admitted affine directory separately from invocation root words.
use super::*;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
struct FastHash(u64);

impl Hasher for FastHash {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let v = u64::from_ne_bytes(chunk.try_into().unwrap());
            self.0 = (self.0 ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        for &b in chunks.remainder() {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(u64::from(i));
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHash>>;

#[derive(Default)]
pub(super) struct Windows {
    current: Option<Arc<Resolved>>,
    proof: MappingProof,
    rows: Rows,
    ranges: FastMap<Range, Admission>,
    data: nvn::DataPublication,
    imported: Option<(Arc<[n::MemorySpan]>, PhysicalSlice)>,
}
struct Admission {
    proof: MappingProof,
    mapped: mappings::WindowMapping,
}
pub(super) struct Resolved {
    input: Arc<[roots::Window]>,
    pub uses: nvn::PhysicalInputs,
    pub holes: Vec<nvn::MapVacancy>,
    pub spans: root_data::Spans,
    /// `Some((addr, count))` when empty or backed by a retained DMA-BUF import;
    /// `None` when the directory must be published transiently into the ReBAR slab ring.
    imported_memory: Option<(u64, u32)>,
}
pub(super) struct BoundWindows {
    pub resolved: Arc<Resolved>,
    pub memory: (u64, u32),
    pub directory_use: Option<PhysicalUse>,
}
impl Resolved {
    pub(super) fn trace_admission(&self, source: &n::Source) {
        if !platform::frame_trace::event_enabled("nvn_global_access_admitted")
            || self.input.is_empty()
        {
            return;
        }
        let spans = self.spans.get().unwrap();
        let bytes = |permission| {
            spans
                .iter()
                .filter(|span| span.access & permission != 0)
                .fold(0u64, |sum, span| sum.saturating_add(span.bytes))
        };
        platform::frame_trace::event(
            "nvn_global_access_admitted",
            format_args!(
                "source={} mapped_read_bytes={} mapped_write_bytes={} pieces={} vacancies={}",
                crate::graphics::guest_shaders::startup::hex(source.identity()),
                bytes(n::ACCESS_READ),
                bytes(n::ACCESS_WRITE),
                spans.len(),
                self.holes.len(),
            ),
        );
    }
}
impl Windows {
    pub fn bind(
        &mut self,
        input: &Arc<[roots::Window]>,
        device: &Device,
        graphics: bool,
    ) -> Result<BoundWindows, BootFault> {
        let mut work = Work::new(device);
        if let Some(current) = &self.current
            && Arc::ptr_eq(&current.input, input)
            && self
                .proof
                .current(device, current.uses.iter(), &[], &current.holes)
        {
            work.product_lends = 1;
            if let Some(memory) = current.imported_memory {
                return Ok(BoundWindows {
                    resolved: current.clone(),
                    memory,
                    directory_use: None,
                });
            }
            let spans = current.spans.get().unwrap();
            let slice = self
                .data
                .publish_rows(device, spans, |span| span.words())
                .map_err(fault)?;
            let memory = (slice.address(), spans.len() as u32);
            return Ok(BoundWindows {
                resolved: current.clone(),
                memory,
                directory_use: Some(PhysicalUse {
                    range: slice,
                    write: false,
                    read_role: nvn::PhysicalReadRole::Private,
                }),
            });
        }
        self.current = None;
        let proof = MappingProof::capture(device);
        let mut prior = std::mem::take(&mut self.ranges);
        let mut ranges = FastMap::<Range, Admission>::default();
        let mut rows = std::mem::take(&mut self.rows);
        rows.begin();
        // Canonical source windows are already disjoint, and splitting a
        // requested interval around holes preserves that order. Indexed
        // refinements that overlap still use the original precedence sweep.
        let disjoint = input.windows(2).all(|pair| {
            let first = pair[0].range;
            first
                .address
                .checked_add(first.size)
                .is_some_and(|end| end <= pair[1].range.address)
        });
        let mut uses = Vec::<PhysicalUse>::with_capacity(input.len());
        let mut holes = Vec::new();
        let mut by_range = (!disjoint).then(FastMap::default);
        let mut resolved = Vec::with_capacity(input.len());
        for window in input.iter() {
            let piece_uses = &mut work.piece_uses;
            let mut piece = |range, slice: PhysicalSlice| {
                let write = window.access & n::ACCESS_WRITE != 0;
                let physical = if let Some(by_range) = &mut by_range {
                    let index = *by_range.entry(range).or_insert_with(|| {
                        let index = uses.len();
                        *piece_uses += 1;
                        uses.push(PhysicalUse {
                            range: slice,
                            write,
                            read_role: nvn::PhysicalReadRole::Storage,
                        });
                        index
                    });
                    uses[index].write |= write;
                    uses[index].range.address()
                } else {
                    let physical = slice.address();
                    *piece_uses += 1;
                    uses.push(PhysicalUse {
                        range: slice,
                        write,
                        read_role: nvn::PhysicalReadRole::Storage,
                    });
                    physical
                };
                resolved.push(ResolvedWindow {
                    range,
                    physical,
                    access: window.access,
                });
            };
            if let Some(slice) = rows.bind(device, window.range) {
                work.row_loans += 1;
                piece(window.range, slice);
                continue;
            }
            use std::collections::hash_map::Entry;
            let mapping = match ranges.entry(window.range) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let admission = if let Some(mut old) = prior.remove(&window.range)
                        && old.proof.current_with(device, &old.mapped.holes, || {
                            old.mapped.mappings_current()
                        }) {
                        work.exact_lends += 1;
                        old
                    } else {
                        work.coverage_queries += 1;
                        Admission {
                            proof: MappingProof::capture(device),
                            mapped: mappings::WindowMapping::resolve(device, window.range)?,
                        }
                    };
                    let mapped = match admission.mapped.into_span(device) {
                        Ok((row, slice)) => {
                            rows.admit(row);
                            work.row_admissions += 1;
                            piece(window.range, slice);
                            continue;
                        }
                        Err(mapped) => mapped,
                    };
                    holes.extend_from_slice(&mapped.holes);
                    entry.insert(Admission {
                        proof: admission.proof,
                        mapped,
                    })
                }
            };
            for span in mapping
                .mapped
                .binding_spans()
                .iter()
                .filter(|span| span.current(device))
            {
                rows.admit(span.clone());
                work.row_admissions += 1;
            }
            for (range, slice) in mapping.mapped.pieces() {
                piece(range, slice.clone());
            }
        }
        let spans: Arc<[n::MemorySpan]> = if disjoint {
            resolved
                .into_iter()
                .map(|row| n::MemorySpan {
                    guest: row.range.address,
                    physical: row.physical,
                    bytes: row.range.size,
                    access: row.access,
                })
                .collect()
        } else {
            roots::disjoint(&resolved).into()
        };
        work.directory_rows = spans.len();
        let (memory, imported_memory, directory_use) = if spans.is_empty() {
            ((0, 0), Some((0, 0)), None)
        } else {
            let (slice, imported) = self.publish_directory(device, &spans, graphics)?;
            let memory = (slice.address(), spans.len() as u32);
            let dir_use = PhysicalUse {
                range: slice,
                write: false,
                read_role: nvn::PhysicalReadRole::Private,
            };
            if imported {
                uses.push(dir_use);
                (memory, Some(memory), None)
            } else {
                // Never retain a transient ReBAR slab reference inside `Resolved::uses`.
                (memory, None, Some(dir_use))
            }
        };
        self.proof = proof;
        let published = root_data::Spans::default();
        let _ = published.set(spans);
        let current = Arc::new(Resolved {
            input: input.clone(),
            uses: uses.into(),
            holes,
            spans: published,
            imported_memory,
        });
        work.product_builds = 1;
        self.current = Some(current.clone());
        self.rows = rows.finish();
        self.ranges = ranges;
        Ok(BoundWindows {
            resolved: current,
            memory,
            directory_use,
        })
    }

    fn publish_directory(
        &mut self,
        device: &Device,
        spans: &Arc<[n::MemorySpan]>,
        graphics: bool,
    ) -> Result<(PhysicalSlice, bool), BootFault> {
        #[cfg(target_os = "linux")]
        if graphics && device.imports_readonly_storage() {
            let bytes = spans.len() * (std::mem::size_of::<u32>() * n::MEMORY_SPAN_WORDS);
            if let Some((prior, slice)) = &self.imported
                && prior.as_ref() == spans.as_ref()
                && device.owns_physical(slice)
            {
                return Ok((slice.clone(), true));
            }
            // Replace the original affine directory allocation, not the
            // separately ordered guest payload addressed by its entries.
            match device.import_readonly_storage(bytes, |out| {
                for (dst, word) in out
                    .chunks_exact_mut(4)
                    .zip(spans.iter().flat_map(|span| span.words()))
                {
                    dst.copy_from_slice(&word.to_le_bytes());
                }
                Ok(())
            }) {
                Ok(slice) => {
                    self.imported = Some((spans.clone(), slice.clone()));
                    return Ok((slice, true));
                }
                Err(error @ nvn::Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) => {
                    return Err(fault(error));
                }
                Err(error) => {
                    static FIRST: std::sync::Once = std::sync::Once::new();
                    FIRST.call_once(|| {
                        eprintln!("nvn.dma_buf_storage_directory resident_fallback={error:?}")
                    });
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = graphics;
        self.imported = None;
        let slice = self
            .data
            .publish_rows(device, spans, |span| span.words())
            .map_err(fault)?;
        Ok((slice, false))
    }
}

/// Retain native row geometry only while this window product consumes it.
#[derive(Default)]
struct Rows(Vec<Row>);
struct Row {
    binding: nvn::BindingSpan,
    used: bool,
    furthest: usize,
}

impl Rows {
    fn begin(&mut self) {
        for row in &mut self.0 {
            row.used = false;
        }
        self.repair(0);
    }

    fn bind(&mut self, device: &Device, range: Range) -> Option<PhysicalSlice> {
        let requested_end = range.address.checked_add(range.size)?;
        if range.size == 0 {
            return None;
        }
        loop {
            let end = self
                .0
                .partition_point(|row| row.binding.start() <= range.address);
            let index = self.0.get(end.checked_sub(1)?)?.furthest;
            let row = &mut self.0[index];
            if row.binding.end() < requested_end {
                return None;
            }
            if let Some(slice) = row.binding.bind(device, range.address, range.size) {
                row.used = true;
                return Some(slice);
            }
            // Bounds already fit. This exact owner was revoked or absent at
            // the consumer's cut. Reopen it without walking unrelated spans.
            self.0.remove(index);
            self.repair(index);
        }
    }

    fn admit(&mut self, binding: nvn::BindingSpan) {
        let start = binding.start();
        let row = Row {
            binding,
            used: true,
            furthest: 0,
        };
        let index = match self
            .0
            .binary_search_by_key(&start, |row| row.binding.start())
        {
            Ok(index) => {
                self.0[index] = row;
                index
            }
            Err(index) => {
                self.0.insert(index, row);
                index
            }
        };
        self.repair(index);
    }

    // Overlapping affine runs can start inside a longer original run. Keep
    // the longest eligible end directly, without scanning earlier candidates.
    fn repair(&mut self, start: usize) {
        let mut furthest = if start == 0 {
            0
        } else {
            self.0[start - 1].furthest
        };
        for index in start..self.0.len() {
            if self.0[index].binding.end() > self.0[furthest].binding.end() {
                furthest = index;
            }
            self.0[index].furthest = furthest;
        }
    }

    fn finish(mut self) -> Self {
        self.0.retain(|row| row.used);
        self
    }
}

/// Accumulate actual work with this metadata worker's preparation counters.
struct Work<'a> {
    device: &'a Device,
    product_lends: usize,
    product_builds: usize,
    row_loans: usize,
    coverage_queries: usize,
    exact_lends: usize,
    row_admissions: usize,
    piece_uses: usize,
    directory_rows: usize,
}
impl<'a> Work<'a> {
    fn new(device: &'a Device) -> Self {
        Self {
            device,
            product_lends: 0,
            product_builds: 0,
            row_loans: 0,
            coverage_queries: 0,
            exact_lends: 0,
            row_admissions: 0,
            piece_uses: 0,
            directory_rows: 0,
        }
    }
}
impl Drop for Work<'_> {
    fn drop(&mut self) {
        self.device.window_work([
            self.product_lends,
            self.product_builds,
            self.row_loans,
            self.coverage_queries,
            self.exact_lends,
            self.row_admissions,
            self.piece_uses,
            self.directory_rows,
        ]);
    }
}

#[derive(Default)]
pub(super) struct Hints {
    windows: std::sync::Weak<Resolved>,
    input: Option<Arc<[Option<u64>]>>,
    data: nvn::DataPublication,
    spans: Option<Arc<[n::MemorySpan]>>,
}
impl Hints {
    pub fn spans(&self) -> Option<Arc<[n::MemorySpan]>> {
        self.spans.clone()
    }

    pub fn bind(
        &mut self,
        windows: &Arc<Resolved>,
        input: &Arc<[Option<u64>]>,
        device: &Device,
    ) -> Result<(u64, u32, Option<PhysicalUse>), BootFault> {
        if self.windows.as_ptr() != Arc::as_ptr(windows)
            || !self
                .input
                .as_ref()
                .is_some_and(|prior| Arc::ptr_eq(prior, input))
        {
            let spans = roots::hint_spans(input, windows.spans.get().unwrap());
            self.spans = (!spans.is_empty()).then(|| spans.into());
            self.windows = Arc::downgrade(windows);
            self.input = Some(input.clone());
        }
        let Some(spans) = &self.spans else {
            return Ok((0, 0, None));
        };
        let range = self
            .data
            .publish_rows(device, spans, |span| span.words())
            .map_err(fault)?;
        let address = range.address();
        let count = spans.len() as u32;
        Ok((
            address,
            count,
            Some(PhysicalUse {
                range,
                write: false,
                read_role: nvn::PhysicalReadRole::Private,
            }),
        ))
    }
}
