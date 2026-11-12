//! Keep value-numbering state local for exceptionally large native CFGs.
use super::Artifact;

// SPIRV-Tools global redundancy elimination retains function-wide value-number
// state. A captured 27,835-block function exceeded 19 GiB in this pass alone.
const MAX_GLOBAL_BLOCKS: usize = 8192;

pub(in crate::native) fn large_cfg(artifact: &Artifact) -> bool {
    let mut blocks = 0;
    let mut at = 5;
    while let Some(&word) = artifact.spirv.get(at) {
        let size = (word >> 16) as usize;
        if size == 0 || at + size > artifact.spirv.len() {
            return false;
        }
        match word & 0xffff {
            54 => blocks = 0,
            248 => {
                blocks += 1;
                if blocks > MAX_GLOBAL_BLOCKS {
                    return true;
                }
            }
            _ => (),
        }
        at += size;
    }
    false
}

pub(in crate::native) fn cache_key(normal: &[u8; 32]) -> [u8; 32] {
    let mut bytes = normal.to_vec();
    bytes.extend_from_slice(env!("ZELDA_SPIRV_LARGE_CFG_POLICY").as_bytes());
    bytes.extend_from_slice(&(MAX_GLOBAL_BLOCKS as u64).to_le_bytes());
    crate::sha256::sha256(&bytes)
}

pub(super) fn options(large: bool) -> Vec<&'static str> {
    let mut options: Vec<_> = env!("ZELDA_SPIRV_NORMAL_OPTIONS")
        .split_whitespace()
        .collect();
    if large {
        assert_eq!(options.pop(), Some("-O"));
        options.extend(env!("ZELDA_SPIRV_LARGE_CFG_OPTIONS").split_whitespace());
    }
    options.extend(["-", "-o", "-"]);
    options
}
