//! Hardware-qualified F16 cooperative HMMA. Shared tiles make host fragment
//! layout irrelevant. Each K=8 step retains the guest half rounding boundary;
//! hardware summation order need not match the software FMA reference bitwise.
use super::*;
use crate::instruction::Word;
use rspirv2::core::inst::OpControlBarrier;
use rspirv2::core::operands::{BuiltIn, Capability, Decoration, StorageClass};
use rspirv2::operand::{IdMemorySemantics, IdScope};
mod effects;
mod operands;
mod pair;
mod region;
mod tiles;

pub(super) fn depth(word: Word) -> Option<u8> {
    let dest = word.bits(16, 8);
    let a = word.bits(24, 8);
    let b = word.bits(32, 8);
    let c = word.bits(64, 8);
    let mode = word.word(2) & !0xff;
    let depth = if mode == 0 { 8 } else { 16 };
    let ac = depth / 4;
    let bc = depth / 8;
    (word.opcode() == 0x23c
        && word.predicate() == 7
        && matches!(mode, 0 | 0x800)
        && word.word(1) & !0xff == 0
        && word.word(3) & 0xc000_01ff == 0
        && dest % 2 == 0
        && dest <= 252
        && a % ac == 0
        && a + ac <= 255
        && b % bc == 0
        && b + bc <= 255
        && (c == 255 || (c % 2 == 0 && c <= 252)))
        .then_some(depth as u8)
}

#[derive(Clone, Copy)]
pub(super) struct State {
    scratch: u32,
    subgroup: u32,
    half: u32,
    types: [u32; 3],
    tile_words: u32,
    groups: usize,
    kplanes: usize,
    banks: usize,
}

impl State {
    pub fn declare(
        module: &mut Module,
        guest: &Guest,
        spec: &Specialization,
        uint: u32,
    ) -> Option<Self> {
        if !spec.cooperative_matrix
            || guest.stage != Stage::Compute
            || spec.subgroup_size != 32
            || guest.local_size[0] % 32 != 0
            || !guest.words.iter().any(|w| w.opcode() == 0x23c)
        {
            return None;
        }
        let threads = guest
            .local_size
            .iter()
            .try_fold(1u32, |a, &b| a.checked_mul(b))?;
        // Specialization carries no host shared-memory limit. Extra quartet
        // scratch must fit Vulkan's guaranteed 32 KiB with guest shared storage;
        // larger workgroups retain the existing pair footprint.
        let quartet_bytes = threads.checked_div(32)?.checked_mul(640 * 4)?;
        let quartet_fits = guest
            .info
            .shared_bytes
            .div_ceil(4)
            .checked_mul(4)?
            .checked_add(quartet_bytes)?
            <= 32768;
        let groups = if quartet_fits && guest.words.windows(4).any(|w| pair::quartet(w).is_some()) {
            2
        } else {
            1
        };
        // Stage both guest K8 slices before either is consumed when the full
        // workgroup footprint fits the guaranteed shared-memory budget. The
        // two MMA instructions remain separate F16 rounding boundaries.
        let double_words = 128 * (2 + groups as u32 * 3);
        let double_fits = threads
            .checked_div(32)?
            .checked_mul(double_words * 4)?
            .checked_add(guest.info.shared_bytes.div_ceil(4).checked_mul(4)?)?
            <= 32768;
        let kplanes = if double_fits && guest.words.iter().any(|&word| depth(word) == Some(16)) {
            2
        } else {
            1
        };
        let tile_words = 128 * (kplanes + groups * (kplanes + 1)) as u32;
        let words = threads.checked_div(32)?.checked_mul(tile_words)?;
        // Leave LDS room for two workgroups at Vulkan's guaranteed budget.
        // Otherwise keep one bank and order each overwrite explicitly.
        let banks = if words
            .checked_mul(2 * 4)?
            .checked_add(guest.info.shared_bytes.div_ceil(4).checked_mul(4)?)?
            <= 32768 / 2
            && guest
                .words
                .iter()
                .filter(|&&word| depth(word).is_some())
                .nth(1)
                .is_some()
        {
            2
        } else {
            1
        };
        module.extension("SPV_KHR_cooperative_matrix");
        module.capability(Capability::CooperativeMatrixKHR);
        module.capability(Capability::Float16);
        let half = module.type_half();
        let length = module.constant(uint, words.checked_mul(banks as u32)?);
        // KHR cooperative load/store interpret the pointed-to storage as matrix
        // components. A u32 therefore carries two F16 components without an
        // unpack-to-F32 conversion or separate scalar shared-memory accesses.
        let array = module.type_array(uint, length);
        let pointer = module.type_pointer(StorageClass::Workgroup, array);
        let scratch = module.variable(pointer, StorageClass::Workgroup);
        let pointer = module.type_pointer(StorageClass::Input, uint);
        let subgroup = module.variable(pointer, StorageClass::Input);
        module.decorate(subgroup, Decoration::BuiltIn(BuiltIn::SubgroupId));
        let scope = module.constant(uint, 3);
        let dimension = module.constant(uint, 16);
        let types = std::array::from_fn(|use_| {
            let use_ = module.constant(uint, use_ as u32);
            module.type_cooperative_matrix(half, scope, dimension, dimension, use_)
        });
        Some(Self {
            scratch,
            subgroup,
            half,
            types,
            tile_words,
            groups,
            kplanes,
            banks,
        })
    }
    pub fn interface(&self) -> [u32; 2] {
        [self.scratch, self.subgroup]
    }
}

impl Gen {
    fn native_matrix_pointer(&mut self, index: u32) -> u32 {
        let state = self.native.as_ref().unwrap().matrix.unwrap();
        let pointer = self
            .module
            .type_pointer(StorageClass::Workgroup, self.uint_ty);
        self.module.access_chain(pointer, state.scratch, &[index])
    }
    fn native_matrix_index(&mut self, base: u32, offset: u32) -> u32 {
        let offset = self.uconst(offset);
        spv_binary!(self.module, OpIAdd, self.uint_ty, base, offset)
    }
    fn native_matrix_put(&mut self, base: u32, offset: u32, value: u32) {
        let index = self.native_matrix_index(base, offset);
        let pointer = self.native_matrix_pointer(index);
        self.coherent_store(pointer, value, StorageClass::Workgroup);
    }
    fn native_matrix_barrier(&mut self) {
        let scope = self.uconst(3);
        let semantics = self.memory_semantics(0x108);
        self.module.emit(OpControlBarrier {
            execution: IdScope::from(scope),
            memory: IdScope::from(scope),
            semantics: IdMemorySemantics::from(semantics),
        });
    }
    pub(super) fn native_cooperative_hmma(&mut self, word: Word, depth: u8) -> Result<(), Error> {
        let layout = self.native_matrix_layout(1, 0);
        let mut operands = operands::Operands::new(&[word], depth);
        let values = self.native_matrix_batch(&[word], &[None], &layout, &mut operands);
        self.native_matrix_export(&values, &layout);
        Ok(())
    }
}
