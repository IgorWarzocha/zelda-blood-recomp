//! Bind late byte selection once per consumed bank and affine-directory version.
use super::*;

#[derive(Default)]
pub(super) struct Qualifier {
    selector: std::sync::Weak<qualification::Selector>,
    source: std::sync::Weak<n::Source>,
    spans: std::sync::Weak<std::sync::OnceLock<Arc<[n::MemorySpan]>>>,
    banks: Vec<(usize, Bank, [u64; 3])>,
    driver_patch: Option<(u64, u64)>,
    pub first_instance_input: bool,
    pub captured_banks: u32,
    bound: Arc<[Arc<dyn nvn::TextureQualifier>]>,
}
impl Qualifier {
    pub fn bind(
        &mut self,
        selector: Option<&Arc<qualification::Selector>>,
        input: &PacketInputs<'_>,
        constants: &[n::ConstantBank; n::CBUF_COUNT],
        spans: &root_data::Spans,
    ) -> Arc<[Arc<dyn nvn::TextureQualifier>]> {
        let Some(selector) = selector else {
            *self = Self::default();
            return Arc::default();
        };
        let constant = |slot: usize| {
            let value = constants[slot];
            [
                value.address,
                u64::from(value.bytes),
                u64::from(value.flags),
            ]
        };
        if self.selector.as_ptr() == Arc::as_ptr(selector)
            && self.source.as_ptr() == Arc::as_ptr(input.source)
            && self.spans.as_ptr() == Arc::as_ptr(spans)
            && self.driver_patch == input.driver_patch
            && self.banks.iter().all(|(slot, bank, physical)| {
                identity::same_bank(bank, &input.banks.banks[*slot]) && *physical == constant(*slot)
            })
        {
            return self.bound.clone();
        }
        self.first_instance_input = selector.first_instance_input();
        let mut mask = selector.bank_mask();
        self.captured_banks = mask;
        self.banks.clear();
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            self.banks
                .push((slot, input.banks.banks[slot].clone(), constant(slot)));
        }
        self.bound = selector
            .bind(input, constants, spans.clone())
            .map_or_else(Arc::default, |qualifier| Arc::<[_]>::from([qualifier]));
        self.selector = Arc::downgrade(selector);
        self.source = Arc::downgrade(input.source);
        self.spans = Arc::downgrade(spans);
        self.driver_patch = input.driver_patch;
        self.bound.clone()
    }
}
