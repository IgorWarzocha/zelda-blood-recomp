//! Mapping products and private constant versions have independent invalidators.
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
    Private(nvn::DataPublication),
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
pub(super) struct PrivateSpec {
    pub slot: u8,
    pub prefix: usize,
    pub fixed: Option<Arc<[std::ops::Range<u32>]>>,
    pub ignored: [u32; 3],
}
pub(super) struct Bound<'a> {
    pub constant: n::ConstantBank,
    pub uses: nvn::PhysicalInputs,
    pub holes: &'a [nvn::MapVacancy],
    pub indirect: Option<PhysicalSlice>,
    pub private_spec: Option<PrivateSpec>,
}
impl Default for Bound<'_> {
    fn default() -> Self {
        Self {
            constant: n::ConstantBank::default(),
            uses: Default::default(),
            holes: &[],
            indirect: None,
            private_spec: None,
        }
    }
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
        compute_group_reads: Option<u8>,
        physical_driver_patch: Option<(u64, u64)>,
    ) -> Result<Bound<'_>, BootFault> {
        let bank = &input.operands.banks.banks[slot];
        if !extra_consumer
            && native_prefix == 0
            && matches!(bank, Bank::Bytes(_))
            && !(slot == 0 && physical_driver_patch.is_some())
        {
            *self = Self::Empty;
            return Ok(Bound::default());
        }
        if let Bank::Bytes(bytes) = bank {
            if bytes.len() == 0 {
                *self = Self::Empty;
                return Ok(Bound::default());
            }
            if slot == 0
                && let Some((offset, size)) = physical_driver_patch
            {
                *self = Self::Empty;
                let bytes = bytes.dense();
                let slice = if input.artifact.stage == n::Stage::Compute {
                    device.private_data(&bytes)
                } else {
                    device.draw_operand_data(&bytes)
                }
                .map_err(fault)?;
                let indirect = Some(slice.slice(offset, size).map_err(fault)?);
                // Compute's argument copy publishes this private bank before
                // its consumer. The shader cannot write or guest-alias it.
                // Keep the slice writable so copy/read hazards remain tracked.
                let constant =
                    if input.artifact.stage == n::Stage::Compute && (offset, size) == (4, 12) {
                        immutable_constant(slice.address(), slice.size())?
                    } else {
                        constant(slice.address(), slice.size())?
                    };
                return Ok(Bound {
                    constant,
                    uses: vec![PhysicalUse {
                        range: slice,
                        write: false,
                        read_role: nvn::PhysicalReadRole::Uniform,
                    }]
                    .into(),
                    indirect,
                    ..Bound::default()
                });
            }
            let prefix = if extra_consumer {
                bytes.len()
            } else {
                native_prefix.min(bytes.len()).next_multiple_of(4)
            };
            let mut ignored = [u32::MAX; 3];
            if slot == 0 && !extra_consumer {
                if input.omits_first_instance() {
                    ignored[0] = 0x644;
                } else if input.artifact.stage == n::Stage::Compute
                    && let Some(mask) = compute_group_reads
                {
                    for (axis, at) in ignored.iter_mut().enumerate() {
                        if mask & (1 << axis) == 0 {
                            *at = 4 + axis as u32 * 4;
                        }
                    }
                }
            }
            if !matches!(self, Self::Private(_)) {
                *self = Self::Private(Default::default());
            }
            let Self::Private(data) = self else {
                unreachable!()
            };
            let fixed = if extra_consumer { None } else { fixed_reads };
            let slice = bytes
                .publish(data, device, prefix, fixed, ignored)
                .map_err(fault)?;
            return Ok(Bound {
                constant: immutable_constant(slice.address(), slice.size())?,
                uses: data.inputs(slice, nvn::PhysicalReadRole::Uniform),
                private_spec: Some(PrivateSpec {
                    slot: slot as u8,
                    prefix,
                    fixed: fixed.cloned(),
                    ignored,
                }),
                ..Bound::default()
            });
        }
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
                Bank::Bytes(_) => unreachable!(),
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
                }
                mapped.reads = reads.into();
                mapped.read_plan = Some(key);
            }
        }

        Ok(Bound {
            constant: mapped.constant,
            uses: mapped.reads.clone(),
            holes: &mapped.holes,
            indirect: None,
            private_spec: None,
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
