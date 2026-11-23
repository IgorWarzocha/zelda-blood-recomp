//! Retain the admitted affine directory separately from invocation root words.
use super::*;

#[derive(Default)]
pub(super) struct Windows {
    current: Option<Arc<Resolved>>,
    proof: MappingProof,
    data: nvn::DataPublication,
}
pub(super) struct Resolved {
    input: Vec<roots::Window>,
    pub uses: Vec<PhysicalUse>,
    pub holes: Vec<nvn::MapVacancy>,
    pub spans: root_data::Spans,
    pub memory: (u64, u32),
}
impl Windows {
    pub fn retained(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|current| current.memory.1 == 0 || self.data.retained())
    }
    pub fn bind(
        &mut self,
        input: &[roots::Window],
        device: &mut Device,
    ) -> Result<Arc<Resolved>, BootFault> {
        if let Some(current) = &self.current
            && current.input == input
            && self.proof.current(device)
        {
            return Ok(current.clone());
        }
        self.current = None;
        let mut uses = Vec::new();
        let mut holes = Vec::new();
        let mut by_range = HashMap::new();
        let mut resolved = Vec::new();
        for window in input {
            for (range, index) in resident_uses(
                device,
                &mut by_range,
                &mut uses,
                window.range,
                window.access & n::ACCESS_WRITE != 0,
                &mut holes,
            )? {
                resolved.push(ResolvedWindow {
                    range,
                    physical: uses[index].range.address(),
                    access: window.access,
                });
            }
        }
        let spans: Arc<[n::MemorySpan]> = roots::disjoint(&resolved).into();
        let memory = if spans.is_empty() {
            (0, 0)
        } else {
            let bytes = spans.len() * n::MEMORY_SPAN_WORDS * 4;
            let slice = self
                .data
                .publish(
                    device,
                    bytes,
                    spans
                        .iter()
                        .copied()
                        .flat_map(n::MemorySpan::words)
                        .enumerate()
                        .map(|(i, word)| ((i * 4) as u32, word)),
                )
                .map_err(fault)?;
            let memory = (slice.address(), spans.len() as u32);
            uses.push(PhysicalUse {
                range: slice,
                write: false,
            });
            memory
        };
        self.proof = MappingProof::capture(device, &uses, &[], &holes);
        let published = root_data::Spans::default();
        let _ = published.set(spans);
        let current = Arc::new(Resolved {
            input: input.to_vec(),
            uses,
            holes,
            spans: published,
            memory,
        });
        if memory.1 == 0 || self.data.retained() {
            self.current = Some(current.clone());
        }
        Ok(current)
    }
}

#[derive(Default)]
pub(super) struct Hints {
    windows: std::sync::Weak<Resolved>,
    input: Vec<Option<u64>>,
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
        input: &[Option<u64>],
        device: &Device,
    ) -> Result<(u64, u32, Option<PhysicalUse>), BootFault> {
        if self.windows.as_ptr() != Arc::as_ptr(windows) || self.input != input {
            self.current = None;
            let spans = roots::hint_spans(input, windows.spans.get().unwrap());
            self.count = spans.len() as u32;
            if !spans.is_empty() {
                self.current = Some(
                    self.data
                        .publish(
                            device,
                            spans.len() * n::MEMORY_SPAN_WORDS * 4,
                            spans
                                .iter()
                                .copied()
                                .flat_map(n::MemorySpan::words)
                                .enumerate()
                                .map(|(i, word)| ((i * 4) as u32, word)),
                        )
                        .map_err(fault)?,
                );
            }
            self.windows = Arc::downgrade(windows);
            self.input = input.to_vec();
        }
        let result = self.current.as_ref().map_or((0, 0, None), |slice| {
            (
                slice.address(),
                self.count,
                Some(PhysicalUse {
                    range: slice.clone(),
                    write: false,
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
