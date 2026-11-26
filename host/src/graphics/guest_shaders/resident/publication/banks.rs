//! Guest-backed constant mappings and immutable source constants.
use super::*;

/// Original artifact proof; unknown/indexed reads retain the whole bank.
pub(super) fn read_prefixes(uses: &[n::ConstantUse]) -> [usize; n::CBUF_COUNT] {
    let mut prefixes = [0; n::CBUF_COUNT];
    for used in uses {
        let Some(prefix) = prefixes.get_mut(usize::from(used.bank)) else {
            continue;
        };
        *prefix = (*prefix).max(if used.indexed || used.minimum_bytes == 0 {
            usize::MAX
        } else {
            used.minimum_bytes as usize
        });
    }
    prefixes
}

#[derive(Default)]
pub(super) enum Binding {
    #[default]
    Empty,
    Mapped(Mapped),
}
pub(super) struct Mapped {
    input: Bank,
    slice: Option<PhysicalSlice>,
    read_plan: Option<(bool, usize, bool)>,
    reads: nvn::PhysicalInputs,
    constant: n::ConstantBank,
    holes: Vec<nvn::MapVacancy>,
    proof: MappingProof,
}
pub(super) struct Bound<'a> {
    pub constant: n::ConstantBank,
    pub uses: nvn::PhysicalInputs,
    pub holes: &'a [nvn::MapVacancy],
}
impl Binding {
    pub fn invalidate_reads(&mut self) {
        if let Self::Mapped(mapped) = self {
            mapped.read_plan = None;
            mapped.reads = Default::default();
        }
    }
    pub fn bind(
        &mut self,
        slot: usize,
        input: &PacketInputs<'_>,
        cache: &NativeCache,
        device: &mut Device,
        extra_consumer: bool,
        native_prefix: usize,
        fixed_reads: Option<&Arc<[std::ops::Range<u32>]>>,
    ) -> Result<Bound<'_>, BootFault> {
        let bank = &input.operands.banks.banks[slot];
        let current = match self {
            Self::Mapped(mapped) => {
                mapped.input.same_owner(bank)
                    && mapped.proof.current_with(device, &mapped.holes, || {
                        mapped
                            .slice
                            .as_ref()
                            .is_none_or(PhysicalSlice::mappings_current)
                    })
            }
            _ => false,
        };
        if !current {
            *self = Self::Empty;
            let proof = MappingProof::capture(device);
            let mut holes = Vec::new();
            let slice = match bank {
                Bank::Empty => None,
                Bank::Guest(range) if range.address == 0 || range.size == 0 => None,
                Bank::Guest(range) => constants::binding(device, slot, *range, &mut holes)?,
                Bank::Source { offset, len } => {
                    Some(cache.constant(input.source, *offset, *len, device)?)
                }
                Bank::Registers(_) => unreachable!("queue operands are stored in the stage image"),
            };
            let constant = if let Some(slice) = &slice {
                if matches!(bank, Bank::Source { .. }) {
                    immutable_constant(slice.address(), slice.size())?
                } else {
                    constant(slice.address(), slice.size())?
                }
            } else {
                n::ConstantBank::default()
            };
            *self = Self::Mapped(Mapped {
                input: bank.clone(),
                slice,
                read_plan: None,
                reads: Default::default(),
                constant,
                holes,
                proof,
            });
        }
        let Self::Mapped(mapped) = self else {
            unreachable!()
        };
        // Only the read footprint changes with executable or diagnostics.
        // Declared bounds and the full original mapping remain with the bank.
        if let Some(slice) = &mapped.slice {
            if !device.owns_physical(slice) {
                return Err(fault(nvn::Error::WrongDevice));
            }
            let sparse = matches!(bank, Bank::Guest(_))
                && !extra_consumer
                && native_prefix != 0
                && fixed_reads.is_some_and(|ranges| !ranges.is_empty());
            // The stage's Facts mutation already revokes source-owned fixed
            // ranges. Only the current invocation's projection remains here.
            let key = (extra_consumer, native_prefix, sparse);
            if mapped.read_plan != Some(key) {
                let mut reads = Vec::new();
                let mut read_bytes = 0;
                if sparse {
                    for r in fixed_reads.unwrap().iter() {
                        let start = u64::from(r.start);
                        let end = u64::from(r.end).min(slice.size());
                        if start < end {
                            reads.push(uniform_read(slice, start, end)?);
                            read_bytes += end - start;
                        }
                    }
                }
                if read_bytes == 0 {
                    let bytes = if matches!(bank, Bank::Guest(_))
                        && !extra_consumer
                        && native_prefix != 0
                    {
                        slice.size().min(native_prefix as u64)
                    } else {
                        slice.size()
                    };
                    reads.push(uniform_read(slice, 0, bytes)?);
                    read_bytes = bytes;
                }
                if matches!(bank, Bank::Guest(_)) {
                    cache.constant_reads.record(slice.size(), read_bytes);
                }
                mapped.reads = reads.into();
                mapped.read_plan = Some(key);
            }
        }

        Ok(Bound {
            constant: mapped.constant,
            uses: mapped.reads.clone(),
            holes: &mapped.holes,
        })
    }
}

fn uniform_read(slice: &PhysicalSlice, start: u64, end: u64) -> Result<PhysicalUse, BootFault> {
    let range = if start == 0 && end == slice.size() {
        slice.clone()
    } else {
        slice.slice(start, end - start).map_err(fault)?
    };
    Ok(PhysicalUse {
        range,
        write: false,
        read_role: nvn::PhysicalReadRole::Uniform,
    })
}

fn immutable_constant(address: u64, bytes: u64) -> Result<n::ConstantBank, BootFault> {
    let mut bank = constant(address, bytes)?;
    bank.flags |= n::CBUF_IMMUTABLE;
    Ok(bank)
}
