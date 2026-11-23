//! Mapping products and private constant versions have independent invalidators.
use super::*;

/// Original artifact proof; unknown/indexed reads retain the whole bank.
pub(super) fn read_prefixes(uses: &[n::ConstantUse]) -> [usize; n::CBUF_COUNT] {
    std::array::from_fn(|slot| {
        uses.iter()
            .filter(|used| usize::from(used.bank) == slot)
            .fold(0, |prefix, used| {
                prefix.max(if used.indexed || used.minimum_bytes == 0 {
                    usize::MAX
                } else {
                    (used.minimum_bytes as usize).next_multiple_of(4)
                })
            })
    })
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
    usage: Option<PhysicalUse>,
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

    pub fn mappings_current(&mut self, device: &Device) -> bool {
        match self {
            Self::Mapped(mapped) => {
                mapped
                    .proof
                    .current(device, mapped.usage.as_slice(), &[], &mapped.holes)
            }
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
    ) -> Result<Bound<'_>, BootFault> {
        let bank = &input.banks.banks[slot];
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
                && let Some((offset, size)) = input.physical_driver_patch()
            {
                *self = Self::Empty;
                let slice = device.private_data(&bytes.dense()).map_err(fault)?;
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
                    }),
                    indirect,
                    ..Bound::default()
                });
            }
            let prefix = if extra_consumer {
                bytes.len()
            } else {
                native_prefix.min(bytes.len())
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
                }),
                ..Bound::default()
            });
        }
        let current = match self {
            Self::Mapped(mapped) => {
                identity::same_bank(&mapped.input, bank)
                    && mapped
                        .proof
                        .current(device, mapped.usage.as_slice(), &[], &mapped.holes)
            }
            _ => false,
        };
        if !current {
            *self = Self::Empty;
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
            let (constant, usage) = if let Some(slice) = slice {
                let bytes = if matches!(bank, Bank::Guest(_)) {
                    let bytes = constants::read_prefix(
                        &input.artifact.interface.constants,
                        slot,
                        slice.size(),
                        extra_consumer,
                    );
                    cache.constant_reads.record(slice.size(), bytes);
                    bytes
                } else {
                    slice.size()
                };
                (
                    if matches!(bank, Bank::Source { .. }) {
                        immutable_constant(slice.address(), slice.size())?
                    } else {
                        constant(slice.address(), slice.size())?
                    },
                    Some(PhysicalUse {
                        range: slice.slice(0, bytes).map_err(fault)?,
                        write: false,
                    }),
                )
            } else {
                (n::ConstantBank::default(), None)
            };
            let proof = MappingProof::capture(device);
            *self = Self::Mapped(Mapped {
                input: bank.clone(),
                usage,
                constant,
                holes,
                proof,
            });
        }
        let Self::Mapped(mapped) = self else {
            unreachable!()
        };
        if let Some(usage) = &mapped.usage
            && !device.owns_physical(&usage.range)
        {
            return Err(fault(nvn::Error::WrongDevice));
        }

        Ok(Bound {
            constant: mapped.constant,
            usage: mapped.usage.clone(),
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
