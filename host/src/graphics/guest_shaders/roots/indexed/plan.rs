//! Immutable pointer-table shapes and consumer extents; no byte observations.
use super::*;

#[derive(Clone)]
pub(in crate::graphics::guest_shaders) struct Tables(
    pub(super) Vec<((u8, u64, u32, u32), Consumers)>,
);

pub(in crate::graphics::guest_shaders) fn plan(
    analysis: &n::Analysis,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    program: &n::ScalarProgram,
) -> Tables {
    let mut tables = BTreeMap::<(u8, u64, u32, u32), BTreeSet<(Vec<i32>, u32, Extent)>>::new();
    let origins = analysis
        .global_roots
        .iter()
        .map(|r| (r.bank, r.byte, u32::MAX, r.access, r.path, &r.extent))
        .chain(
            analysis
                .indexed_global_roots
                .iter()
                .map(|r| (r.bank, r.byte, r.stride, r.access, r.path, &r.extent)),
        );
    for (bank, byte, stride, access, path, shape) in origins {
        let size = match &banks.banks[usize::from(bank)] {
            Bank::Guest(r) if r.address != 0 && r.size <= 65536 => r.size,
            Bank::Bytes(b) if path.depth > 0 => b.len() as u64,
            Bank::Source { len, .. } if path.depth > 0 => *len as u64,
            _ => continue,
        };
        if u64::from(byte) + 8 > size || stride == 0 {
            continue;
        }
        let access = access & (n::ACCESS_READ | n::ACCESS_WRITE);
        if access == 0 {
            continue;
        }
        let hop = &path.offsets[..usize::from(path.depth)];
        let extent = shape.displacement.as_ref().and_then(|d| {
            let (min, max) = if d.terms.is_empty() {
                (d.constant, d.constant)
            } else if let Launch::Compute(groups) = launch {
                let r = d.evaluate_with(|term| {
                    program
                        .evaluator(groups, analysis.program.local_size)
                        .evaluate(term, &mut |bank, byte| {
                            banks.word(source, launch, bank, byte)
                        })
                })?;
                (r.min, r.max)
            } else {
                return None;
            };
            Some((min, max.checked_add(i64::from(shape.bytes))?))
        });
        tables
            .entry((bank, size, byte, stride))
            .or_default()
            .insert((hop.to_vec(), access, extent));
    }
    Tables(
        tables
            .into_iter()
            .map(|(key, consumers)| {
                (
                    key,
                    consumers
                        .into_iter()
                        .map(|(hops, access, extent)| (hops.into(), access, extent))
                        .collect(),
                )
            })
            .collect(),
    )
}

use crate::graphics::guest_shaders::banks::program::Shape;
#[derive(Clone, Copy)]
enum Origin {
    Direct(usize),
    Indexed(usize),
}
struct Read {
    group: usize,
    origin: Origin,
    hops: Arc<[i32]>,
    access: u32,
}

pub(in crate::graphics::guest_shaders) struct Program {
    groups: Box<[(u8, u32, u32)]>,
    reads: Box<[Read]>,
}

impl Program {
    pub fn new(analysis: &n::Analysis, banks: &[Shape; n::CBUF_COUNT]) -> Self {
        let origins = analysis
            .global_roots
            .iter()
            .enumerate()
            .map(|(i, r)| {
                (
                    Origin::Direct(i),
                    r.bank,
                    r.byte,
                    u32::MAX,
                    r.access,
                    r.path,
                )
            })
            .chain(
                analysis
                    .indexed_global_roots
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        (
                            Origin::Indexed(i),
                            r.bank,
                            r.byte,
                            r.stride,
                            r.access,
                            r.path,
                        )
                    }),
            );
        let mut groups = BTreeSet::new();
        let mut reads = Vec::new();
        for (origin, bank, byte, stride, access, path) in origins {
            let access = access & (n::ACCESS_READ | n::ACCESS_WRITE);
            if stride == 0 || access == 0 {
                continue;
            }
            match banks.get(usize::from(bank)) {
                Some(Shape::Guest) => (),
                Some(Shape::Immutable(len))
                    if path.depth > 0 && u64::from(byte) + 8 <= *len as u64 =>
                {
                    ()
                }
                _ => continue,
            }
            let key = (bank, byte, stride);
            groups.insert(key);
            reads.push((
                key,
                origin,
                Arc::<[i32]>::from(&path.offsets[..usize::from(path.depth)]),
                access,
            ));
        }
        let groups: Box<[_]> = groups.into_iter().collect();
        let reads = reads
            .into_iter()
            .map(|(key, origin, hops, access)| Read {
                group: groups.binary_search(&key).unwrap(),
                origin,
                hops,
                access,
            })
            .collect();
        Self { groups, reads }
    }

    pub fn capture(
        &self,
        analysis: &n::Analysis,
        banks: &Banks,
        source: &n::Source,
        launch: Launch,
        program: &n::ScalarProgram,
    ) -> Tables {
        let sizes: Vec<_> = self
            .groups
            .iter()
            .map(|&(bank, byte, _)| {
                let size = match &banks.banks[usize::from(bank)] {
                    Bank::Guest(r) if r.address != 0 && r.size <= 65536 => r.size,
                    Bank::Bytes(b) => b.len() as u64,
                    Bank::Source { len, .. } => *len as u64,
                    _ => return None,
                };
                (u64::from(byte) + 8 <= size).then_some(size)
            })
            .collect();
        let mut consumers: Vec<Consumers> = (0..self.groups.len()).map(|_| Vec::new()).collect();
        // Keep source encounter order for each independent scalar evaluation.
        for read in &self.reads {
            if sizes[read.group].is_none() {
                continue;
            }
            let shape = match read.origin {
                Origin::Direct(i) => &analysis.global_roots[i].extent,
                Origin::Indexed(i) => &analysis.indexed_global_roots[i].extent,
            };
            let extent = shape.displacement.as_ref().and_then(|d| {
                let (min, max) = if d.terms.is_empty() {
                    (d.constant, d.constant)
                } else if let Launch::Compute(groups) = launch {
                    let r = d.evaluate_with(|term| {
                        program
                            .evaluator(groups, analysis.program.local_size)
                            .evaluate(term, &mut |bank, byte| {
                                banks.word(source, launch, bank, byte)
                            })
                    })?;
                    (r.min, r.max)
                } else {
                    return None;
                };
                Some((min, max.checked_add(i64::from(shape.bytes))?))
            });
            consumers[read.group].push((read.hops.clone(), read.access, extent));
        }
        Tables(
            self.groups
                .iter()
                .zip(sizes)
                .zip(consumers)
                .filter_map(|((&(bank, byte, stride), size), mut consumers)| {
                    let size = size?;
                    if consumers.is_empty() {
                        return None;
                    }
                    consumers.sort_unstable();
                    consumers.dedup();
                    Some(((bank, size, byte, stride), consumers))
                })
                .collect(),
        )
    }

    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + std::mem::size_of_val(self.groups.as_ref())
            + std::mem::size_of_val(self.reads.as_ref())
            + self
                .reads
                .iter()
                .map(|read| {
                    std::mem::size_of_val(read.hops.as_ref()) + 2 * std::mem::size_of::<usize>()
                })
                .sum::<usize>()
    }
}
