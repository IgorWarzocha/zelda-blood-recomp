//! Ryujinx advertises interlock even for fragment shaders that never use it.
//! Match the working runtime's `vk_pipeline.c` `spirv_fixup_linked` contract:
//! remove only unused declarations, never interlock instructions or modes.

/// The caller has already validated every instruction's word count.
pub(super) fn strip_unused(words: &mut Vec<u32>) {
    let mut declared = false;
    let mut at = 5;
    while at < words.len() {
        let len = (words[at] >> 16) as usize;
        let instruction = &words[at..at + len];
        let op = instruction[0] & 0xffff;
        if matches!(op, 5364 | 5365)
            || (op == 16
                && instruction
                    .get(2)
                    .is_some_and(|mode| (5366..=5371).contains(mode)))
        {
            return;
        }
        declared |= capability(instruction);
        at += len;
    }
    if !declared {
        return;
    }

    let mut write = 5;
    at = 5;
    while at < words.len() {
        let len = (words[at] >> 16) as usize;
        let instruction = &words[at..at + len];
        if !capability(instruction) && !extension(instruction) {
            words.copy_within(at..at + len, write);
            write += len;
        }
        at += len;
    }
    words.truncate(write);
}

fn capability(instruction: &[u32]) -> bool {
    instruction[0] & 0xffff == 17
        && instruction.len() == 2
        && matches!(instruction[1], 5363 | 5372 | 5378)
}

fn extension(instruction: &[u32]) -> bool {
    let name = b"SPV_EXT_fragment_shader_interlock\0";
    if instruction[0] & 0xffff != 10 || instruction.len() != 1 + name.len().div_ceil(4) {
        return false;
    }
    let mut bytes = instruction[1..].iter().flat_map(|word| word.to_le_bytes());
    bytes.by_ref().take(name.len()).eq(name.iter().copied()) && bytes.all(|byte| byte == 0)
}
