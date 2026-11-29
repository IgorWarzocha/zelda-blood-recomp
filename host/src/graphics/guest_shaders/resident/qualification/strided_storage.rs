//! Sound host-side CFG verifier for strided readonly SSBO texture-handle loads.
//!
//! Recovers bindless `ImageHandle::Register { uniform: false }` sources (such as
//! clustered shadow-light loops loading handles from a bound `c[0]` SSBO array)
//! directly from guest SASS without modifying `ampere-spirv` or invalidating the
//! AOT shader cache. Any unknown opcode, unproved store/atomic, unproved indirect
//! control flow, predicated write, or conflicting reaching definition degrades
//! conservatively to `None`.
use super::*;
use smallvec::SmallVec;
use std::collections::BTreeSet;

const MAX_INDIRECT_SUCCESSORS: usize = 16384;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) struct StridedLoad {
    /// Byte offset of the SSBO descriptor `(u64 addr, u32 size)` in `c[0]`.
    pub ssbo_byte: u32,
    /// Power-of-2 wrap-proof scan step in bytes (`>= 4`), or exact stride if proven non-wrapping.
    pub step: u32,
    /// Initial byte offset of the `LDG` address modulo `step` (`< step`, 4-byte aligned).
    pub start: u32,
    /// Word offset (in bytes) of the handle register within the `LDG` vector.
    pub word_offset: u32,
    /// Total byte width of the `LDG` instruction (`4`, `8`, or `16`).
    pub width: u32,
    /// Byte offset of the `LDG` instruction within the decoded instruction stream.
    pub instruction: u32,
}

/// Proven global-store SSBO write set with per-slot minimum declared byte
/// extents (`(slot, c0_ssbo_byte, min_size_bytes)`). Only produced when every
/// reachable global store/atomic targets a proven `c[0]` SSBO slot with
/// `ra == RZ` and a non-negative immediate offset.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::graphics::guest_shaders) struct WrittenSsbos {
    pub mask: u32,
    pub bounds: Box<[(u8, u32, u32)]>,
}

#[derive(Default)]
pub(super) struct AnalysisResult {
    pub loads: platform::fast_hash::FastHashMap<u32, StridedLoad>,
    pub written_ssbos: Option<WrittenSsbos>,
}

#[derive(Clone, Copy)]
struct Word([u32; 4]);

impl Word {
    #[inline]
    fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 16 {
            return None;
        }
        Some(Self([
            u32::from_le_bytes(bytes[0..4].try_into().ok()?),
            u32::from_le_bytes(bytes[4..8].try_into().ok()?),
            u32::from_le_bytes(bytes[8..12].try_into().ok()?),
            u32::from_le_bytes(bytes[12..16].try_into().ok()?),
        ]))
    }

    #[inline]
    fn word(self, index: usize) -> u32 {
        self.0[index]
    }

    #[inline]
    fn bits(self, offset: u32, count: u32) -> u32 {
        let shift = offset % 32;
        let mut value = u64::from(self.0[(offset / 32) as usize]) >> shift;
        if shift + count > 32 {
            value |= u64::from(self.0[(offset / 32) as usize + 1]) << (32 - shift);
        }
        (value & ((1u64 << count) - 1)) as u32
    }

    #[inline]
    fn opcode(self) -> u32 {
        self.bits(0, 12)
    }

    /// Execution predicate `p7` (unnegated PT) is unconditional.
    #[inline]
    fn is_unconditional(self) -> bool {
        self.bits(12, 4) == 7
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum UrState {
    Unknown,
    SsboPtrLo(u32),
    SsboPtrHi(u32),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum RegState {
    Unknown,
    /// 32-bit value `v` satisfying `v % step == rem` for all 32-bit inputs
    /// (including wrapping arithmetic), with `step` a power of 2 >= 4 and `rem % 4 == 0`.
    Affine {
        step: u32,
        rem: u32,
    },
    Loaded(StridedLoad),
}

#[derive(Clone, Eq, PartialEq)]
struct State {
    regs: [RegState; 255],
    urs: [UrState; 63],
}

impl State {
    fn top() -> Self {
        Self {
            regs: [RegState::Unknown; 255],
            urs: [UrState::Unknown; 63],
        }
    }

    fn clear_all(&mut self) {
        self.regs.fill(RegState::Unknown);
        self.urs.fill(UrState::Unknown);
    }

    #[inline]
    fn clear_regs(&mut self, start: u32, count: u32) {
        if start >= 255 {
            return;
        }
        let end = start.saturating_add(count).min(255) as usize;
        for reg in &mut self.regs[start as usize..end] {
            *reg = RegState::Unknown;
        }
    }

    #[inline]
    fn clear_urs(&mut self, start: u32, count: u32) {
        if start >= 63 {
            return;
        }
        let end = start.saturating_add(count).min(63) as usize;
        for ur in &mut self.urs[start as usize..end] {
            *ur = UrState::Unknown;
        }
    }

    fn merge(&mut self, incoming: &Self) -> bool {
        let mut changed = false;
        for (dst, &src) in self.regs.iter_mut().zip(&incoming.regs) {
            if *dst != src && *dst != RegState::Unknown {
                *dst = RegState::Unknown;
                changed = true;
            }
        }
        for (dst, &src) in self.urs.iter_mut().zip(&incoming.urs) {
            if *dst != src && *dst != UrState::Unknown {
                *dst = UrState::Unknown;
                changed = true;
            }
        }
        changed
    }
}

/// Analyze `source` once to recover strided readonly SSBO handle loads for any
/// unresolved `ImageHandle::Register { uniform: false }` uses in `targets`.
pub(super) fn analyze(
    source: &n::Source,
    analysis: &n::Analysis,
    targets: &[(u32, u8)],
) -> AnalysisResult {
    let mut result = AnalysisResult::default();
    if targets.is_empty() {
        return result;
    }
    let Some((storage_start, storage_count)) = storage_layout(analysis.program) else {
        return result;
    };
    let Some(words) = parse_words(source.control(), source.code()) else {
        return result;
    };
    if words.is_empty() {
        return result;
    }
    // Reject conservatively if any instruction uses an unmodelled control-flow
    // opcode or an unmodelled store/atomic opcode (only 0x986 STG.E and 0x98e
    // RED.E with proven c[0] SSBO UR base and ra=RZ can be proved disjoint).
    for &w in &words {
        let op = w.opcode();
        if is_unsupported_control_flow(op) || is_unprovable_global_store_or_atomic(op) {
            return result;
        }
    }
    let Some(cfg) = build_cfg(&words, source.code(), analysis.program) else {
        return result;
    };
    let Some(block_in) = solve_dataflow(&words, &cfg, storage_start, storage_count) else {
        return result;
    };

    // Verify all reachable global stores/atomics (`0x986`/`0x98e`) target only
    // proven `c[0]` SSBO slots (with `ra == 255` = RZ, pure `[UR:UR+1 + imm]`,
    // non-negative `imm`, and known write width) and record max end offset/slot.
    let mut written_mask = 0u32;
    let mut written_max_end = [0u32; 32];
    let has_any_store = words.iter().any(|w| matches!(w.opcode(), 0x986 | 0x98e));
    if has_any_store || analysis.global_access & n::ACCESS_WRITE != 0 {
        for (b, block) in cfg.blocks.iter().enumerate() {
            let Some(mut state) = block_in[b].clone() else {
                continue;
            };
            for idx in block.start..block.end {
                let w = words[idx];
                let op = w.opcode();
                if matches!(op, 0x986 | 0x98e) {
                    let ur = w.bits(64, 6);
                    let kind = w.bits(73, 3);
                    let write_bytes = match op {
                        0x986 => match kind {
                            0 | 1 => 1u32,
                            2 | 3 => 2,
                            4 => 4,
                            5 => 8,
                            6 => 16,
                            _ => return result,
                        },
                        0x98e => match kind {
                            0 | 1 | 3 => 4u32,
                            2 | 5 => 8,
                            _ => return result,
                        },
                        _ => return result,
                    };
                    let offset = (w.word(1) as i32) >> 8;
                    if offset < 0 {
                        return result;
                    }
                    let Some(end_byte) = (offset as u32).checked_add(write_bytes) else {
                        return result;
                    };
                    if w.bits(72, 1) != 1
                        || w.bits(76, 1) != 0
                        || w.bits(91, 1) != 1
                        || w.bits(24, 8) != 255
                        || ur >= 62
                    {
                        return result;
                    }
                    let (UrState::SsboPtrLo(lo_byte), UrState::SsboPtrHi(hi_byte)) =
                        (state.urs[ur as usize], state.urs[ur as usize + 1])
                    else {
                        return result;
                    };
                    if lo_byte != hi_byte || lo_byte < storage_start {
                        return result;
                    }
                    let slot = (lo_byte - storage_start) / 16;
                    if slot >= storage_count || slot >= 32 {
                        return result;
                    }
                    written_mask |= 1u32 << slot;
                    let entry = &mut written_max_end[slot as usize];
                    if end_byte > *entry {
                        *entry = end_byte;
                    }
                }
                step_inst(&mut state, idx, w, storage_start, storage_count);
            }
        }
        // If `analysis.global_access` reported a write, only narrow SSBO write
        // permissions when we explicitly observed and proved every store site.
        if analysis.global_access & n::ACCESS_WRITE != 0 && !has_any_store {
            return result;
        }
    }

    // Map each target instruction to its enclosing block and step cleanly to
    // the exact instruction point.
    let mut by_block: platform::fast_hash::FastHashMap<usize, Vec<(usize, u32, u8)>> =
        platform::fast_hash::FastHashMap::default();
    for &(inst_byte, reg) in targets {
        if !inst_byte.is_multiple_of(16) || reg >= 255 {
            continue;
        }
        let idx = (inst_byte / 16) as usize;
        if idx >= words.len() {
            continue;
        }
        let block = cfg.block_of(idx);
        by_block.entry(block).or_default().push((idx, inst_byte, reg));
    }

    for (block_idx, mut queries) in by_block {
        let Some(mut state) = block_in[block_idx].clone() else {
            continue;
        };
        queries.sort_unstable_by_key(|&(idx, _, _)| idx);
        let block = &cfg.blocks[block_idx];
        let mut q = 0;
        for idx in block.start..block.end {
            while q < queries.len() && queries[q].0 == idx {
                let (_, inst_byte, reg) = queries[q];
                if let RegState::Loaded(load) = state.regs[usize::from(reg)] {
                    let slot = (load.ssbo_byte - storage_start) / 16;
                    if slot < 32 && (written_mask & (1u32 << slot)) == 0 {
                        result.loads.insert(inst_byte, load);
                    }
                }
                q += 1;
            }
            if q >= queries.len() {
                break;
            }
            step_inst(&mut state, idx, words[idx], storage_start, storage_count);
        }
    }
    if has_any_store && !result.loads.is_empty() {
        let mut bounds = Vec::new();
        for slot in 0..32u32 {
            if written_mask & (1u32 << slot) != 0 {
                let Some(ssbo_byte) = storage_start.checked_add(slot * 16) else {
                    result.loads.clear();
                    return result;
                };
                bounds.push((slot as u8, ssbo_byte, written_max_end[slot as usize]));
            }
        }
        result.written_ssbos = Some(WrittenSsbos {
            mask: written_mask,
            bounds: bounds.into_boxed_slice(),
        });
    }
    result
}

fn storage_layout(info: n::ProgramInfo) -> Option<(u32, u32)> {
    if info.stage == n::Stage::Compute {
        let layout = info.driver;
        if layout.storage_buffers == 0 {
            return None;
        }
        let mut at = 16u32;
        for count in layout.roots {
            at = at.checked_add(u32::from(count) * 4)?;
            at = at.div_ceil(16) * 16;
        }
        at = at.checked_add(u32::from(layout.uniform_buffers) * 16)?;
        Some((at, u32::from(layout.storage_buffers)))
    } else if let n::DriverKind::Graphics { storage_byte } = info.driver.kind {
        Some((u32::from(storage_byte), 16))
    } else {
        None
    }
}

fn parse_words(control: &[u8], code: &[u8]) -> Option<Vec<Word>> {
    let length = u32::from_le_bytes(control.get(0x38..0x3c)?.try_into().ok()?) as usize;
    if length > code.len() || code.len() < 16 {
        return None;
    }
    let header_word = u32::from_le_bytes(code[0..4].try_into().ok()?);
    let graphics = matches!(header_word & 31, 1 | 2) && (header_word >> 5) & 31 == 4;
    let header = if graphics { 0x80 } else { 0 };
    if length <= header || !(length - header).is_multiple_of(16) {
        return None;
    }
    let count = (length - header) / 16;
    let mut words = Vec::with_capacity(count);
    for chunk in code[header..length].chunks_exact(16) {
        words.push(Word::parse(chunk)?);
    }
    Some(words)
}

#[inline]
fn is_unprovable_global_store_or_atomic(op: u32) -> bool {
    matches!(
        op,
        0x386 | 0x388 | 0x988 | 0x38a | 0x98a | 0xf8c | 0x38c | 0x38d | 0x3a8 | 0x3a9 | 0x9a8
    )
}

#[inline]
fn is_unsupported_control_flow(op: u32) -> bool {
    // Allow direct branches/exits/kills/nops plus 0x949 (proven via immutable C1 jump tables).
    // Reject RET (0x950), UBRX (0x958), and any unmodelled 0x94*/0x95* flow.
    matches!(op, 0x940..=0x95f)
        && !matches!(
            op,
            0x941 | 0x942 | 0x944 | 0x945 | 0x947 | 0x948 | 0x949 | 0x94d | 0x95b
        )
}

fn relative_offset(word: Word, opcode: u32) -> i64 {
    let low = word.word(1) & if opcode == 0x947 { !3 } else { !0 };
    let raw = u64::from(low) | ((u64::from(word.word(2)) & 0x3_ffff) << 32);
    let rel = raw & ((1 << 50) - 1);
    if rel & (1 << 49) != 0 {
        rel as i64 - (1i64 << 50)
    } else {
        rel as i64
    }
}

fn relative_branch_target(index: usize, word: Word, opcode: u32, len: usize) -> Option<usize> {
    let byte = (index as i64)
        .checked_mul(16)?
        .checked_add(16)?
        .checked_add(relative_offset(word, opcode))?;
    if byte < 0 || byte % 16 != 0 {
        return None;
    }
    let target = usize::try_from(byte / 16).ok()?;
    (target < len).then_some(target)
}

#[derive(Clone, Copy)]
struct BoundedDomain {
    first: u32,
    last: u32,
    stride: u32,
    definition: usize,
}

fn bounded_index_domain(words: &[Word], at: usize, reg: u32, depth: usize) -> Option<BoundedDomain> {
    if reg == 255 {
        return Some(BoundedDomain {
            first: 0,
            last: 0,
            stride: 1,
            definition: at,
        });
    }
    if depth >= 16 || reg >= 255 {
        return None;
    }
    for before in (0..at).rev() {
        let w = words[before];
        let op = w.opcode();
        // IMNMX.U32.MIN immediate (0x817): unsigned minimum clamps to 0..=imm.
        if op == 0x817
            && w.is_unconditional()
            && w.bits(16, 8) == reg
            && w.bits(73, 1) == 0
            && w.bits(87, 4) == 7
        {
            return Some(BoundedDomain {
                first: 0,
                last: w.word(1),
                stride: 1,
                definition: before,
            });
        }
        // SHF.L.U32 immediate (0x819) with zero high word: left shift by imm < 32.
        if op == 0x819
            && w.is_unconditional()
            && w.bits(16, 8) == reg
            && w.word(2) == 0x0000_06ff
            && w.word(1) < 32
        {
            let shift = w.word(1);
            let inner = bounded_index_domain(words, before, w.bits(24, 8), depth + 1)?;
            if inner.last > u32::MAX >> shift {
                return None;
            }
            return Some(BoundedDomain {
                first: inner.first << shift,
                last: inner.last << shift,
                stride: inner.stride.checked_mul(1u32 << shift)?,
                definition: inner.definition,
            });
        }
        if !preserves_reg_and_fallthrough(w, reg) {
            return None;
        }
    }
    None
}

/// Closed-entry proof for `0x949` (`BRX`) indirect jumps backed by the shader's
/// immutable `c[1]` constant table, mirroring `ampere-spirv::blocks::constant_targets`
/// (with per-site bounded `IMNMX + SHF + LDC c[1]` narrowing when proven).
fn prove_c1_indirect_targets(
    words: &[Word],
    code: &[u8],
    info: n::ProgramInfo,
    direct_targets: &BTreeSet<usize>,
) -> Option<platform::fast_hash::FastHashMap<usize, Vec<usize>>> {
    let len = words.len();
    let lo = info.constants_offset as usize;
    let hi = lo.checked_add(info.constants_bytes as usize)?;
    let constants = code.get(lo..hi)?;
    if constants.is_empty() {
        return None;
    }
    let mut all_targets = BTreeSet::from([0usize]);
    for chunk in constants.chunks_exact(4) {
        let target = (u32::from_le_bytes(chunk.try_into().unwrap()) >> 4) as usize;
        if target < len {
            all_targets.insert(target);
        }
    }
    let mut entries = all_targets.clone();
    entries.extend(direct_targets.iter().copied());
    let fallback: Vec<usize> = all_targets.into_iter().collect();

    let mut per_site = platform::fast_hash::FastHashMap::default();
    let mut total_edges = 0usize;
    for (at, &w) in words.iter().enumerate() {
        if w.opcode() != 0x949 {
            continue;
        }
        if !w.is_unconditional() || w.word(2) & !0x3_ffff != 0x0380_0000 {
            return None;
        }
        let base_byte = (at as i64)
            .checked_mul(16)?
            .checked_add(16)?
            .checked_add(relative_offset(w, 0x947))?;
        if base_byte != 0 {
            return None;
        }
        let reg = w.bits(24, 8);
        if reg >= 255 {
            return None;
        }
        let mut load = None;
        for before in (0..at).rev() {
            let bw = words[before];
            if bw.opcode() == 0xb82
                && bw.is_unconditional()
                && bw.bits(16, 8) == reg
                && bw.bits(54, 5) == 1
                && bw.bits(73, 3) == 4
                && bw.bits(78, 2) == 0
            {
                load = Some(before);
                break;
            }
            if !preserves_reg_and_fallthrough(bw, reg) {
                break;
            }
        }
        let load = load?;
        if entries.range(load + 1..=at).next().is_some() {
            return None;
        }
        // Try per-site bounded C1 jump-table slice so disjoint switch tables
        // do not create spurious back-edges across unrelated shader phases.
        let lw = words[load];
        let site_targets = (|| {
            let domain = bounded_index_domain(words, load, lw.bits(24, 8), 0)?;
            if entries.range(domain.definition + 1..=at).next().is_some() {
                return None;
            }
            let offset = i64::from(lw.bits(38, 16) as i16);
            let first = u32::try_from(i64::from(domain.first) + offset).ok()?;
            let last = u32::try_from(i64::from(domain.last) + offset).ok()?;
            let end = last.checked_add(4)?;
            if end as usize > constants.len()
                || first % 4 != 0
                || (first != last && domain.stride % 4 != 0)
            {
                return None;
            }
            let count = (u64::from(last - first) / u64::from(domain.stride)) + 1;
            if count > MAX_INDIRECT_SUCCESSORS as u64 {
                return None;
            }
            let mut local = BTreeSet::new();
            for index in 0..count {
                let byte = (u64::from(first) + index * u64::from(domain.stride)) as usize;
                let value = u32::from_le_bytes(constants[byte..byte + 4].try_into().ok()?);
                let target = (value >> 4) as usize;
                if target >= len {
                    return None;
                }
                local.insert(target);
            }
            Some(local.into_iter().collect::<Vec<_>>())
        })()
        .unwrap_or_else(|| fallback.clone());

        total_edges = total_edges.checked_add(site_targets.len())?;
        if total_edges > MAX_INDIRECT_SUCCESSORS {
            return None;
        }
        per_site.insert(at, site_targets);
    }
    if per_site.is_empty() {
        return None;
    }
    Some(per_site)
}

/// Conservative check that `w` neither alters control flow nor writes `reg`.
fn preserves_reg_and_fallthrough(w: Word, reg: u32) -> bool {
    let op = w.opcode();
    if matches!(op, 0x944 | 0x947 | 0x949 | 0x94d | 0x95b) {
        return false;
    }
    let dst = w.bits(16, 8);
    let touches_range = |start: u32, count: u32| reg >= start && reg < start.saturating_add(count);
    match op {
        // Pure non-GPR-writing ops (and uniform-only writers).
        0x918 | 0x941 | 0x942 | 0x945 | 0x948 | 0x91a | 0xb1d | 0x992 | 0x9ab | 0x20b
        | 0x80b | 0xa0b | 0xc0b | 0x20c | 0x80c | 0xa0c | 0xc0c | 0x28c | 0x88c | 0x81c
        | 0x89c | 0x804 | 0x3a1 | 0x322 | 0x324 | 0x924 | 0x9af | 0x234 | 0x434 | 0x634
        | 0x387 | 0x987 | 0x986 | 0x98e | 0xb9b | 0x59f | 0xfae | 0xab9 | 0xabb | 0x2a5
        | 0x8a5 | 0xc82 | 0x882 | 0x287 | 0x887 | 0x883 | 0x9c3 | 0x290 | 0x890 | 0x291
        | 0x891 | 0x292 | 0x892 | 0x299 | 0x499 | 0x899 | 0x2a4 | 0x4a4 | 0x8a4
        | 0x3c2 | 0x3c4 | 0x886 | 0x2bd | 0x2be | 0x2bf => true,

        // Multi-GPR writers.
        0x381 | 0x981 | 0x983 | 0x984 | 0xb82 => {
            let count = match w.bits(73, 3) {
                5 => 2,
                6 => 4,
                _ => 1,
            };
            !touches_range(dst, count)
        }
        0x83b => !touches_range(dst, 1 << w.bits(72, 2)),
        0x805 => !touches_range(dst, 1 + w.bits(80, 1)),
        0x321 => !touches_range(dst, 4),
        0x225 | 0x625 | 0x825 | 0x23c | 0x227 | 0x827 | 0xa27 => !touches_range(dst, 2),
        0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb66 | 0xf66
        | 0x367 | 0xb6c | 0xf6c | 0xb6f | 0x370 => !texture_dest_regs(w).contains(&reg),
        0xb97 | 0x593 => {
            let second = w.bits(64, 8);
            !touches_range(dst, 4) && (second >= 255 || !touches_range(second, 2))
        }

        // Single-GPR writers.
        0x202 | 0x802 | 0xa02 | 0xc02 | 0x220 | 0x820 | 0xa20 | 0xc20 | 0x221 | 0x421
        | 0x621 | 0x821 | 0xa21 | 0xe21 | 0x223 | 0x423 | 0x623 | 0x823 | 0xa23 | 0xc23
        | 0xe23 | 0x209 | 0x809 | 0xa09 | 0xc09 | 0x207 | 0x807 | 0xa07 | 0xc07 | 0x208
        | 0x808 | 0xa08 | 0xc08 | 0x20a | 0x80a | 0xa0a | 0xc0a | 0x210 | 0x810 | 0xa10
        | 0xc10 | 0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x212 | 0x812
        | 0xa12 | 0xc12 | 0x217 | 0x817 | 0xa17 | 0xc17 | 0x211 | 0x811 | 0xa11 | 0xc11
        | 0x213 | 0xa13 | 0xc13 | 0x819 | 0x219 | 0x419 | 0xa19 | 0xc19 | 0x245 | 0xa45
        | 0xc45 | 0x306 | 0xd06 | 0x305 | 0x905 | 0xb05 | 0xd05 | 0x307 | 0xb07 | 0x308
        | 0x908 | 0xb08 | 0xd08 | 0x816 | 0x589 | 0x989 | 0xf89 | 0x803 | 0x806 | 0x23e
        | 0x300 | 0xd00 | 0x309 | 0xd09 | 0x301 | 0x243 | 0x23a
        | 0x526 | 0x326 | 0x923 | 0x927 | 0x919 | 0x81a | 0x822 | 0x230 | 0x430 | 0x630
        | 0x231 | 0x431 | 0x631 | 0x831 | 0xa31 | 0x232 | 0x832 | 0xa32 | 0x240 | 0x840 => {
            dst != reg
        }

        // Unknown opcode: assume it may clobber `reg`.
        _ => false,
    }
}

struct Block {
    start: usize,
    end: usize,
    succs: SmallVec<[usize; 2]>,
}

struct Cfg {
    blocks: Vec<Block>,
    starts: Vec<usize>,
}

impl Cfg {
    fn block_of(&self, inst: usize) -> usize {
        match self.starts.binary_search(&inst) {
            Ok(i) => i,
            Err(i) => i - 1,
        }
    }
}

fn build_cfg(words: &[Word], code: &[u8], info: n::ProgramInfo) -> Option<Cfg> {
    let len = words.len();
    let mut is_leader = vec![false; len];
    is_leader[0] = true;
    let mut direct_targets = BTreeSet::new();
    let mut has_brx = false;

    for (i, &w) in words.iter().enumerate() {
        match w.opcode() {
            0x947 if w.bits(32, 2) != 2 => {
                let target = relative_branch_target(i, w, 0x947, len)?;
                direct_targets.insert(target);
            }
            0x944 => {
                if w.word(0) & !0xf000 != 0x944 || w.word(2) & !0x3_ffff != 0x03c0_0000 {
                    return None;
                }
                let target = relative_branch_target(i, w, 0x944, len)?;
                direct_targets.insert(target);
            }
            0x949 => {
                has_brx = true;
            }
            _ => {}
        }
    }

    let c1_sites = if has_brx {
        prove_c1_indirect_targets(words, code, info, &direct_targets)?
    } else {
        platform::fast_hash::FastHashMap::default()
    };
    for targets in c1_sites.values() {
        for &t in targets {
            is_leader[t] = true;
        }
    }

    let mut edges: Vec<SmallVec<[usize; 2]>> = Vec::with_capacity(len);
    for (i, &w) in words.iter().enumerate() {
        let fall = (i + 1 < len).then_some(i + 1);
        let mut succ = SmallVec::new();
        match w.opcode() {
            0x94d => {
                let uncond = w.is_unconditional() && w.bits(87, 4) == 7;
                if !uncond
                    && let Some(next) = fall
                {
                    succ.push(next);
                }
            }
            0x95b => {
                if !w.is_unconditional()
                    && let Some(next) = fall
                {
                    succ.push(next);
                }
            }
            0x947 => {
                if w.bits(32, 2) == 2 {
                    if let Some(next) = fall {
                        succ.push(next);
                    }
                } else {
                    let target = relative_branch_target(i, w, 0x947, len)?;
                    is_leader[target] = true;
                    succ.push(target);
                    let uncond = w.is_unconditional() && w.bits(87, 4) == 7;
                    if !uncond
                        && let Some(next) = fall
                    {
                        succ.push(next);
                    }
                }
            }
            0x944 => {
                let target = relative_branch_target(i, w, 0x944, len)?;
                is_leader[target] = true;
                succ.push(target);
                if !w.is_unconditional()
                    && let Some(next) = fall
                {
                    succ.push(next);
                }
            }
            0x949 => {
                let targets = c1_sites.get(&i)?;
                succ.extend(targets.iter().copied());
            }
            _ => {
                if let Some(next) = fall {
                    succ.push(next);
                }
            }
        }
        if matches!(w.opcode(), 0x94d | 0x95b | 0x947 | 0x944 | 0x949)
            && let Some(next) = fall
        {
            is_leader[next] = true;
        }
        edges.push(succ);
    }

    let mut starts = Vec::new();
    for (i, &lead) in is_leader.iter().enumerate() {
        if lead {
            starts.push(i);
        }
    }
    let mut blocks = Vec::with_capacity(starts.len());
    for b in 0..starts.len() {
        let start = starts[b];
        let end = starts.get(b + 1).copied().unwrap_or(len);
        let mut succs = SmallVec::with_capacity(edges[end - 1].len());
        for &target in &edges[end - 1] {
            let block_id = starts.binary_search(&target).unwrap();
            if !succs.contains(&block_id) {
                succs.push(block_id);
            }
        }
        blocks.push(Block { start, end, succs });
    }
    Some(Cfg { blocks, starts })
}

fn solve_dataflow(
    words: &[Word],
    cfg: &Cfg,
    storage_start: u32,
    storage_count: u32,
) -> Option<Vec<Option<State>>> {
    let n = cfg.blocks.len();
    let mut block_in: Vec<Option<State>> = vec![None; n];
    block_in[0] = Some(State::top());

    let mut in_queue = vec![false; n];
    let mut queue = std::collections::VecDeque::with_capacity(n);
    queue.push_back(0);
    in_queue[0] = true;

    let max_steps = n.saturating_mul(16).max(256);
    let mut steps = 0usize;

    while let Some(b) = queue.pop_front() {
        in_queue[b] = false;
        steps += 1;
        if steps > max_steps {
            return None;
        }
        let Some(mut state) = block_in[b].clone() else {
            continue;
        };
        let block = &cfg.blocks[b];
        for idx in block.start..block.end {
            step_inst(&mut state, idx, words[idx], storage_start, storage_count);
        }
        for &succ in &block.succs {
            let changed = match &mut block_in[succ] {
                Some(existing) => existing.merge(&state),
                slot @ None => {
                    *slot = Some(state.clone());
                    true
                }
            };
            if changed && !in_queue[succ] {
                in_queue[succ] = true;
                queue.push_back(succ);
            }
        }
    }
    Some(block_in)
}

fn step_inst(state: &mut State, index: usize, w: Word, storage_start: u32, storage_count: u32) {
    let op = w.opcode();
    let uncond = w.is_unconditional();

    // 1. Track unconditional ULDC.64 of a driver SSBO slot pointer from c[0].
    if uncond
        && matches!(op, 0xab9 | 0xabb)
        && w.bits(73, 3) == 5
        && (op == 0xab9 || w.bits(24, 6) == 63)
    {
        let ud = w.bits(16, 6);
        let bank = w.bits(54, 5);
        let byte = w.bits(38, 16);
        if bank == 0
            && ud < 62
            && byte >= storage_start
            && (byte - storage_start).is_multiple_of(16)
            && (byte - storage_start) / 16 < storage_count
        {
            state.urs[ud as usize] = UrState::SsboPtrLo(byte);
            state.urs[ud as usize + 1] = UrState::SsboPtrHi(byte);
            return;
        }
    }

    // 2. Track unconditional MOV.R R_dst = R_src (preserving Affine / Loaded).
    if uncond && op == 0x202 && w.bits(72, 4) == 15 && w.bits(40, 24) == 0 {
        let rd = w.bits(16, 8);
        let rb = w.bits(32, 8);
        if rd < 255 {
            state.regs[rd as usize] = if rb < 255 {
                state.regs[rb as usize]
            } else {
                RegState::Unknown
            };
        }
        return;
    }

    // 3. Track unconditional IMAD.I R_dst = R_a * imm + RZ (wrap-proof step = 1 << tz(imm)).
    if uncond
        && op == 0x824
        && w.bits(74, 1) == 0
        && w.bits(75, 1) == 0
        && w.bits(64, 8) == 255
    {
        let rd = w.bits(16, 8);
        let imm = w.word(1);
        if rd < 255 {
            if imm != 0 && imm.is_multiple_of(4) {
                let step = 1u32 << imm.trailing_zeros();
                state.regs[rd as usize] = RegState::Affine { step, rem: 0 };
            } else {
                state.regs[rd as usize] = RegState::Unknown;
            }
        }
        return;
    }

    // 4. Track unconditional LEA.I R_dst = (R_a << shift) + imm.
    if uncond
        && op == 0x811
        && w.bits(80, 1) == 0
        && w.bits(74, 1) == 0
        && w.bits(72, 1) == 0
    {
        let rd = w.bits(16, 8);
        let shift = w.bits(75, 5);
        let imm = w.word(1);
        if rd < 255 {
            if (2..32).contains(&shift) && imm.is_multiple_of(4) {
                let step = 1u32 << shift;
                state.regs[rd as usize] = RegState::Affine {
                    step,
                    rem: imm & (step - 1),
                };
            } else {
                state.regs[rd as usize] = RegState::Unknown;
            }
        }
        return;
    }

    // 5. Track unconditional IADD3.I R_dst = R_a + imm + RZ preserving Affine congruence.
    if uncond
        && op == 0x810
        && w.bits(72, 1) == 0
        && w.bits(74, 1) == 0
        && w.bits(75, 1) == 0
        && w.bits(64, 8) == 255
    {
        let rd = w.bits(16, 8);
        let ra = w.bits(24, 8);
        let imm = w.word(1);
        if rd < 255 {
            let next = if ra < 255
                && imm.is_multiple_of(4)
                && let RegState::Affine { step, rem } = state.regs[ra as usize]
            {
                RegState::Affine {
                    step,
                    rem: rem.wrapping_add(imm) & (step - 1),
                }
            } else {
                RegState::Unknown
            };
            state.regs[rd as usize] = next;
        }
        return;
    }

    // 6. Track unconditional LDG.E [UR_base:UR_base+1 + zext64(R_addr)] (0x981).
    if uncond
        && op == 0x981
        && w.bits(76, 1) == 0
        && w.bits(72, 1) == 1
        && w.bits(90, 1) == 0
        && w.bits(91, 1) == 1
        && matches!(w.bits(73, 3), 4..=6)
    {
        let kind = w.bits(73, 3);
        let words = 1u32 << (kind - 4);
        let rd = w.bits(16, 8);
        let ra = w.bits(24, 8);
        let ur = w.bits(32, 6);
        let offset = (w.word(1) as i32) >> 8;
        if offset == 0
            && ur < 62
            && ra < 255
            && let (UrState::SsboPtrLo(lo_byte), UrState::SsboPtrHi(hi_byte)) =
                (state.urs[ur as usize], state.urs[ur as usize + 1])
            && lo_byte == hi_byte
            && let RegState::Affine { step, rem } = state.regs[ra as usize]
        {
            let width = words * 4;
            let inst_byte = (index as u32) * 16;
            for part in 0..words {
                let dst = rd.saturating_add(part);
                if dst < 255 {
                    state.regs[dst as usize] = RegState::Loaded(StridedLoad {
                        ssbo_byte: lo_byte,
                        step,
                        start: rem,
                        word_offset: part * 4,
                        width,
                        instruction: inst_byte,
                    });
                }
            }
            return;
        }
    }

    // 7. Conservative clobber for all other instructions (including predicated ops).
    clobber(state, w);
}

fn clobber(state: &mut State, w: Word) {
    let op = w.opcode();
    let dst = w.bits(16, 8);
    match op {
        // Control flow, barriers, compares/predicates, stores, and no-GPR/UR ops.
        0x918 | 0x941 | 0x942 | 0x944 | 0x945 | 0x947 | 0x948 | 0x949 | 0x94d | 0x95b | 0x91a
        | 0xb1d | 0x992 | 0x9ab | 0x20b | 0x80b | 0xa0b | 0xc0b | 0x20c | 0x80c | 0xa0c
        | 0xc0c | 0x28c | 0x88c | 0x81c | 0x89c | 0x804 | 0x3a1 | 0x322 | 0x324 | 0x924
        | 0x9af | 0x234 | 0x434 | 0x634 | 0x387 | 0x987 | 0x986 | 0x98e | 0xb9b | 0x59f
        | 0xfae => {}

        // Multi-register GPR loads/ops.
        0x381 | 0x981 | 0x983 | 0x984 | 0xb82 => {
            let count = match w.bits(73, 3) {
                5 => 2,
                6 => 4,
                _ => 1,
            };
            state.clear_regs(dst, count);
        }
        0x83b => state.clear_regs(dst, 1 << w.bits(72, 2)),
        0x805 => state.clear_regs(dst, 1 + w.bits(80, 1)),
        0x321 => state.clear_regs(dst, 4),
        0x225 | 0x625 | 0x825 | 0x23c | 0x227 | 0x827 | 0xa27 => state.clear_regs(dst, 2),

        // Sampled/fetch/query texture instructions: clear only exact written destination
        // registers per `ampere_spirv::texture::destinations(word, mask.count_ones())`.
        0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb66 | 0xf66
        | 0x367 | 0xb6c | 0xf6c | 0xb6f | 0x370 => {
            for r in texture_dest_regs(w) {
                state.regs[r as usize] = RegState::Unknown;
            }
        }
        // Surface loads/atomics (may write up to 4 regs at dst and 2 at bits(64,8)).
        0xb97 | 0x593 => {
            state.clear_regs(dst, 4);
            let second = w.bits(64, 8);
            if second < 255 {
                state.clear_regs(second, 2);
            }
        }

        // Uniform-register writers.
        0xab9 | 0xabb => {
            let count = if w.bits(73, 3) == 5 { 2 } else { 1 };
            state.clear_urs(w.bits(16, 6), count);
        }
        0x2a5 | 0x8a5 => state.clear_urs(w.bits(16, 6), 2),
        0xc82 | 0x882 | 0x287 | 0x887 | 0x883 | 0x9c3 | 0x290 | 0x890 | 0x291 | 0x891
        | 0x292 | 0x892 | 0x299 | 0x499 | 0x899 | 0x2a4 | 0x4a4 | 0x8a4 | 0x3c2
        | 0x3c4 | 0x886 | 0x2bd | 0x2be | 0x2bf => state.clear_urs(w.bits(16, 6), 1),

        // Single-register GPR writers.
        0x202 | 0x802 | 0xa02 | 0xc02 | 0x220 | 0x820 | 0xa20 | 0xc20 | 0x221 | 0x421
        | 0x621 | 0x821 | 0xa21 | 0xe21 | 0x223 | 0x423 | 0x623 | 0x823 | 0xa23 | 0xc23
        | 0xe23 | 0x209 | 0x809 | 0xa09 | 0xc09 | 0x207 | 0x807 | 0xa07 | 0xc07 | 0x208
        | 0x808 | 0xa08 | 0xc08 | 0x20a | 0x80a | 0xa0a | 0xc0a | 0x210 | 0x810 | 0xa10
        | 0xc10 | 0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x212 | 0x812
        | 0xa12 | 0xc12 | 0x217 | 0x817 | 0xa17 | 0xc17 | 0x211 | 0x811 | 0xa11 | 0xc11
        | 0x213 | 0xa13 | 0xc13 | 0x819 | 0x219 | 0x419 | 0xa19 | 0xc19 | 0x245 | 0xa45
        | 0xc45 | 0x306 | 0xd06 | 0x305 | 0x905 | 0xb05 | 0xd05 | 0x307 | 0xb07 | 0x308
        | 0x908 | 0xb08 | 0xd08 | 0x816 | 0x589 | 0x989 | 0xf89 | 0x803 | 0x806 | 0x23e
        | 0x300 | 0xd00 | 0x309 | 0xd09 | 0x301 | 0x243 | 0x23a
        | 0x526 | 0x326 | 0x923 | 0x927 | 0x919 | 0x81a | 0x822 | 0x230 | 0x430 | 0x630
        | 0x231 | 0x431 | 0x631 | 0x831 | 0xa31 | 0x232 | 0x832 | 0xa32 | 0x240 | 0x840 => {
            state.clear_regs(dst, 1);
        }

        // Unmodelled opcode: wipe all abstract facts to preserve soundness.
        _ => state.clear_all(),
    }
}

/// Exact GPR destination registers written by sampled/fetch/query texture ops,
/// mirroring `ampere_spirv::texture::destinations(word, mask.count_ones())`.
fn texture_dest_regs(w: Word) -> SmallVec<[u32; 4]> {
    let count = w.bits(72, 4).count_ones();
    let first = w.bits(16, 8);
    let second = w.bits(64, 8);
    let half = w.bits(79, 1) != 0;
    let total = if half { count.div_ceil(2) } else { count };
    let mut regs = SmallVec::new();
    for i in 0..total {
        let reg = if half {
            if i == 0 {
                first
            } else if second != 255 {
                second
            } else {
                first.saturating_add(1)
            }
        } else if second != 255 && i >= 2 {
            second.saturating_add(i - 2)
        } else if first == 255 {
            255
        } else {
            first.saturating_add(i)
        };
        if reg < 255 {
            regs.push(reg);
        }
    }
    regs
}
