//! Typed native decode results and whole-instruction predication.
use crate::instruction::Word;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Guard {
    pub slot: u8,
    pub negate: bool,
    pub uniform: bool,
}

impl Guard {
    pub(crate) fn always() -> Self {
        Self {
            slot: 7,
            negate: false,
            uniform: false,
        }
    }

    pub(crate) fn is_always(self) -> bool {
        self.slot == 7 && !self.negate
    }
}

/// BRA carries an execution predicate and a separate branch condition.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BranchGuard {
    pub execution: Guard,
    pub condition: Guard,
}

impl BranchGuard {
    pub(crate) fn is_always(self) -> bool {
        self.execution.is_always() && self.condition.is_always()
    }

    pub(crate) fn edge_fact(self, taken: bool) -> Option<(Guard, bool)> {
        if self.condition.is_always() {
            Some((self.execution, taken))
        } else if self.execution.is_always() {
            Some((self.condition, taken))
        } else {
            // A false conjunction does not establish which predicate failed.
            taken.then_some((self.execution, true))
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Val {
    Reg(u8),
    Ur(u8),
    Imm(u32),
    CBuf { bank: u32, byte: u32 },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Operand {
    pub val: Val,
    pub abs: bool,
    pub neg: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Dest {
    Reg(u8),
    Ur(u8),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ConversionRound {
    NearestEven,
    Floor,
    Ceil,
    Trunc,
}

impl ConversionRound {
    pub(super) fn decode(bits: u32) -> Self {
        match bits {
            0 => Self::NearestEven,
            1 => Self::Floor,
            2 => Self::Ceil,
            _ => Self::Trunc,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FloatToInt {
    pub signed: bool,
    pub width: u8,
    pub half_high: Option<bool>,
    pub rounding: ConversionRound,
    pub flush: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct IntToFloat {
    pub signed: bool,
    pub width: u8,
    pub shift: u8,
    pub rounding: ConversionRound,
    pub half: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum MultiplyRound {
    Down,
    Up,
    TowardZero,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Alu {
    FMul,
    FMulDirected {
        round: MultiplyRound,
        flush: bool,
    },
    /// FMUL.DNZ. `flush` is instruction-local FTZ on inputs and output.
    FMulDnz {
        flush: bool,
    },
    FAdd,
    FFma,
    /// Single-round, denormal-preserving FFMA.RZ without DNZ or saturation.
    FFmaRtz,
    /// FFMA.DNZ. A zero factor yields +0 added to c.
    FFmaDnz {
        flush: bool,
    },
    FMin,
    FMax,
    IAdd,
    IMulAdd,
    Shl,
    Shr,
    Sar,
    Lop3 {
        lut: u8,
    },
    F2I(FloatToInt),
    I2F(IntToFloat),
    IMnmx {
        signed: bool,
        select: Guard,
    },
    Mufu {
        op: u8,
    },
    FloatSet {
        cmp: u8,
        combine: u8,
        input: Guard,
        flush: bool,
    },
    Frnd {
        mode: u8,
    },
    MulHi,
    Extend {
        signed: bool,
    },
    LeaHi,
    IAbs,
    Popc {
        invert: bool,
    },
    Flo {
        signed: bool,
        distance: bool,
        invert: bool,
    },
    BitRev,
    PackF16 {
        merge: bool,
    },
    F2ip {
        rounding: ConversionRound,
    },
    Redux,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Cmp {
    Float { code: u8, flush: bool },
    False,
    Lt,
    Eq,
    Le,
    Gt,
    Ne,
    Ge,
    True,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Inst {
    Nop,
    ZeroRegs {
        dest: u8,
        count: u8,
        guard: Guard,
    },
    Native {
        word: Word,
        guard: Guard,
    },
    Exit {
        guard: Guard,
        condition: Guard,
    },
    Kill {
        guard: Guard,
    },
    Branch {
        target: usize,
        guard: BranchGuard,
    },
    Indirect {
        reg: u8,
        uniform: bool,
        guard: Guard,
    },
    Alu {
        dest: Dest,
        op: Alu,
        a: Operand,
        b: Operand,
        c: Operand,
        scale: u32,
        sat: bool,
        guard: Guard,
    },
    SetPred {
        dest: u8,
        second: u8,
        uniform: bool,
        floating: bool,
        cmp: Cmp,
        a: Operand,
        b: Operand,
        signed: bool,
        combine: u8,
        input: Guard,
        ex: Option<Guard>,
        guard: Guard,
    },
    Sel {
        dest: Dest,
        floating: bool,
        cond: Guard,
        a: Operand,
        b: Operand,
        guard: Guard,
    },
    Mem {
        store: bool,
        data: u8,
        addr: u8,
        offset: i32,
        bytes: u8,
        signed: bool,
        words: u8,
        guard: Guard,
    },
    Tex {
        dest: u8,
        index: u32,
        index_reg: Option<u8>,
        dim: u8,
        regs: [u8; 4],
        mask: u8,
        guard: Guard,
    },
    Ipa {
        dest: u8,
        address: u32,
        index: Option<(u8, bool)>,
        centroid: bool,
        flat: bool,
        guard: Guard,
    },
    AttrLoad {
        dest: u8,
        address: u32,
        count: u8,
        guard: Guard,
    },
    AttrStore {
        src: u8,
        address: u32,
        count: u8,
        guard: Guard,
    },
    Special {
        dest: Dest,
        id: u32,
        guard: Guard,
    },
    Barrier,
    Plop {
        dest: u8,
        lut: u8,
        sources: [Guard; 3],
        guard: Guard,
    },
    Ldc {
        dest: u8,
        addr: u8,
        bank: u32,
        offset: i32,
        words: u8,
        flat: bool,
        guard: Guard,
    },
    Swz {
        dest: u8,
        a: u8,
        b: u8,
        lanes: u32,
        guard: Guard,
    },
    Prmt {
        dest: u8,
        a: u8,
        c: u8,
        selector: u32,
        uniform: bool,
        guard: Guard,
    },
    TexSize {
        dest: u8,
        index: u32,
        guard: Guard,
    },
    Shuffle {
        dest: u8,
        src: u8,
        lane: u32,
        lane_reg: Option<u8>,
        guard: Guard,
    },
    Gather {
        dest: u8,
        index: u32,
        x: u8,
        y: u8,
        component: u32,
        guard: Guard,
    },
    QueryLod {
        dest: u8,
        index: u32,
        coords: [u8; 3],
        count: u8,
        guard: Guard,
    },
    TexGrad {
        dest: u8,
        index: u32,
        coords: [u8; 3],
        deriv: u8,
        count: u8,
        mask: u8,
        guard: Guard,
    },
    Fetch {
        dest: u8,
        index: u32,
        coords: [u8; 3],
        count: u8,
        mask: u8,
        guard: Guard,
    },
    R2p {
        src: u8,
        mask: u32,
        byte: u32,
        guard: Guard,
    },
    P2r {
        dest: u8,
        src: u8,
        mask: u32,
        byte: u32,
        uniform: bool,
        guard: Guard,
    },
    Vote {
        dest: Dest,
        pred: Guard,
        op: u8,
        guard: Guard,
    },
    Local {
        store: bool,
        data: u8,
        addr: u8,
        offset: u32,
        bytes: u8,
        signed: bool,
        words: u8,
        guard: Guard,
    },
    CBufLoad {
        dest: u8,
        bank: u32,
        byte: u32,
        words: u8,
        index: Option<u8>,
        guard: Guard,
    },
    Atom {
        dest: u8,
        data: u8,
        addr: u8,
        offset: i32,
        one: bool,
        guard: Guard,
    },
    Match {
        src: u8,
        pred: u8,
        guard: Guard,
    },
    Transpose {
        dest: u8,
        src: u8,
        guard: Guard,
    },
}

impl Inst {
    /// Move execution predication to structured control flow around the whole
    /// instruction. Masking only the destination still performs illegal loads,
    /// atomics and stores for inactive lanes.
    pub(crate) fn take_guard(&mut self) -> Guard {
        let guard = match self {
            Self::Native { guard, .. }
            | Self::ZeroRegs { guard, .. }
            | Self::Alu { guard, .. }
            | Self::SetPred { guard, .. }
            | Self::Sel { guard, .. }
            | Self::Mem { guard, .. }
            | Self::Tex { guard, .. }
            | Self::Ipa { guard, .. }
            | Self::AttrLoad { guard, .. }
            | Self::AttrStore { guard, .. }
            | Self::Special { guard, .. }
            | Self::Plop { guard, .. }
            | Self::Ldc { guard, .. }
            | Self::Swz { guard, .. }
            | Self::Prmt { guard, .. }
            | Self::TexSize { guard, .. }
            | Self::Shuffle { guard, .. }
            | Self::Gather { guard, .. }
            | Self::QueryLod { guard, .. }
            | Self::TexGrad { guard, .. }
            | Self::Fetch { guard, .. }
            | Self::R2p { guard, .. }
            | Self::P2r { guard, .. }
            | Self::Vote { guard, .. }
            | Self::Local { guard, .. }
            | Self::CBufLoad { guard, .. }
            | Self::Atom { guard, .. }
            | Self::Match { guard, .. }
            | Self::Transpose { guard, .. } => guard,
            _ => return Guard::always(),
        };
        let original = *guard;
        *guard = Guard::always();
        original
    }
}
