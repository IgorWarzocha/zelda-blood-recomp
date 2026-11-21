//! Immutable pointer-table shapes and consumer extents; no byte observations.
use super::*;

#[derive(Clone)]
pub(in crate::graphics::guest_shaders) struct Tables(
    pub(super) BTreeMap<(u8, u64, u32, u32), Consumers>,
);

pub(in crate::graphics::guest_shaders) fn plan(
    analysis: &n::Analysis,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    program: &n::ScalarProgram,
) -> Tables {
    let mut tables = BTreeMap::<(u8, u64, u32, u32), Consumers>::new();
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
    Tables(tables)
}
