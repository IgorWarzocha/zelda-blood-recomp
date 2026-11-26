//! A source section borrows only the original tables or launch words that
//! supply its bytes. Physical placement belongs to the consuming command.
use super::*;
use crate::graphics::guest_shaders::banks::RegisterBank;

struct BankSections {
    values: Arc<RegisterBank>,
    words: Vec<Arc<[u32]>>,
}

#[derive(Default)]
pub(super) struct ImagePublication {
    banks: [Option<BankSections>; n::CBUF_COUNT],
    current: Option<Arc<nvn::StageOperandImage>>,
    header: Option<[u32; n::ROOT_WORDS]>,
    layout: std::sync::Weak<n::Analysis>,
    total: usize,
    mirror: Option<(usize, Arc<RegisterBank>, Arc<[u32]>)>,
}

impl ImagePublication {
    pub fn nominate_dormant_inputs(&self, owner: &Arc<dyn nvn::DormantInputs>) -> bool {
        self.current
            .as_ref()
            .is_some_and(|image| image.nominate_dormant_inputs(owner))
    }

    fn update(&mut self, slot: usize, values: &Arc<RegisterBank>) -> bool {
        let mut different = false;
        let cache = &mut self.banks[slot];
        if !cache
            .as_ref()
            .is_some_and(|previous| Arc::ptr_eq(values, &previous.values))
        {
            let previous = cache
                .as_ref()
                .filter(|p| values.same_declaration(&p.values));
            different = previous.is_none();
            let words = values
                .sections()
                .iter()
                .enumerate()
                .map(|(index, section)| {
                    if let Some(p) = previous
                        && values.same_section(&p.values, section)
                    {
                        return p.words[index].clone();
                    }
                    let words = (0..section.words)
                        .map(|i| {
                            values
                                .word(section.byte + i * 4)
                                .expect("source section within bank")
                        })
                        .collect::<Vec<_>>();
                    if let Some(p) = previous
                        && words.as_slice() == p.words[index].as_ref()
                    {
                        p.words[index].clone()
                    } else {
                        different = true;
                        words.into()
                    }
                })
                .collect();
            *cache = Some(BankSections {
                values: values.clone(),
                words,
            });
        }
        different
    }

    pub fn image(
        &mut self,
        device: &Device,
        input: &PacketInputs<'_>,
        state: &n::RootState,
        patch: Option<(u64, u64)>,
        snapshot: bool,
    ) -> Result<(Arc<nvn::StageOperandImage>, Option<usize>), BootFault> {
        let layout = &input.analysis.operand_layout;
        let mut changed = self.layout.as_ptr() != Arc::as_ptr(input.analysis);
        let mut active = input.bank_slots;
        while active != 0 {
            let slot = active.trailing_zeros() as usize;
            active &= active - 1;
            if let Bank::Registers(values) = &input.operands.banks.banks[slot] {
                changed |= self.update(slot, values);
            }
        }
        // PASS12/13's existing consumer reads the complete logical C0 from
        // its header descriptor and checks that the real grid landed at C0+4.
        let mut total = layout.words();
        let mirror = if snapshot
            && let Bank::Registers(bank) = &input.operands.banks.banks[0]
            && layout.dense_offset(0).is_none()
        {
            let at = (total * 4).next_multiple_of(16);
            total = (at + bank.len()) / 4;
            if self
                .mirror
                .as_ref()
                .is_none_or(|(offset, owner, _)| *offset != at || !Arc::ptr_eq(owner, bank))
            {
                let words = (0..bank.len())
                    .step_by(4)
                    .map(|byte| bank.word(byte).unwrap())
                    .collect();
                self.mirror = Some((at, bank.clone(), words));
                changed = true;
            }
            Some(at)
        } else {
            changed |= self.mirror.take().is_some();
            None
        };
        if let Some((byte, size)) = patch
            && mirror.is_none()
            && layout.location(0, byte as usize, size as usize).is_none()
        {
            // An existing companion can require the GPU-produced values even
            // when the native shader reads its dispatch dimensions as builtins.
            total += size.div_ceil(4) as usize;
        }
        let header = state.words();
        if !changed
            && self.total == total
            && self.header.as_ref() == Some(&header)
            && let Some(image) = self.current.as_ref().filter(|i| i.on_device(device))
        {
            return Ok((image.clone(), mirror));
        }
        let mut owners = Vec::new();
        let mut relocs = Vec::new();
        for (slot, bank) in self.banks.iter_mut().enumerate() {
            if !matches!(input.operands.banks.banks[slot], Bank::Registers(_)) {
                *bank = None;
                continue;
            }
            let Some(bank) = bank else { continue };
            owners.extend(
                bank.values
                    .sections()
                    .iter()
                    .zip(&bank.words)
                    .map(|(s, w)| (s.root, w.clone())),
            );
            if let Some(offset) = layout.dense_offset(slot) {
                relocs.push((n::ROOT_CBUF_WORD as usize + slot * 4, offset));
            }
        }
        if let Some((offset, _, words)) = &self.mirror {
            owners.push((*offset, words.clone()));
            relocs.push((n::ROOT_CBUF_WORD as usize, *offset));
        }
        owners.sort_unstable_by_key(|&(offset, _)| offset);
        // All changed section owners are already installed. A failed image
        // validation must never lend the last successful header on a retry.
        self.header = None;
        let image =
            nvn::StageOperandImage::with_dense(device, header.to_vec(), total, owners, relocs)
                .map_err(fault)?;
        self.header = Some(header);
        self.total = total;
        self.layout = Arc::downgrade(input.analysis);
        if let Some(prior) = &self.current
            && prior.same_contents(&image)
        {
            return Ok((prior.clone(), mirror));
        }
        self.current = Some(image.clone());
        Ok((image, mirror))
    }
}

pub(super) fn patch_location(
    input: &PacketInputs<'_>,
    mirror: Option<usize>,
    byte: usize,
    size: usize,
) -> Option<usize> {
    let layout = &input.analysis.operand_layout;
    layout
        .location(0, byte, size)
        .or_else(|| mirror.and_then(|base| base.checked_add(byte)))
        .or_else(|| layout.words().checked_mul(4))
}
