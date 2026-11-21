//! Exact inputs to the already constructed banks and global-bound plan. This
//! does not narrow any produced bank, mapping owner, or fallback memory window.
use super::*;
const ALL: u32 = (1 << 18) - 1;

fn prefix(count: u8) -> u32 {
    (1 << count.min(18)) - 1
}

impl Banks {
    pub(in crate::graphics::guest_shaders) fn ubo_inputs(
        &self,
        info: n::ProgramInfo,
        global_access: u32,
    ) -> u32 {
        // roots::windows admits every declared UBO as a readable bound. Keep
        // those inputs even when a particular queued consumer resolves exactly.
        let mut mask = if global_access & n::ACCESS_READ != 0 {
            prefix(info.driver.uniform_buffers)
        } else {
            0
        };
        for (slot, bank) in self.banks.iter().enumerate() {
            match bank {
                Bank::Guest(_) => {
                    let Some(input) = slot.checked_sub(3).filter(|&i| i < 18) else {
                        return ALL;
                    };
                    mask |= 1 << input;
                }
                Bank::Bytes(_) if slot == 0 => {
                    // Preserve the entire serialized C0, including its range
                    // validation and scene/fade readers, not just shader reads.
                    mask |= prefix(if info.stage == n::Stage::Compute {
                        info.driver.uniform_buffers
                    } else {
                        16
                    });
                }
                _ => {}
            }
        }
        mask
    }
}

impl Table<Range, 18> {
    pub(in crate::graphics::guest_shaders) fn selected_equal(
        &self,
        other: &Self,
        mut mask: u32,
    ) -> bool {
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            if self.0[slot] != other.0[slot] {
                return false;
            }
            mask &= mask - 1;
        }
        true
    }
}
