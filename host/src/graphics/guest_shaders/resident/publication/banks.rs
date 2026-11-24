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
    counted_prefix: Option<u64>,
    constant: n::ConstantBank,
    holes: Vec<nvn::MapVacancy>,
    proof: MappingProof,
}
pub(super) struct Bound<'a> {
    pub constant: n::ConstantBank,
    pub usage: Option<PhysicalUse>,
    pub holes: &'a [nvn::MapVacancy],
    pub indirect: Option<PhysicalSlice>,
}
impl Default for Bound<'_> {
    fn default() -> Self {
        Self {
            constant: n::ConstantBank::default(),
            usage: None,
            holes: &[],
            indirect: None,
        }
    }
}
impl Binding {
    pub fn retained(&self) -> bool {
        match self {
            Self::Private(data) => data.retained(),
            _ => true,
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
        physical_driver_patch: Option<(u64, u64)>,
    ) -> Result<Bound<'_>, BootFault> {
        let bank = &input.operands.banks.banks[slot];
        if !extra_consumer && native_prefix == 0 && matches!(bank, Bank::Bytes(_)) {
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
                    usage: Some(PhysicalUse {
                        range: slice,
                        write: false,
                        read_role: nvn::PhysicalReadRole::Uniform,
                    }),
                    indirect,
                    ..Bound::default()
                });
            }
            let prefix = if extra_consumer {
                bytes.len()
            } else {
                native_prefix.min(bytes.len()).next_multiple_of(4)
            };
            let ignored =
                (slot == 0 && !extra_consumer && input.omits_first_instance()).then_some(0x644);
            if !matches!(self, Self::Private(_)) {
                *self = Self::Private(Default::default());
            }
            let Self::Private(data) = self else {
                unreachable!()
            };
            let slice = bytes
                .publish(data, device, prefix, ignored)
                .map_err(fault)?;
            return Ok(Bound {
                constant: immutable_constant(slice.address(), slice.size())?,
                usage: Some(PhysicalUse {
                    range: slice,
                    write: false,
                    read_role: nvn::PhysicalReadRole::Uniform,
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
                counted_prefix: None,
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
        let usage = if let Some(slice) = &mapped.slice {
            if !device.owns_physical(slice) {
                return Err(fault(nvn::Error::WrongDevice));
            }
            let bytes = if matches!(bank, Bank::Guest(_)) {
                let bytes = if extra_consumer || native_prefix == 0 {
                    slice.size()
                } else {
                    slice.size().min(native_prefix as u64)
                };
                if mapped.counted_prefix != Some(bytes) {
                    cache.constant_reads.record(slice.size(), bytes);
                    mapped.counted_prefix = Some(bytes);
                }
                bytes
            } else {
                slice.size()
            };
            let range = if bytes == slice.size() {
                slice.clone()
            } else {
                slice.slice(0, bytes).map_err(fault)?
            };
            Some(PhysicalUse {
                range,
                write: false,
                read_role: nvn::PhysicalReadRole::Uniform,
            })
        } else {
            None
        };

        Ok(Bound {
            constant: mapped.constant,
            usage,
            holes: &mapped.holes,
            indirect: None,
        })
    }
}

fn immutable_constant(address: u64, bytes: u64) -> Result<n::ConstantBank, BootFault> {
    let mut bank = constant(address, bytes)?;
    bank.flags |= n::CBUF_IMMUTABLE;
    Ok(bank)
}
