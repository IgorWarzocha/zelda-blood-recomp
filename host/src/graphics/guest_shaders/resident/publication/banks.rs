//! Mapping products and private constant versions have independent invalidators.
use super::*;
use crate::graphics::guest_shaders::banks::Payload;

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
pub(super) struct Binding {
    mapped: Option<Mapped>,
    payload: Option<Payload>,
    data: nvn::DataPublication,
}
struct Mapped {
    input: Bank,
    usage: Option<PhysicalUse>,
    constant: n::ConstantBank,
    holes: Vec<nvn::MapVacancy>,
    proof: MappingProof,
}
pub(super) struct Bound {
    pub constant: n::ConstantBank,
    pub usage: Option<PhysicalUse>,
    pub holes: Vec<nvn::MapVacancy>,
    pub indirect: Option<PhysicalSlice>,
}
impl Default for Bound {
    fn default() -> Self {
        Self {
            constant: n::ConstantBank::default(),
            usage: None,
            holes: Vec::new(),
            indirect: None,
        }
    }
}
impl Binding {
    pub fn retained(&self) -> bool {
        self.payload.is_none() || self.data.retained()
    }

    pub fn bind(
        &mut self,
        slot: usize,
        input: &PacketInputs<'_>,
        cache: &NativeCache,
        device: &mut Device,
        extra_consumer: bool,
        native_prefix: usize,
    ) -> Result<Bound, BootFault> {
        let bank = &input.banks.banks[slot];
        if !extra_consumer && native_prefix == 0 && matches!(bank, Bank::Bytes(_)) {
            self.mapped = None;
            self.payload = None;
            self.data = Default::default();
            return Ok(Bound::default());
        }
        if let Bank::Bytes(bytes) = bank {
            self.mapped = None;
            if bytes.len() == 0 {
                self.payload = None;
                self.data = Default::default();
                return Ok(Bound::default());
            }
            if slot == 0
                && let Some((offset, size)) = input.physical_driver_patch()
            {
                self.payload = None;
                self.data = Default::default();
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
            let prior = self
                .payload
                .as_ref()
                .is_some_and(|prior| prior.same_prefix(bytes, prefix, ignored));
            let slice = if prior {
                self.data.lend(device).map_err(fault)?
            } else {
                None
            };
            let slice = match slice {
                Some(slice) => slice,
                None => bytes
                    .publish(&mut self.data, device, prefix, ignored)
                    .map_err(fault)?,
            };
            self.payload = Some(bytes.clone());
            return Ok(Bound {
                constant: immutable_constant(slice.address(), slice.size())?,
                usage: Some(PhysicalUse {
                    range: slice,
                    write: false,
                }),
                ..Bound::default()
            });
        }
        self.payload = None;
        self.data = Default::default();
        if self.mapped.as_mut().is_none_or(|mapped| {
            !identity::same_bank(&mapped.input, bank) || !mapped.proof.current(device)
        }) {
            self.mapped = None;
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
            let proof = MappingProof::capture(device, usage.as_slice(), &[], &holes);
            self.mapped = Some(Mapped {
                input: bank.clone(),
                usage,
                constant,
                holes,
                proof,
            });
        }
        let mapped = self.mapped.as_ref().unwrap();
        if let Some(usage) = &mapped.usage
            && !device.owns_physical(&usage.range)
        {
            return Err(fault(nvn::Error::WrongDevice));
        }

        Ok(Bound {
            constant: mapped.constant,
            usage: mapped.usage.clone(),
            holes: mapped.holes.clone(),
            indirect: None,
        })
    }
}

fn immutable_constant(address: u64, bytes: u64) -> Result<n::ConstantBank, BootFault> {
    let mut bank = constant(address, bytes)?;
    bank.flags |= n::CBUF_IMMUTABLE;
    Ok(bank)
}
