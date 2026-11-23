//! Retain the admitted affine directory separately from invocation root words.
use super::*;

#[derive(Default)]
pub(super) struct Windows {
    current: Option<Arc<Resolved>>,
    proof: MappingProof,
    ranges: HashMap<Range, Admission>,
    data: nvn::DataPublication,
    imported: Option<(Arc<[n::MemorySpan]>, PhysicalSlice)>,
}
struct Admission {
    proof: MappingProof,
    mapped: mappings::WindowMapping,
}
pub(super) struct Resolved {
    input: Arc<[roots::Window]>,
    pub uses: Vec<PhysicalUse>,
    pub holes: Vec<nvn::MapVacancy>,
    pub spans: root_data::Spans,
    pub memory: (u64, u32),
}
impl Windows {
    pub fn retained(&self) -> bool {
        self.current.as_ref().is_some_and(|current| {
            current.memory.1 == 0 || self.imported.is_some() || self.data.retained()
        })
    }
    pub fn bind(
        &mut self,
        input: &Arc<[roots::Window]>,
        device: &mut Device,
        graphics: bool,
    ) -> Result<Arc<Resolved>, BootFault> {
        if let Some(current) = &self.current
            && Arc::ptr_eq(&current.input, input)
            && self
                .proof
                .current(device, &current.uses, &[], &current.holes)
        {
            return Ok(current.clone());
        }
        self.current = None;
        let proof = MappingProof::capture(device);
        let mut prior = std::mem::take(&mut self.ranges);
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
        let mut uses = Vec::<PhysicalUse>::new();
        let mut holes = Vec::new();
        let mut by_range = HashMap::new();
        let mut resolved = Vec::new();
        for window in input.iter() {
            use std::collections::hash_map::Entry;
            let mapping = match self.ranges.entry(window.range) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let admission = if let Some(mut old) = prior.remove(&window.range)
                        && old.proof.current_with(device, &old.mapped.holes, || {
                            old.mapped.mappings_current()
                        }) {
                        old
                    } else {
                        Admission {
                            proof: MappingProof::capture(device),
                            mapped: mappings::WindowMapping::resolve(device, window.range)?,
                        }
                    };
                    holes.extend_from_slice(&admission.mapped.holes);
                    entry.insert(admission)
                }
            };
            let write = window.access & n::ACCESS_WRITE != 0;
            for (range, slice) in mapping.mapped.pieces() {
                let physical = if disjoint {
                    uses.push(PhysicalUse {
                        range: slice.clone(),
                        write,
                        read_role: nvn::PhysicalReadRole::Storage,
                    });
                    slice.address()
                } else {
                    let index = *by_range.entry(range).or_insert_with(|| {
                        let index = uses.len();
                        uses.push(PhysicalUse {
                            range: slice.clone(),
                            write,
                            read_role: nvn::PhysicalReadRole::Storage,
                        });
                        index
                    });
                    uses[index].write |= write;
                    uses[index].range.address()
                };
                resolved.push(ResolvedWindow {
                    range,
                    physical,
                    access: window.access,
                });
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
        let memory = if spans.is_empty() {
            (0, 0)
        } else {
            let slice = self.publish_directory(device, &spans, graphics)?;
            let memory = (slice.address(), spans.len() as u32);
            uses.push(PhysicalUse {
                range: slice,
                write: false,
                read_role: nvn::PhysicalReadRole::Private,
            });
            memory
        };
        self.proof = proof;
        let published = root_data::Spans::default();
        let _ = published.set(spans);
        let current = Arc::new(Resolved {
            input: input.clone(),
            uses,
            holes,
            spans: published,
            memory,
        });
        if memory.1 == 0 || self.imported.is_some() || self.data.retained() {
            self.current = Some(current.clone());
        } else {
            self.ranges.clear();
        }
        Ok(current)
    }

    fn publish_directory(
        &mut self,
        device: &Device,
        spans: &Arc<[n::MemorySpan]>,
        graphics: bool,
    ) -> Result<PhysicalSlice, BootFault> {
        #[cfg(target_os = "linux")]
        if graphics && device.imports_readonly_storage() {
            let bytes = spans.len() * (std::mem::size_of::<u32>() * n::MEMORY_SPAN_WORDS);
            if let Some((prior, slice)) = &self.imported
                && prior.as_ref() == spans.as_ref()
                && device.owns_physical(slice)
            {
                return Ok(slice.clone());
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
                    return Ok(slice);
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
        self.data
            .publish_rows(device, spans, |span| span.words())
            .map_err(fault)
    }
}

#[derive(Default)]
pub(super) struct Hints {
    windows: std::sync::Weak<Resolved>,
    input: Option<Arc<[Option<u64>]>>,
    data: nvn::DataPublication,
    current: Option<PhysicalSlice>,
    count: u32,
}
impl Hints {
    pub fn retained(&self) -> bool {
        self.count == 0 || self.data.retained()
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
            self.current = None;
            let spans = roots::hint_spans(input, windows.spans.get().unwrap());
            self.count = spans.len() as u32;
            if !spans.is_empty() {
                self.current = Some(
                    self.data
                        .publish_rows(device, &spans, |span| span.words())
                        .map_err(fault)?,
                );
            }
            self.windows = Arc::downgrade(windows);
            self.input = Some(input.clone());
        }
        let result = self.current.as_ref().map_or((0, 0, None), |slice| {
            (
                slice.address(),
                self.count,
                Some(PhysicalUse {
                    range: slice.clone(),
                    write: false,
                    read_role: nvn::PhysicalReadRole::Private,
                }),
            )
        });
        if self.count != 0 && !self.data.retained() {
            self.current = None;
            self.windows = std::sync::Weak::new();
        }
        Ok(result)
    }
}
