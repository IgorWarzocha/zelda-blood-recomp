//! Exact original-source contracts for the game's pre-UI scene processing.
use super::{Error, Source, Stage};

/// This identifies reviewed instructions, not an admitted runtime transform.
/// All offsets below are bytes in CPU-owned compute driver bank C0. Runtime
/// must validate the original values, resource ancestry, pointer capacities and
/// queued generations before supplying private replacements. No guest ALU,
/// sampling, gather, atomic or barrier operation is removed by this contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScenePostprocessStage {
    /// Fragment interpolants and perspective divide supply shared normalised
    /// D2 coordinates to TEX at body +0x60/+0x70 (handles C2+0x28/+0x20).
    /// Both use implicit derivatives, not TEX.LZ. C3+0x00..0x2c are colour
    /// matrix coefficients; +0x34/+0x38 scale colour, not texture coordinates.
    Composite,
    /// Compute local [192,1,1], pixel domain 32x24 per workgroup. The apron
    /// loads cover 35x27, starting two pixels before the group's pixel origin.
    /// C0+0x60/+0x64 add fetch origins; +0x68/+0x6c are signed MIN clamps.
    /// C0+0x78 is list capacity in records, not bytes. C0+0x110 is the u64
    /// list pointer, +0x120 the u64 counter pointer. Each record is one u32:
    /// x in bits 0..15, y in bits 16..31. Four predicated STGs per invocation
    /// compact selected records using warp ballots/popcounts and reservations.
    /// Counter+0 is atomicAdd record count; counter+4 is atomicMax dispatch X,
    /// ceil(reserved_end/96). Capacity clipping does NOT cap counter+0.
    /// A conservative capacity is 768*groups_x*groups_y records; check integer,
    /// packed-coordinate and actual Vulkan dispatch limits before allocation.
    TileClassify,
    /// Compute local [96,1,1]. C0+0x130 is the u64 counter pointer and +0x1c0
    /// the u64 list pointer, matching TileClassify's +0x120/+0x110 respectively.
    /// index=96*group_x+thread_x; index>=counter[0] exits before list access.
    /// The record's x/4,y/4 fetch the classifier map; x&3,y&3 select its bits.
    /// The indirect X word is counter+4; Y/Z are not written by TileClassify.
    /// C0+0x20/+0x24 also participate in floating coordinate multiplication.
    /// Output operations are storage-image reductions, not ordinary stores.
    TileResolve,
    /// Compute local [128,1,1]. Fetch origins add C0+0x60/+0x64; signed bounds
    /// use +0x68/+0x6c. Normalised-coordinate multiplication/FMA uses floating
    /// +0x10/+0x14. Integer output coordinates add +0x70/+0x74. C0+0x40..0x4c
    /// are colour min/max parameters, not resolution fields. Preserve both
    /// integer fetches and TEX.LZ, and the R32_UINT/RGB9E5 alias relationship.
    Pack,
    /// Compute local [128,1,1], originally producing the already-full-canvas
    /// image. Floating coordinate transforms consume C0+0x30/+0x34, scale/bias
    /// pairs +0x60/+0x68 and +0x64/+0x6c, and scales +0x78/+0x7c. Integer
    /// indexing multiplies +0x58/+0x5c and adds +0x70/+0x74; output origins add
    /// +0x20/+0x24. C0+0xb0 is a u64 pointer, not a dimension. These read roles
    /// alone do not prove replacement ratios: retain the neural model and its
    /// gathers/stores while validating the actual input/output domain equations.
    Neural,
}

impl Source {
    /// Match the complete SHA-256 derived from immutable original control/code
    /// bytes and their declared lengths, or the exact reviewed Composite
    /// fragment prologue contract (covering all 3D-LUT / grading permutations).
    /// Runtime composite planning still validates the live HDR target, domain,
    /// and replaced HDR descriptor before admitting any companion draw.
    pub fn scene_postprocess_stage(&self) -> Result<Option<ScenePostprocessStage>, Error> {
        *self.scene_stage.get_or_init(|| {
            let info = self.info()?;
            use ScenePostprocessStage::*;
            if info.stage == Stage::Fragment && info.local_size == [1, 1, 1] {
                if is_composite_prologue(self.code()) {
                    return Ok(Some(Composite));
                }
                return Ok(None);
            }
            let (stage, guest_stage, local) =
                match crate::identity::hex_encode(&self.identity()).as_str() {
                    "fd01a0c0c38870fd6d6f323e29f42651fcfbe72ba58a517a97f20093cc4e6c81" => {
                        (TileClassify, Stage::Compute, [192, 1, 1])
                    }
                    "e56708812c5f7f49139149397d651cec85e3764b64e7a0d77fbb89e407eeabef" => {
                        (TileResolve, Stage::Compute, [96, 1, 1])
                    }
                    "b51d54fbe8782e381a1ee42a2723cc2d37b7325f726a1dd44132b0340eefc369" => {
                        (Pack, Stage::Compute, [128, 1, 1])
                    }
                    "a986cd4a1bd9ddea704e835cbd0101847353947b61cfafd02c5d619d396c1582" => {
                        (Neural, Stage::Compute, [128, 1, 1])
                    }
                    _ => return Ok(None),
                };
            if info.stage != guest_stage || info.local_size != local {
                return Err(Error::Code);
            }
            Ok(Some(stage))
        })
    }
}

/// Reviewed 8-instruction Composite prologue at body +0x00..+0x70 (code +0x80..+0x100):
/// 3x IPA (attrs 0x1f/0x20/0x21), MUFU.RCP, 2x FMUL, then implicit-LOD 2D TEX
/// sampling C2+0x28 and C2+0x20. Covers all 700+ grading / 3D-LUT permutations.
fn is_composite_prologue(code: &[u8]) -> bool {
    if code.len() < 0x100 || code.len() > 0x1800 {
        return false;
    }
    let word = |i: usize| -> (u64, u64) {
        let at = 0x80 + i * 16;
        let lo = u64::from_le_bytes(code[at..at + 8].try_into().unwrap());
        let hi = u64::from_le_bytes(code[at + 8..at + 16].try_into().unwrap());
        (lo, hi)
    };
    let expected_ops = [0x326u64, 0x326, 0x326, 0x308, 0x220, 0x220, 0xb60, 0xb60];
    for (i, &want_op) in expected_ops.iter().enumerate() {
        let (lo, hi) = word(i);
        if (lo & 0xfff) != want_op {
            return false;
        }
        if i < 3 && (hi & 0xff) != (0x1f + i as u64) {
            return false;
        }
    }
    let check_tex2d = |i: usize, want_off: u64| -> bool {
        let (lo, hi) = word(i);
        let dim = (lo >> 61) & 0x7;
        let lod = (hi >> 23) & 0x7;
        let off = (lo >> 38) & 0xffff;
        dim == 1 && lod == 0 && off == want_off
    };
    check_tex2d(6, 0x28) && check_tex2d(7, 0x20)
}
