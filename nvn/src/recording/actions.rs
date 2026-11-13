//! Version-owned preparation instructions. Invalid scalars fail at apply, not publish.
use crate::record::*;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(crate) struct RootTarget {
    pub compute: bool,
    pub table: usize,
    pub first: usize,
    pub count: usize,
}

pub(crate) enum PreparationAction {
    Program {
        serial: u64,
        stages: Option<u8>,
    },
    Buffer {
        storage: bool,
        slot: Option<(usize, usize)>,
        range: BufferRange,
    },
    Root {
        cursor: usize,
        target: Option<RootTarget>,
    },
    Attributes {
        valid_slots: bool,
        streams: Option<u16>,
    },
    Vertices {
        slots: Option<Range<usize>>,
        values: Box<[BufferRange; 16]>,
    },
    Stride {
        original: CopyStride,
        decoded: Option<(usize, u64)>,
    },
    Transfer(CopyBufferToTexture),
    Fixed(Option<BufferRange>),
    MeshIndirect {
        draw: DrawMeshIndirect,
        stride: Option<u64>,
    },
    FetchVertices,
    Consumer {
        cursor: usize,
        groups: Option<[u32; 3]>,
        stages: &'static [usize],
        storage: Option<bool>,
    },
}

fn slots(first: i32, count: i32, limit: usize) -> Option<Range<usize>> {
    let first = usize::try_from(first).ok()?;
    let end = first.checked_add(usize::try_from(count).ok()?)?;
    (end <= limit).then_some(first..end)
}
fn stride(kind: i32) -> Option<u64> {
    match kind {
        0 => Some(1),
        1 => Some(2),
        2 => Some(4),
        _ => None,
    }
}
fn range(address: GuestAddr, size: u64) -> BufferRange {
    BufferRange { address, size }
}

impl PreparationAction {
    pub(super) fn compile(body: &Body, cursor: usize, out: &mut Vec<Self>) {
        use PreparationAction::*;
        let consumer = |out: &mut Vec<Self>, stages, storage| {
            out.push(Consumer {
                cursor,
                groups: None,
                stages,
                storage,
            })
        };
        match body {
            Body::BindProgram(b) => out.push(Program {
                serial: b.program.value(),
                stages: u8::try_from(b.stages).ok(),
            }),
            Body::BindUbo(b) | Body::BindSsbo(b) => {
                let storage = matches!(body, Body::BindSsbo(_));
                let slot = usize::try_from(b.stage).ok().filter(|&s| s < 8).zip(
                    usize::try_from(b.index)
                        .ok()
                        .filter(|&i| i < if storage { 16 } else { 18 }),
                );
                out.push(Buffer {
                    storage,
                    slot,
                    range: BufferRange {
                        address: b.address,
                        size: b.size,
                    },
                });
            }
            Body::PushConst(p) => {
                let target = (|| {
                    if p.offset < 0 || p.bytes < 0 || p.offset % 4 != 0 || p.bytes % 4 != 0 {
                        return None;
                    }
                    let table = usize::try_from(p.table).ok().filter(|&t| t < 8)?;
                    let first = p.offset as usize / 4;
                    let count = p.bytes as usize / 4;
                    (first.checked_add(count)? <= 64).then_some(RootTarget {
                        compute: p.compute,
                        table,
                        first,
                        count,
                    })
                })();
                out.push(Root { cursor, target });
            }
            Body::BindVattr(b) => {
                let selected = slots(b.first, b.count, 16);
                let streams = selected.as_ref().and_then(|selected| {
                    let mut streams = 0u16;
                    for &attribute in &b.state[..selected.len()] {
                        if attribute & 255 == 0 {
                            continue;
                        }
                        let stream = attribute >> 27;
                        if stream >= 16 {
                            return None;
                        }
                        streams |= 1 << stream;
                    }
                    Some(streams)
                });
                out.push(Attributes {
                    valid_slots: selected.is_some(),
                    streams,
                });
            }
            Body::BindVbuf(b) => out.push(Vertices {
                slots: slots(b.first, b.count, 16),
                values: Box::new(b.ranges),
            }),
            Body::CopyStride(s) => out.push(Stride {
                original: *s,
                decoded: usize::try_from(s.image)
                    .ok()
                    .filter(|&i| i < 2)
                    .zip(u64::try_from(s.stride).ok()),
            }),
            Body::CopyB2T(c) => out.push(Transfer(*c)),
            Body::Draw(d) => {
                if d.count > 0 {
                    out.push(FetchVertices);
                }
                consumer(out, &[0, 1, 2, 3, 4], (d.count > 0).then_some(false));
            }
            Body::DrawIdx(d) => {
                if d.count > 0 {
                    out.push(Fixed(
                        stride(d.index_type)
                            .and_then(|s| (d.count as u64).checked_mul(s))
                            .map(|size| range(d.index_buffer, size)),
                    ));
                    out.push(FetchVertices);
                }
                consumer(out, &[0, 1, 2, 3, 4], (d.count > 0).then_some(false));
            }
            Body::DrawIdxInd(d) => {
                out.push(Fixed(Some(range(d.indirect, 20))));
                out.push(Fixed(
                    stride(d.index_type).map(|_| range(d.index_buffer, 0)),
                ));
                out.push(FetchVertices);
                consumer(out, &[0, 1, 2, 3, 4], Some(false));
            }
            Body::Dispatch(d) => {
                let valid = d.x > 0 && d.y > 0 && d.z > 0;
                out.push(Consumer {
                    cursor,
                    groups: valid.then_some([d.x as u32, d.y as u32, d.z as u32]),
                    stages: &[5],
                    storage: valid.then_some(true),
                });
            }
            Body::DispatchInd(d) => {
                out.push(Fixed(Some(range(d.indirect, 12))));
                consumer(out, &[5], Some(true));
            }
            Body::DrawMesh(_) => consumer(out, &[1, 6, 7], Some(false)),
            Body::DrawMeshInd(d) => {
                if d.max_draws > 0 {
                    let bytes = if d.is_3d { 12 } else { 16 };
                    let stride = if d.stride <= 0 {
                        Some(bytes)
                    } else {
                        let stride = d.stride as u64;
                        (stride >= bytes && stride % 4 == 0).then_some(stride)
                    };
                    out.push(MeshIndirect { draw: *d, stride });
                }
                consumer(out, &[1, 6, 7], Some(false));
            }
            _ => (),
        }
    }
}
