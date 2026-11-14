//! Immutable register runs contain no resource admission or guest memory reads.
use crate::record::*;
mod graphics;
pub(crate) use graphics::Graphics;

const MAX_COMMANDS: usize = 64;

pub(crate) struct Buffer {
    pub storage: bool,
    pub stage: usize,
    pub slot: usize,
    pub range: BufferRange,
}

pub(crate) struct Words<T> {
    pub group: u8,
    pub table: usize,
    pub first: usize,
    pub values: Box<[T]>,
}

#[derive(Default)]
pub(crate) struct Registers {
    pub buffers: Box<[Buffer]>,
    pub roots: Box<[Words<u32>]>,
    pub handles: Box<[Words<u64>]>,
    pub pools: [Option<DescriptorPoolRef>; 2],
    pub graphics: Option<Box<Graphics>>,
}

pub(super) struct Run {
    pub commands: usize,
    pub operation: &'static str,
    pub registers: Registers,
}

struct Builder {
    buffers: Vec<Buffer>,
    buffer_slots: [usize; 8 * 34],
    roots: [Vec<Option<u32>>; 16],
    handles: [Vec<Option<u64>>; 24],
    pools: [Option<DescriptorPoolRef>; 2],
    graphics: Option<Box<Graphics>>,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            buffers: Vec::new(),
            buffer_slots: [usize::MAX; 8 * 34],
            roots: std::array::from_fn(|_| Vec::new()),
            handles: std::array::from_fn(|_| Vec::new()),
            pools: [None; 2],
            graphics: None,
        }
    }
}

pub(crate) fn buffer_slot(binding: &BindBuffer, storage: bool) -> Option<(usize, usize)> {
    let stage = usize::try_from(binding.stage).ok().filter(|&s| s < 8)?;
    let slot = usize::try_from(binding.index)
        .ok()
        .filter(|&s| s < if storage { 16 } else { 18 })?;
    Some((stage, slot))
}

pub(crate) fn handle_range(
    binding: &BindHandles,
    image: bool,
) -> Option<(usize, std::ops::Range<usize>)> {
    let (stage, first, count) = handle_slots(binding)?;
    let end = first.checked_add(count)?;
    (end <= if image { 32 } else { 128 }).then_some((stage, first..end))
}

pub(crate) fn handle_slots(binding: &BindHandles) -> Option<(usize, usize, usize)> {
    let stage = usize::try_from(binding.stage).ok().filter(|&s| s < 8)?;
    let first = usize::try_from(binding.first).ok()?;
    let count = usize::try_from(binding.count).ok().filter(|&n| n <= 32)?;
    Some((stage, first, count))
}

impl Builder {
    fn push(&mut self, body: &Body) -> Option<()> {
        match body {
            Body::BindUbo(binding) | Body::BindSsbo(binding) => {
                let storage = matches!(body, Body::BindSsbo(_));
                let (stage, slot) = buffer_slot(binding, storage)?;
                let range = BufferRange {
                    address: binding.address,
                    size: binding.size,
                };
                let destination = stage * 34 + if storage { 18 + slot } else { slot };
                let index = self.buffer_slots[destination];
                if index == usize::MAX {
                    self.buffer_slots[destination] = self.buffers.len();
                    self.buffers.push(Buffer {
                        storage,
                        stage,
                        slot,
                        range,
                    });
                } else {
                    self.buffers[index].range = range;
                }
            }
            Body::PushConst(push) => {
                // Deferred values are invocation patches, never published code.
                let Operand::Immediate(words) = &push.words else {
                    return None;
                };
                let target = super::actions::root_target(push)?;
                write(
                    &mut self.roots,
                    u8::from(target.compute),
                    target.table,
                    target.first,
                    &words[..target.count],
                );
            }
            Body::BindTex(binding) | Body::BindImg(binding) | Body::BindSamp(binding) => {
                let image = matches!(body, Body::BindImg(_));
                let (stage, range) = handle_range(binding, image)?;
                let Operand::Immediate(handles) = &binding.handles else {
                    return None;
                };
                let group = if image {
                    2
                } else if matches!(body, Body::BindSamp(_)) {
                    1
                } else {
                    0
                };
                write(
                    &mut self.handles,
                    group,
                    stage,
                    range.start,
                    &handles[..range.len()],
                );
            }
            Body::SetTexPool(pool) => self.pools[0] = Some(pool.pool),
            Body::SetSampPool(pool) => self.pools[1] = Some(pool.pool),
            _ => {
                if !Graphics::supports(body) {
                    return None;
                }
                let graphics = self.graphics.get_or_insert_with(Default::default);
                // Invalid stable scalars remain an ordinary command at their
                // exact cursor. No failed push mutates the preceding patch.
                if !graphics.push(body).ok()? {
                    return None;
                }
            }
        }
        Some(())
    }

    fn finish(self) -> Registers {
        Registers {
            buffers: self.buffers.into(),
            roots: pack(self.roots),
            handles: pack(self.handles),
            pools: self.pools,
            graphics: self.graphics,
        }
    }
}

fn write<T: Copy>(
    tables: &mut [Vec<Option<T>>],
    group: u8,
    table: usize,
    first: usize,
    values: &[T],
) {
    if values.is_empty() {
        return;
    }
    let words = &mut tables[usize::from(group) * 8 + table];
    words.resize(words.len().max(first + values.len()), None);
    for (word, &value) in words[first..].iter_mut().zip(values) {
        *word = Some(value);
    }
}

fn pack<T, const N: usize>(tables: [Vec<Option<T>>; N]) -> Box<[Words<T>]> {
    let mut result: Vec<Words<T>> = Vec::new();
    for (index, values) in tables.into_iter().enumerate() {
        let (group, table) = ((index / 8) as u8, index % 8);
        let mut first = 0;
        let mut words = Vec::new();
        for (slot, value) in values.into_iter().enumerate() {
            if let Some(value) = value {
                if words.is_empty() {
                    first = slot;
                }
                words.push(value);
            } else if !words.is_empty() {
                result.push(Words {
                    group,
                    table,
                    first,
                    values: std::mem::take(&mut words).into(),
                });
            }
        }
        if !words.is_empty() {
            result.push(Words {
                group,
                table,
                first,
                values: words.into(),
            });
        }
    }
    result.into()
}

pub(super) fn compile_at(records: &[Body], replay: &[usize], first: usize) -> Option<Box<Run>> {
    let body = records.get(*replay.get(first)?)?;
    if !matches!(
        body,
        Body::BindUbo(_)
            | Body::BindSsbo(_)
            | Body::PushConst(_)
            | Body::BindTex(_)
            | Body::BindImg(_)
            | Body::BindSamp(_)
            | Body::SetTexPool(_)
            | Body::SetSampPool(_)
    ) && !Graphics::supports(body)
    {
        return None;
    }
    let mut builder = Builder::default();
    let mut end = first;
    while end < replay.len().min(first + MAX_COMMANDS)
        && builder.push(&records[replay[end]]).is_some()
    {
        end += 1;
    }
    (end != first).then(|| {
        Box::new(Run {
            commands: end - first,
            operation: records[replay[end - 1]].op().name(),
            registers: builder.finish(),
        })
    })
}
