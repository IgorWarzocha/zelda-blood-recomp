use super::{
    BootFault, add, fault,
    schedule::{Block, Gpu},
};
use crate::graphics::guest_memory::Operand;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Condition {
    address: u64,
    not_equal: bool,
}

impl Condition {
    pub(super) fn refers_to(&self, pool: &crate::graphics::guest_memory::PoolUse<'_>) -> bool {
        pool.logical(self.address, 8) || pool.logical(self.address.saturating_add(16), 8)
    }

    pub fn new(compare: u32, address: u64) -> Result<Self, BootFault> {
        if compare > 1 || address % 8 != 0 {
            return Err(fault(("invalid render predicate", compare, address)));
        }
        Ok(Self {
            address,
            not_equal: compare == 1,
        })
    }
}

#[derive(Default)]
pub(super) struct Cursor {
    first: Option<u64>,
    read: Option<nvn::Readback>,
}

impl Cursor {
    pub fn observe(
        &mut self,
        test: Condition,
        gpu: &mut Gpu<'_>,
    ) -> Result<Result<bool, Block>, BootFault> {
        loop {
            let value = if let Some(read) = self.read.take() {
                if !read.receipt().completed().map_err(fault)? {
                    let receipt = read.receipt().clone();
                    self.read = Some(read);
                    return Ok(Err(Block::Physical(receipt)));
                }
                let bytes = read.finish().map_err(fault)?;
                u64::from_le_bytes(bytes.try_into().map_err(|_| fault("predicate word size"))?)
            } else {
                let address = if self.first.is_some() {
                    add(test.address, 16)?
                } else {
                    test.address
                };
                match gpu
                    .resources
                    .predicate_operand(gpu.space, gpu.device, address)?
                {
                    Operand::Ready(word) => word,
                    Operand::Publish(at) => return Ok(Err(Block::Publish(at))),
                    Operand::Device(read) => {
                        self.read = Some(read);
                        continue;
                    }
                }
            };
            if let Some(first) = self.first.take() {
                let enabled = (first != value) == test.not_equal;
                platform::frame_trace::event("nvn_render_gate", format_args!("enabled={enabled}"));
                return Ok(Ok(enabled));
            }
            self.first = Some(value);
        }
    }
}
