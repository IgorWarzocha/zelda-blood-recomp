//! The conditional setter observes its original operands once in issue order.
use super::{
    BootFault, add, fault,
    schedule::{Block, Gpu},
};
use crate::graphics::guest_memory::Operand;

mod ordered;
pub(super) use ordered::{Batch, BatchCursor, Body, Decision, Installed};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Condition {
    address: u64,
    not_equal: bool,
}

impl Condition {
    fn compare(self, first: u64, second: u64) -> bool {
        (first != second) == self.not_equal
    }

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
    metadata: Option<nvn::PredicateMetadata>,
    owner: Option<(usize, Condition)>,
    first: Option<u64>,
    read: Option<nvn::Readback>,
}

impl Cursor {
    fn observe(
        &mut self,
        point: usize,
        test: Condition,
        gpu: &mut Gpu<'_>,
    ) -> Result<Result<bool, Block>, BootFault> {
        let owner = (point, test);
        if *self.owner.get_or_insert(owner) != owner {
            return Err(fault("CPU predicate continuation changed original setter"));
        }
        loop {
            let value = if let Some(read) = self.read.take() {
                if !read.receipt().completed().map_err(fault)? {
                    let receipt = read.receipt().clone();
                    self.read = Some(read);
                    return Ok(Err(Block::Physical(receipt, "predicate-word-readback")));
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
                    Operand::Wait(receipt) => {
                        return Ok(Err(Block::Observation(receipt, "predicate-producer")));
                    }
                    Operand::Device(read) => {
                        self.read = Some(read);
                        continue;
                    }
                }
            };
            if let Some(first) = self.first.take() {
                self.owner = None;
                return Ok(Ok(test.compare(first, value)));
            }
            self.first = Some(value);
        }
    }
}
