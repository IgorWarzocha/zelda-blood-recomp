use crate::error::Error;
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
pub(crate) enum Alu {
    FMul,
    FAdd,
    FFma,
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
    F2I {
        signed: bool,
    },
    I2F {
        signed: bool,
    },
    IMnmx {
        signed: bool,
        select: Guard,
    },
    Mufu {
        op: u8,
    },
    HAdd2,
    Bits {
        cmp: Cmp,
        floating: bool,
        signed: bool,
    },
    Frnd {
        mode: u8,
    },
    MulHi,
    Sext,
    LeaHi,
    IAbs,
    Popc,
    Flo,
    BitRev,
    PackF16,
    HMul2,
    HFma,
    F2ip,
    Redux,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Cmp {
    Float(u8),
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
    Native {
        word: Word,
        guard: Guard,
    },
    Exit {
        guard: Guard,
    },
    Kill {
        guard: Guard,
    },
    Branch {
        target: usize,
        guard: Guard,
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

pub(crate) fn decode(words: &[Word]) -> Result<Vec<Inst>, Error> {
    let mut insts = Vec::with_capacity(words.len());
    for (index, word) in words.iter().copied().enumerate() {
        insts.push(one(index, word, words.len())?);
    }
    Ok(insts)
}

fn one(index: usize, word: Word, len: usize) -> Result<Inst, Error> {
    let opcode = alias(word.opcode());
    let guard = guard(word);
    let mode = Error::Mode {
        index,
        opcode: word.opcode(),
    };
    let unknown = Error::Opcode {
        index,
        opcode: word.opcode(),
    };
    if matches!(
        word.opcode(),
        0x324
            | 0x211
            | 0x811
            | 0xa11
            | 0xc11
            | 0x291
            | 0x891
            | 0x224
            | 0x424
            | 0x624
            | 0x824
            | 0xa24
            | 0xc24
            | 0xe24
            | 0x2a4
            | 0x4a4
            | 0x8a4
            | 0x225
            | 0x227
            | 0x625
            | 0x825
            | 0x827
            | 0xa27
            | 0x2a5
            | 0x8a5
            | 0xfae
            | 0x91a
            | 0x9af
            | 0x899
            | 0x299
            | 0x499
            | 0xb82
            | 0xab9
            | 0xabb
            | 0x209
            | 0x809
            | 0xa09
            | 0xc09
            | 0x219
            | 0x819
            | 0xa19
            | 0xc19
            | 0x924
            | 0x210
            | 0x810
            | 0xa10
            | 0xc10
            | 0x290
            | 0x890
            | 0x212
            | 0x812
            | 0xa12
            | 0xc12
            | 0x292
            | 0x892
            | 0x81c
            | 0x89c
            | 0x23c
            | 0x240
            | 0x840
            | 0x83b
            | 0x23a
            | 0x806
            | 0x886
            | 0x589
            | 0x989
            | 0xf89
            | 0x3a1
            | 0x3c4
            | 0x3c2
            | 0x387
            | 0x983
            | 0x987
            | 0x388
            | 0x984
            | 0x988
            | 0x381
            | 0x981
            | 0x386
            | 0x986
            | 0x992
            | 0x9ab
            | 0xb1d
            | 0x923
            | 0x927
            | 0xb60
            | 0xf60
            | 0x361
            | 0xb63
            | 0xf63
            | 0xb69
            | 0xf69
            | 0x36a
            | 0xb66
            | 0xf66
            | 0x367
            | 0xb6c
            | 0xf6c
            | 0xb6f
            | 0x370
            | 0xb97
            | 0xb9b
            | 0x593
            | 0x59f
            | 0x998
            | 0x99c
            | 0x98e
            | 0x9a8
            | 0x3a8
            | 0x3a9
            | 0xf8c
            | 0x38c
            | 0x38d
    ) {
        return Ok(Inst::Native { word, guard });
    }
    match opcode {
        0x918 => {
            if word.word(1) != 0 || word.word(2) != 0 {
                return Err(mode);
            }
            Ok(Inst::Nop)
        }
        0x941 | 0x942 | 0x945 | 0x948 | 0x91a | 0xb1d => Ok(Inst::Nop),
        0x992 | 0x9ab => Ok(Inst::Barrier),
        0x94d => {
            if word.bits(84, 2) != 0 {
                return Err(mode);
            }
            Ok(Inst::Exit { guard })
        }
        0x95b => {
            if word.word(1) != 0 || word.word(2) != 0x0380_0000 {
                return Err(mode);
            }
            Ok(Inst::Kill { guard })
        }
        0x947 | 0x944 => branch(index, word, opcode, guard, len),
        0x949 | 0x958 => {
            if !guard.is_always() {
                return Err(mode);
            }
            let expect = if opcode == 0x958 {
                0x0b80_0000
            } else {
                0x0380_0000
            };
            if word.word(2) & !0x3_ffff != expect {
                return Err(mode);
            }
            let relative = relative(word, 0x947);
            if index as i64 * 16 + 16 + relative != 0 {
                return Err(mode);
            }
            if opcode == 0x958 && word.bits(24, 8) >= 64 {
                return Err(mode);
            }
            Ok(Inst::Indirect {
                reg: word.bits(24, 8) as u8,
                uniform: opcode == 0x958,
                guard,
            })
        }
        0x81a => sext(word, guard, mode),
        0x822 => swz(word, guard, mode),
        0xc82 => umov(word, guard, false),
        0x882 => umov(word, guard, true),
        0x3c2 => Ok(Inst::Alu {
            dest: Dest::Ur(word.bits(16, 8) as u8),
            op: Alu::IAdd,
            a: Operand {
                val: Val::Reg(word.bits(24, 8) as u8),
                abs: false,
                neg: false,
            },
            b: zero_op(),
            c: zero_op(),
            scale: 4,
            sat: false,
            guard,
        }),
        0x805 => Ok(Inst::Alu {
            dest: Dest::Reg(word.bits(16, 8) as u8),
            op: Alu::IAdd,
            a: zero_op(),
            b: zero_op(),
            c: zero_op(),
            scale: 4,
            sat: false,
            guard,
        }),
        0x919 => special(word, Dest::Reg(word.bits(16, 8) as u8), guard, mode),
        0x202 | 0x802 | 0xa02 | 0xc02 => mov(word, guard, mode),
        0x220 | 0x820 | 0xa20 | 0xc20 => float_bin(word, Alu::FMul, true, guard, mode),
        0x221 | 0x421 | 0x621 | 0x821 | 0xa21 | 0xe21 => {
            float_bin(word, Alu::FAdd, false, guard, mode)
        }
        0x223 | 0x423 | 0x623 | 0x823 | 0xa23 | 0xc23 | 0xe23 => float_tri(word, guard, mode),
        0x209 | 0x809 | 0xa09 | 0xc09 => float_minmax(word, guard, mode),
        0x207 | 0x807 | 0xa07 | 0xc07 => sel(word, false, guard, mode),
        0x208 | 0x808 | 0xa08 | 0xc08 => sel(word, true, guard, mode),
        0x20a | 0x80a | 0xa0a | 0xc0a => fset(word, guard, mode),
        0x20b | 0x80b | 0xa0b | 0xc0b => setp(word, true, guard, mode),
        0x20c | 0x80c | 0xa0c | 0xc0c => setp(word, false, guard, mode),
        0x210 | 0x810 | 0xa10 | 0xc10 | 0x890 | 0x290 => iadd(word, opcode, guard, mode),
        0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0x2a4 | 0x8a4 => {
            imad(word, opcode, guard, mode)
        }
        0x212 | 0x812 | 0xa12 | 0xc12 | 0x292 | 0x892 => lop3(word, opcode, guard, mode),
        0x217 | 0x817 | 0xa17 | 0xc17 => imnmx(word, guard, mode),
        0x211 | 0x811 | 0xa11 | 0xc11 | 0x291 | 0x891 => lea(word, opcode, guard, mode),
        0x213 | 0xa13 | 0xc13 => iabs(word, guard, mode),
        0x819 => shift_imm(word, guard, mode),
        0x245 | 0xa45 | 0xc45 | 0x306 | 0xd06 => i2f(word, guard, mode),
        0x305 | 0x905 | 0xb05 | 0xd05 => f2i(word, opcode, guard, mode),
        0x307 | 0xb07 => frnd(word, guard, mode),
        0x308 | 0x908 | 0xb08 | 0xd08 => mufu(word, opcode, guard, mode),
        0x816 => prmt(word, guard, mode),
        0x825 | 0x827 => mulhi(word, guard, mode),
        0x899 => ushf(word, guard),
        0xb6f => txq(word, guard, mode),
        0x589 | 0xf89 | 0x989 => shfl(word, opcode, guard, mode),
        0x804 => r2p(word, guard, mode),
        0x803 => p2r(word, guard, mode),
        0x806 | 0x886 => vote(word, opcode, guard, mode),
        0xb63 | 0xf63 => gather(word, guard),
        0xb69 | 0xf69 | 0x36a => query_lod(word, opcode, guard),
        0xb66 => fetch(word, guard),
        0xb6c => tex_grad(word, guard, mode),
        0x387 | 0x983 | 0x987 | 0x388 | 0x984 | 0x988 => local(word, opcode, guard, mode),
        0x23e => pack_f16(word, guard, mode),
        0x232 | 0x832 | 0xa32 => half_mul(word, guard, mode),
        0xe24 | 0x2a5 => imad(word, opcode, guard, mode),
        0x299 | 0x499 | 0x219 | 0xa19 | 0xc19 | 0x419 => shift_any(word, opcode, guard, mode),
        0x300 | 0xd00 | 0x2bd => unary(word, Alu::Flo, guard),
        0x309 | 0xd09 | 0x2bf => unary(word, Alu::Popc, guard),
        0x2be | 0x301 => unary(word, Alu::BitRev, guard),
        0x287 | 0x887 => usel(word, opcode, guard),
        0x231 | 0x431 | 0x631 | 0x831 | 0xa31 => hfma(word, guard),
        0x83b => Ok(Inst::Local {
            store: false,
            data: word.bits(16, 8) as u8,
            addr: word.bits(24, 8) as u8,
            offset: word.bits(40, 24),
            bytes: 4,
            signed: false,
            words: 1 << word.bits(72, 2).min(2) as u8,
            guard,
        }),
        0x883 => Ok(Inst::P2r {
            dest: word.bits(16, 8) as u8,
            src: 255,
            mask: word.word(1) & 0x7f,
            byte: 0,
            uniform: true,
            guard,
        }),
        0x243 => f2ip(word, guard),
        0x9c3 => special(word, Dest::Ur(word.bits(16, 8) as u8), guard, mode),
        0x28c | 0x88c => ucmp(word, opcode, guard),
        0xabb => uldc_indexed(word, guard, mode),
        0x98e | 0x9a8 | 0x3a8 | 0x3a9 | 0xf8c | 0x38c => atom(word, guard),
        0x234 | 0x434 => setp(word, true, guard, mode),
        0x593 | 0x59f => surface(word, true, guard),
        0x3a1 => Ok(Inst::Match {
            src: word.bits(24, 8) as u8,
            pred: word.bits(81, 3) as u8,
            guard,
        }),
        0x23a => Ok(Inst::Transpose {
            dest: word.bits(16, 8) as u8,
            src: word.bits(24, 8) as u8,
            guard,
        }),
        0x23c | 0x240 => hfma(word, guard),
        0xb97 => surface(word, false, guard),
        0xb9b => surface(word, true, guard),
        0x3c4 => redux(word, guard),
        0x526 => Ok(Inst::Ipa {
            dest: word.bits(16, 8) as u8,
            address: word.bits(64, 8) * 4,
            centroid: false,
            flat: word.bits(78, 1) != 0,
            guard,
        }),
        0x927 => Ok(Inst::Alu {
            dest: Dest::Reg(word.bits(16, 8) as u8),
            op: Alu::IAdd,
            a: Operand {
                val: Val::Reg(word.bits(24, 8) as u8),
                abs: false,
                neg: false,
            },
            b: zero_op(),
            c: zero_op(),
            scale: 4,
            sat: false,
            guard,
        }),
        0x89c => plop(word, guard),
        0x950 => Ok(Inst::Indirect {
            reg: word.bits(24, 8) as u8,
            uniform: false,
            guard,
        }),
        0x923 => Ok(Inst::Alu {
            dest: Dest::Reg(word.bits(16, 8) as u8),
            op: Alu::IAdd,
            a: Operand {
                val: Val::Reg(word.bits(24, 8) as u8),
                abs: false,
                neg: false,
            },
            b: zero_op(),
            c: zero_op(),
            scale: 4,
            sat: false,
            guard,
        }),
        0x230 => hadd(word, guard, mode),
        0x326 => ipa(word, guard, mode),
        0x321 => attr_load(word, guard, mode),
        0x322 => attr_store(word, guard, mode),
        0x381 | 0x981 | 0x386 | 0x986 => mem(word, opcode, guard, mode),
        0xb60 | 0xf60 | 0x361 => tex(word, opcode, guard, mode),
        0x81c => plop(word, guard),
        0xb82 => ldc(word, guard, mode),
        0xab9 => uldc(word, guard, mode),
        _ => Err(unknown),
    }
}

fn alias(opcode: u32) -> u32 {
    match opcode {
        0x4a4 => 0x424,
        0x896 => 0x816,
        0x8a5 => 0x825,
        other => other,
    }
}

fn guard(word: Word) -> Guard {
    let predicate = word.predicate();
    Guard {
        slot: (predicate & 7) as u8,
        negate: predicate & 8 != 0,
        uniform: matches!(
            word.opcode(),
            0x2a4
                | 0x4a4
                | 0x8a4
                | 0x891
                | 0x890
                | 0x290
                | 0x292
                | 0x892
                | 0x291
                | 0x896
                | 0x8a5
                | 0xabb
                | 0xab9
                | 0xc82
                | 0x882
                | 0x899
                | 0x299
                | 0x499
                | 0x28c
                | 0x88c
                | 0x287
                | 0x887
                | 0x89c
                | 0x883
        ),
    }
}

fn zero_op() -> Operand {
    Operand {
        val: Val::Imm(0),
        abs: false,
        neg: false,
    }
}

fn bank(word: Word) -> u32 {
    word.bits(54, 5)
}

fn cbuf(word: Word) -> Result<Val, ()> {
    let byte = word.bits(38, 16);
    let bank = bank(word);
    if word.bits(91, 1) != 0 || (bank >= 18 && bank != 24) || !byte.is_multiple_of(4) {
        return Err(());
    }
    Ok(Val::CBuf { bank, byte })
}

pub(crate) fn source(word: Word, which: u32, floating: bool) -> Result<Operand, ()> {
    let form = word.bits(9, 3);
    if which == 0 {
        return Ok(Operand {
            val: Val::Reg(word.bits(24, 8) as u8),
            abs: floating && word.bits(73, 1) != 0,
            neg: floating && word.bits(72, 1) != 0,
        });
    }
    let wide = if which == 1 {
        matches!(form, 4 | 5 | 6)
    } else {
        matches!(form, 2 | 3 | 7)
    };
    if wide {
        let val = if form == 6 || form == 7 {
            Val::Ur(word.bits(32, 8) as u8)
        } else if form == 4 || form == 2 {
            Val::Imm(word.word(1))
        } else {
            cbuf(word)?
        };
        let (abs, neg) = if matches!(val, Val::Imm(_)) {
            (false, false)
        } else {
            (word.bits(62, 1) != 0, word.bits(63, 1) != 0)
        };
        return Ok(Operand {
            val,
            abs: floating && abs,
            neg: floating && neg,
        });
    }
    let upper = if which == 1 {
        matches!(form, 2 | 3 | 7)
    } else {
        true
    };
    let bit = if upper { 64 } else { 32 };
    let abs_bit = if upper { 74 } else { 62 };
    let neg_bit = if upper { 75 } else { 63 };
    Ok(Operand {
        val: Val::Reg(word.bits(bit, 8) as u8),
        abs: floating && word.bits(abs_bit, 1) != 0,
        neg: floating && word.bits(neg_bit, 1) != 0,
    })
}

fn relative(word: Word, opcode: u32) -> i64 {
    let low = word.word(1) & if opcode == 0x947 { !3 } else { !0 };
    let raw = u64::from(low) | ((u64::from(word.word(2)) & 0x3_ffff) << 32);
    let rel = raw & ((1 << 50) - 1);
    if rel & (1 << 49) != 0 {
        rel as i64 - (1i64 << 50)
    } else {
        rel as i64
    }
}

fn target_index(index: usize, word: Word, opcode: u32, len: usize) -> Result<usize, Error> {
    let byte = index as i64 * 16 + 16 + relative(word, opcode);
    if byte < 0 || byte % 16 != 0 {
        return Err(Error::Mode { index, opcode: 0 });
    }
    let target = (byte / 16) as usize;
    if target >= len {
        return Err(Error::Mode { index, opcode: 0 });
    }
    Ok(target)
}

fn branch(index: usize, word: Word, opcode: u32, guard: Guard, len: usize) -> Result<Inst, Error> {
    let target = target_index(
        index,
        word,
        if opcode == 0x944 { 0x944 } else { 0x947 },
        len,
    )?;
    if opcode == 0x947 && word.bits(32, 2) == 2 {
        return Ok(Inst::Nop);
    }
    Ok(Inst::Branch { target, guard })
}

fn special(word: Word, dest: Dest, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let id = word.bits(72, 8);
    let known = id == 0
        || id == 132
        || (17..=19).contains(&id)
        || (29..=35).contains(&id)
        || (37..=39).contains(&id)
        || (56..=60).contains(&id);
    if word.word(1) != 0 || word.word(2) != id << 8 || !known {
        return Err(mode);
    }
    Ok(Inst::Special { dest, id, guard })
}

fn mov(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(72, 4) != 15 {
        return Err(mode);
    }
    let dest = Dest::Reg(word.bits(16, 8) as u8);
    let val = match word.opcode() {
        0x802 => Val::Imm(word.word(1)),
        0x202 => {
            if word.bits(40, 24) != 0 {
                return Err(mode);
            }
            Val::Reg(word.bits(32, 8) as u8)
        }
        0xa02 => cbuf(word).map_err(|()| mode)?,
        0xc02 => Val::Ur(word.word(1) as u8),
        _ => return Err(mode),
    };
    Ok(Inst::Alu {
        dest,
        op: Alu::IAdd,
        a: Operand {
            val,
            abs: false,
            neg: false,
        },
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn float_bin(word: Word, op: Alu, scaled: bool, guard: Guard, mode: Error) -> Result<Inst, Error> {
    // Scalar floating SAT is bit 77; bit 80 selects denormal/FTZ behaviour.
    let scale = word.bits(84, 3);
    if scaled
        && (word.bits(76, 1) != 0 || scale == 0 || word.bits(81, 3) != 0 || word.bits(87, 4) != 0)
    {
        return Err(mode);
    }
    if !scaled && word.bits(81, 10) != 0 {
        return Err(mode);
    }
    let which_b = if matches!(word.bits(9, 3), 2 | 3 | 7) {
        2
    } else {
        1
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op,
        a: source(word, 0, true).map_err(|()| mode)?,
        b: source(word, which_b, true).map_err(|()| mode)?,
        c: zero_op(),
        scale,
        sat: word.bits(77, 1) != 0,
        guard,
    })
}

fn float_tri(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(76, 1) != 0 {
        return Err(mode);
    }
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::FFma,
        a: source(word, 0, true).map_err(|()| mode)?,
        b: source(word, 1, true).map_err(|()| mode)?,
        c: source(word, 2, true).map_err(|()| mode)?,
        scale: 4,
        sat: word.bits(77, 1) != 0,
        guard,
    })
}

fn float_minmax(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(74, 6) != 0 || word.bits(82, 5) != 0 {
        return Err(mode);
    }
    let op = if word.bits(87, 1) == 0 {
        Alu::FMin
    } else {
        Alu::FMax
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op,
        a: source(word, 0, true).map_err(|()| mode)?,
        b: source(word, 1, true).map_err(|()| mode)?,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn sel(word: Word, floating: bool, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let cond_bits = word.bits(87, 4);
    Ok(Inst::Sel {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        floating,
        cond: Guard {
            slot: (cond_bits & 7) as u8,
            negate: cond_bits & 8 != 0,
            uniform: false,
        },
        a: source(word, 0, floating).map_err(|()| mode)?,
        b: source(word, 1, floating).map_err(|()| mode)?,
        guard,
    })
}

fn setp(word: Word, floating: bool, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let combine = word.bits(74, 2);
    if combine > 2 {
        return Err(mode);
    }
    let raw = if floating {
        word.bits(76, 4)
    } else {
        word.bits(76, 3)
    };
    let cmp = if floating {
        Cmp::Float(raw as u8)
    } else {
        match raw & 7 {
            0 => Cmp::False,
            1 => Cmp::Lt,
            2 => Cmp::Eq,
            3 => Cmp::Le,
            4 => Cmp::Gt,
            5 => Cmp::Ne,
            6 => Cmp::Ge,
            _ => Cmp::True,
        }
    };
    let input = word.bits(87, 4);
    Ok(Inst::SetPred {
        dest: word.bits(81, 3) as u8,
        second: word.bits(84, 3) as u8,
        uniform: false,
        floating,
        cmp,
        a: source(word, 0, floating).map_err(|()| mode)?,
        b: source(word, 1, floating).map_err(|()| mode)?,
        signed: !floating && word.bits(73, 1) != 0,
        combine: combine as u8,
        input: Guard {
            slot: (input & 7) as u8,
            negate: input & 8 != 0,
            uniform: false,
        },
        guard,
    })
}

fn iadd(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let uniform = matches!(opcode, 0x890 | 0x290);
    let a = if uniform {
        Operand {
            val: Val::Ur(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        }
    } else {
        source(word, 0, false).map_err(|()| mode)?
    };
    let b = if uniform {
        Operand {
            val: Val::Ur(word.bits(32, 8) as u8),
            abs: false,
            neg: word.bits(63, 1) != 0,
        }
    } else {
        source(word, 1, false).map_err(|()| mode)?
    };
    let dest = if uniform {
        Dest::Ur(word.bits(16, 8) as u8)
    } else {
        Dest::Reg(word.bits(16, 8) as u8)
    };
    Ok(Inst::Alu {
        dest,
        op: Alu::IAdd,
        a,
        b,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn imad(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if opcode == 0xe24 || opcode == 0x2a5 {
        let uniform = opcode == 0x2a5;
        return Ok(Inst::Alu {
            dest: if uniform {
                Dest::Ur(word.bits(16, 8) as u8)
            } else {
                Dest::Reg(word.bits(16, 8) as u8)
            },
            op: Alu::IMulAdd,
            a: reg_or_ur(word, 24, uniform),
            b: reg_or_ur(word, 32, true),
            c: reg_or_ur(word, 64, uniform),
            scale: 4,
            sat: false,
            guard,
        });
    }
    let uniform = matches!(opcode, 0x2a4 | 0x8a4);
    let a = reg_or_ur(word, 24, uniform);
    let b = if uniform && opcode == 0x8a4 {
        Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        }
    } else if uniform {
        reg_or_ur(word, 32, true)
    } else {
        source(word, 1, false).map_err(|()| mode)?
    };
    let c = reg_or_ur(word, 64, uniform);
    let mut c = c;
    if word.bits(75, 1) != 0 {
        c.neg = !c.neg;
    }
    Ok(Inst::Alu {
        dest: if uniform {
            Dest::Ur(word.bits(16, 8) as u8)
        } else {
            Dest::Reg(word.bits(16, 8) as u8)
        },
        op: Alu::IMulAdd,
        a,
        b,
        c,
        scale: 4,
        sat: false,
        guard,
    })
}

fn lop3(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let uniform = matches!(opcode, 0x292 | 0x892);
    let a = reg_or_ur(word, 24, uniform);
    let b = if opcode == 0x812 {
        Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        }
    } else if uniform {
        reg_or_ur(word, 32, true)
    } else {
        source(word, 1, false).map_err(|()| mode)?
    };
    let c = reg_or_ur(word, 64, uniform);
    Ok(Inst::Alu {
        dest: if uniform {
            Dest::Ur(word.bits(16, 8) as u8)
        } else {
            Dest::Reg(word.bits(16, 8) as u8)
        },
        op: Alu::Lop3 {
            lut: word.bits(72, 8) as u8,
        },
        a,
        b,
        c,
        scale: 4,
        sat: false,
        guard,
    })
}

fn reg_or_ur(word: Word, bit: u32, uniform: bool) -> Operand {
    let raw = word.bits(bit, 8) as u8;
    Operand {
        val: if uniform { Val::Ur(raw) } else { Val::Reg(raw) },
        abs: false,
        neg: false,
    }
}

fn imnmx(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let b = source(word, 1, false).map_err(|()| mode)?;
    let op = Alu::IMnmx {
        signed: word.bits(73, 1) != 0,
        select: guard_field(word, 87),
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op,
        a: Operand {
            val: Val::Reg(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        },
        b,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn lea(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let shift = word.bits(75, 5);
    if word.bits(80, 1) != 0 {
        let amount = 32u32.saturating_sub(shift).min(31);
        let addend = if opcode == 0x811 {
            Operand {
                val: Val::Imm(word.word(1)),
                abs: false,
                neg: false,
            }
        } else {
            source(word, 1, false).map_err(|()| mode)?
        };
        return Ok(Inst::Alu {
            dest: Dest::Reg(word.bits(16, 8) as u8),
            op: Alu::LeaHi,
            a: Operand {
                val: Val::Reg(word.bits(24, 8) as u8),
                abs: false,
                neg: false,
            },
            b: Operand {
                val: Val::Imm(amount),
                abs: false,
                neg: false,
            },
            c: addend,
            scale: 4,
            sat: false,
            guard,
        });
    }
    let base = Operand {
        val: Val::Reg(word.bits(24, 8) as u8),
        abs: false,
        neg: false,
    };
    let index = if opcode == 0x811 {
        Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        }
    } else {
        source(word, 1, false).map_err(|()| mode)?
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::IMulAdd,
        a: index,
        b: Operand {
            val: Val::Imm(1u32 << shift),
            abs: false,
            neg: false,
        },
        c: base,
        scale: 4,
        sat: false,
        guard,
    })
}

fn shift_imm(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let amount = word.word(1);
    if amount > 32 {
        return Err(mode);
    }
    let signed = word.bits(73, 2) == 2;
    let right = word.bits(76, 1) != 0;
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: if !right {
            Alu::Shl
        } else if signed {
            Alu::Sar
        } else {
            Alu::Shr
        },
        a: Operand {
            val: Val::Reg(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        },
        b: Operand {
            val: Val::Imm(amount),
            abs: false,
            neg: false,
        },
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn i2f(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::I2F {
            signed: word.bits(74, 1) != 0,
        },
        a: if word.opcode() == 0xd06 {
            reg_or_ur(word, 32, true)
        } else {
            source(word, 1, false).map_err(|_| mode)?
        },
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn f2i(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let val = if opcode == 0x905 {
        Val::Imm(word.word(1))
    } else if opcode == 0xb05 {
        cbuf(word).map_err(|()| mode)?
    } else if opcode == 0xd05 {
        Val::Ur(word.bits(32, 8) as u8)
    } else {
        Val::Reg(word.bits(32, 8) as u8)
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::F2I {
            signed: word.bits(72, 1) != 0,
        },
        a: Operand {
            val,
            abs: false,
            neg: false,
        },
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn mufu(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let op = word.bits(74, 6);
    if op > 9 || op == 6 || op == 7 {
        return Err(mode);
    }
    let val = if opcode == 0x908 {
        Val::Imm(word.word(1))
    } else if opcode == 0xb08 {
        cbuf(word).map_err(|()| mode)?
    } else if opcode == 0xd08 {
        Val::Ur(word.bits(32, 8) as u8)
    } else {
        source(word, 1, true).map_err(|()| mode)?.val
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::Mufu { op: op as u8 },
        a: Operand {
            val,
            abs: false,
            neg: false,
        },
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn hadd(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::HAdd2,
        a: source(word, 0, false).map_err(|()| mode)?,
        b: source(word, 1, false).map_err(|()| mode)?,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn ipa(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(32, 8) != 255 || word.bits(76, 2) > 1 || word.bits(79, 1) != 0 {
        return Err(mode);
    }
    Ok(Inst::Ipa {
        dest: word.bits(16, 8) as u8,
        address: word.bits(64, 8) * 4,
        centroid: word.bits(76, 2) == 1,
        flat: word.bits(78, 1) != 0,
        guard,
    })
}

fn attr_load(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let address = word.bits(40, 10);
    let count = word.bits(74, 2) + 1;
    if word.bits(77, 1) != 0 || word.bits(24, 8) != 255 || !address.is_multiple_of(4) {
        return Err(mode);
    }
    Ok(Inst::AttrLoad {
        dest: word.bits(16, 8) as u8,
        address,
        count: count as u8,
        guard,
    })
}

fn attr_store(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let address = word.bits(40, 10);
    let count = word.bits(74, 2) + 1;
    if word.bits(77, 1) != 0
        || word.bits(79, 1) != 0
        || word.bits(24, 8) != 255
        || !address.is_multiple_of(4)
    {
        return Err(mode);
    }
    Ok(Inst::AttrStore {
        src: word.bits(32, 8) as u8,
        address,
        count: count as u8,
        guard,
    })
}

fn mem(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let store = opcode == 0x386 || opcode == 0x986;
    let kind = word.bits(73, 3);
    if kind > 6 {
        return Err(mode);
    }
    let (bytes, signed, words) = match kind {
        0 => (1, false, 1),
        1 => (1, true, 1),
        2 => (2, false, 1),
        3 => (2, true, 1),
        4 => (4, false, 1),
        5 => (4, false, 2),
        _ => (4, false, 4),
    };
    let offset = (word.word(1) as i32) >> 8;
    Ok(Inst::Mem {
        store,
        data: word.bits(if store { 32 } else { 16 }, 8) as u8,
        addr: word.bits(24, 8) as u8,
        offset,
        bytes,
        signed,
        words,
        guard,
    })
}

fn tex(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let dim = word.bits(61, 3);
    if dim > 7 {
        return Err(mode);
    }
    let coords = [1u8, 2, 3, 3, 2, 3, 0, 4][dim as usize];
    let (index, index_reg) = if opcode == 0xb60 {
        (word.bits(40, 14), None)
    } else if opcode == 0xf60 {
        (0, Some(word.bits(40, 6) as u8))
    } else {
        (0, Some(word.bits(32, 8) as u8))
    };
    let base = word.bits(24, 8) as u8;
    let mut regs = [255u8; 4];
    for lane in 0..coords.min(4) {
        regs[lane as usize] = base.wrapping_add(lane);
    }
    Ok(Inst::Tex {
        dest: word.bits(16, 8) as u8,
        index,
        index_reg,
        dim: dim as u8,
        regs,
        mask: word.bits(72, 4) as u8,
        guard,
    })
}

fn guard_field(word: Word, bit: u32) -> Guard {
    let value = word.bits(bit, 4);
    Guard {
        slot: (value & 7) as u8,
        negate: value & 8 != 0,
        uniform: false,
    }
}

fn plop(word: Word, guard: Guard) -> Result<Inst, Error> {
    let lut = (word.bits(64, 3) | (word.bits(72, 5) << 3)) as u8;
    Ok(Inst::Plop {
        dest: word.bits(81, 3) as u8,
        lut,
        sources: [
            guard_field(word, 87),
            guard_field(word, 77),
            guard_field(word, 68),
        ],
        guard,
    })
}

fn ldc(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let width = word.bits(73, 3);
    let mode_bits = word.bits(78, 2);
    if width > 5 || (mode_bits != 0 && mode_bits != 2) || (bank(word) >= 18 && bank(word) != 24) {
        return Err(mode);
    }
    let offset = word.bits(38, 16) as i16 as i32;
    Ok(Inst::Ldc {
        dest: word.bits(16, 8) as u8,
        addr: word.bits(24, 8) as u8,
        bank: bank(word),
        offset,
        words: if width == 5 { 2 } else { 1 },
        flat: mode_bits == 2,
        guard,
    })
}

fn fset(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let raw = word.bits(76, 4);
    let cmp = Cmp::Float(raw as u8);
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::Bits {
            cmp,
            floating: true,
            signed: false,
        },
        a: source(word, 0, true).map_err(|()| mode)?,
        b: source(word, 1, true).map_err(|()| mode)?,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn frnd(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::Frnd {
            mode: word.bits(78, 2) as u8,
        },
        a: source(word, 1, true).map_err(|()| mode)?,
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn mulhi(word: Word, guard: Guard, _mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::MulHi,
        a: Operand {
            val: Val::Reg(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        },
        b: Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        },
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn sext(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let width = word.word(1);
    if width == 0 || width > 32 {
        return Err(mode);
    }
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::Sext,
        a: Operand {
            val: Val::Reg(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        },
        b: Operand {
            val: Val::Imm(32 - width),
            abs: false,
            neg: false,
        },
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn umov(word: Word, guard: Guard, immediate: bool) -> Result<Inst, Error> {
    let val = if immediate {
        Val::Imm(word.word(1))
    } else {
        Val::Ur(word.bits(32, 8) as u8)
    };
    Ok(Inst::Alu {
        dest: Dest::Ur(word.bits(16, 8) as u8),
        op: Alu::IAdd,
        a: Operand {
            val,
            abs: false,
            neg: false,
        },
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn swz(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.word(1) > 0xff {
        return Err(mode);
    }
    Ok(Inst::Swz {
        dest: word.bits(16, 8) as u8,
        a: word.bits(24, 8) as u8,
        b: word.bits(64, 8) as u8,
        lanes: word.word(1),
        guard,
    })
}

fn prmt(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.word(1) > 0xffff {
        return Err(mode);
    }
    Ok(Inst::Prmt {
        dest: word.bits(16, 8) as u8,
        a: word.bits(24, 8) as u8,
        c: word.bits(64, 8) as u8,
        selector: word.word(1),
        guard,
    })
}

fn ushf(word: Word, guard: Guard) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Ur(word.bits(16, 8) as u8),
        op: Alu::Shr,
        a: Operand {
            val: Val::Ur(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        },
        b: Operand {
            val: Val::Imm(word.word(1) & 31),
            abs: false,
            neg: false,
        },
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn txq(word: Word, guard: Guard, _mode: Error) -> Result<Inst, Error> {
    Ok(Inst::TexSize {
        dest: word.bits(16, 8) as u8,
        index: word.bits(40, 14),
        guard,
    })
}

fn shfl(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if opcode == 0xf89 && word.word(2) != 0x000e_0000 {
        return Err(mode);
    }
    let lane_reg = (opcode == 0x589).then_some(word.bits(32, 8) as u8);
    Ok(Inst::Shuffle {
        dest: word.bits(16, 8) as u8,
        src: word.bits(24, 8) as u8,
        lane: word.bits(53, 5),
        lane_reg,
        guard,
    })
}

fn r2p(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(16, 8) != 0 || word.word(1) > 0x7f {
        return Err(mode);
    }
    Ok(Inst::R2p {
        src: word.bits(24, 8) as u8,
        mask: word.word(1),
        byte: word.bits(76, 2),
        guard,
    })
}

fn p2r(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.word(1) > 0x7f {
        return Err(mode);
    }
    Ok(Inst::P2r {
        dest: word.bits(16, 8) as u8,
        src: word.bits(24, 8) as u8,
        mask: word.word(1),
        byte: word.bits(76, 2),
        uniform: false,
        guard,
    })
}

fn usel(word: Word, opcode: u32, guard: Guard) -> Result<Inst, Error> {
    let b = if opcode == 0x887 {
        Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        }
    } else {
        reg_or_ur(word, 32, true)
    };
    Ok(Inst::Sel {
        dest: Dest::Ur(word.bits(16, 8) as u8),
        floating: false,
        cond: Guard {
            uniform: true,
            ..guard_field(word, 87)
        },
        a: reg_or_ur(word, 24, true),
        b,
        guard,
    })
}

fn hfma(word: Word, guard: Guard) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::HFma,
        a: reg_or_ur(word, 24, false),
        b: reg_or_ur(word, 32, false),
        c: reg_or_ur(word, 64, false),
        scale: 4,
        sat: false,
        guard,
    })
}

fn vote(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let op = word.bits(72, 2);
    if op > 2 {
        return Err(mode);
    }
    let dest = if opcode == 0x886 {
        Dest::Ur(word.bits(16, 8) as u8)
    } else {
        Dest::Reg(word.bits(16, 8) as u8)
    };
    Ok(Inst::Vote {
        dest,
        pred: guard_field(word, 87),
        op: op as u8,
        guard,
    })
}

fn gather(word: Word, guard: Guard) -> Result<Inst, Error> {
    Ok(Inst::Gather {
        dest: word.bits(16, 8) as u8,
        index: word.bits(40, 14),
        x: word.bits(24, 8) as u8,
        y: word.bits(24, 8).wrapping_add(1) as u8,
        component: word.bits(87, 2),
        guard,
    })
}

fn query_lod(word: Word, _opcode: u32, guard: Guard) -> Result<Inst, Error> {
    let base = word.bits(24, 8) as u8;
    Ok(Inst::QueryLod {
        dest: word.bits(16, 8) as u8,
        index: word.bits(40, 14),
        coords: [base, base.wrapping_add(1), base.wrapping_add(2)],
        count: match word.bits(61, 3) {
            0 => 1,
            2 | 3 => 3,
            _ => 2,
        },
        guard,
    })
}

fn fetch(word: Word, guard: Guard) -> Result<Inst, Error> {
    let base = word.bits(24, 8) as u8;
    let dim = word.bits(61, 3);
    Ok(Inst::Fetch {
        dest: word.bits(16, 8) as u8,
        index: word.bits(40, 14),
        coords: [base, base.wrapping_add(1), base.wrapping_add(2)],
        count: if dim == 2 || dim == 5 { 3 } else { 2 },
        mask: word.bits(72, 4) as u8,
        guard,
    })
}

fn tex_grad(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let dim = word.bits(61, 3);
    if dim != 1 && dim != 5 {
        return Err(mode);
    }
    let base = word.bits(24, 8) as u8;
    Ok(Inst::TexGrad {
        dest: word.bits(16, 8) as u8,
        index: word.bits(40, 14),
        coords: [base, base.wrapping_add(1), base.wrapping_add(2)],
        deriv: word.bits(32, 8) as u8,
        count: if dim == 5 { 3 } else { 2 },
        mask: word.bits(72, 4) as u8,
        guard,
    })
}

fn local(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let store = opcode != 0x983 && opcode != 0x984;
    let kind = word.bits(73, 3);
    if kind > 6 {
        return Err(mode);
    }
    let (bytes, signed, words) = match kind {
        0 => (1, false, 1),
        1 => (1, true, 1),
        2 => (2, false, 1),
        3 => (2, true, 1),
        4 => (4, false, 1),
        5 => (4, false, 2),
        _ => (4, false, 4),
    };
    Ok(Inst::Local {
        store,
        data: word.bits(if store { 32 } else { 16 }, 8) as u8,
        addr: word.bits(24, 8) as u8,
        offset: word.bits(40, 24),
        bytes,
        signed,
        words,
        guard,
    })
}

fn unary(word: Word, op: Alu, guard: Guard) -> Result<Inst, Error> {
    let uniform = matches!(word.opcode(), 0xd00 | 0xd09 | 0x2bd | 0x2bf);
    Ok(Inst::Alu {
        dest: if uniform {
            Dest::Ur(word.bits(16, 8) as u8)
        } else {
            Dest::Reg(word.bits(16, 8) as u8)
        },
        op,
        a: reg_or_ur(
            word,
            if word.opcode() == 0x301 {
                0
            } else if uniform {
                24
            } else {
                32
            },
            uniform,
        ),
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn shift_any(word: Word, opcode: u32, guard: Guard, _mode: Error) -> Result<Inst, Error> {
    let right = word.bits(76, 1) != 0 || opcode == 0x419;
    let (dest, a, b) = if opcode == 0x419 {
        (
            Dest::Reg(word.bits(16, 8) as u8),
            reg_or_ur(word, 64, false),
            Operand {
                val: Val::Imm(32u32.saturating_sub(word.word(1) & 31).min(31)),
                abs: false,
                neg: false,
            },
        )
    } else if opcode == 0x299 || opcode == 0x499 || opcode == 0xc19 {
        (
            Dest::Ur(word.bits(16, 8) as u8),
            reg_or_ur(word, 24, true),
            if opcode == 0x299 || opcode == 0x499 {
                Operand {
                    val: Val::Imm(word.word(1) & 31),
                    abs: false,
                    neg: false,
                }
            } else {
                reg_or_ur(word, 32, true)
            },
        )
    } else {
        (
            Dest::Reg(word.bits(16, 8) as u8),
            reg_or_ur(word, 24, false),
            if opcode == 0xa19 {
                Operand {
                    val: Val::Imm(word.word(1) & 31),
                    abs: false,
                    neg: false,
                }
            } else {
                reg_or_ur(word, 32, false)
            },
        )
    };
    Ok(Inst::Alu {
        dest,
        op: if right { Alu::Shr } else { Alu::Shl },
        a,
        b,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn pack_f16(word: Word, guard: Guard, _mode: Error) -> Result<Inst, Error> {
    let merge = word.bits(78, 1) != 0;
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::PackF16,
        a: reg_or_ur(word, if merge { 64 } else { 24 }, false),
        b: reg_or_ur(word, 32, false),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn half_mul(word: Word, guard: Guard, _mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::HMul2,
        a: reg_or_ur(word, 24, false),
        b: reg_or_ur(word, 32, false),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn f2ip(word: Word, guard: Guard) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::F2ip,
        a: reg_or_ur(word, 32, false),
        b: reg_or_ur(word, 24, false),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn ucmp(word: Word, opcode: u32, guard: Guard) -> Result<Inst, Error> {
    let raw = word.bits(76, 3);
    let cmp = match raw & 7 {
        0 => Cmp::False,
        1 => Cmp::Lt,
        2 => Cmp::Eq,
        3 => Cmp::Le,
        4 => Cmp::Gt,
        5 => Cmp::Ne,
        6 => Cmp::Ge,
        _ => Cmp::True,
    };
    let b = if opcode == 0x88c {
        Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        }
    } else {
        reg_or_ur(word, 32, true)
    };
    Ok(Inst::SetPred {
        dest: word.bits(81, 3) as u8,
        second: word.bits(84, 3) as u8,
        uniform: true,
        floating: false,
        cmp,
        a: reg_or_ur(word, 24, true),
        b,
        signed: word.bits(73, 1) != 0,
        combine: word.bits(74, 2) as u8,
        input: Guard {
            uniform: true,
            ..guard_field(word, 87)
        },
        guard,
    })
}

fn uldc_indexed(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let width = word.bits(73, 3);
    if width > 5 || bank(word) >= 18 {
        return Err(mode);
    }
    Ok(Inst::CBufLoad {
        dest: word.bits(16, 8) as u8,
        bank: bank(word),
        byte: word.bits(38, 16),
        words: if width == 5 { 2 } else { 1 },
        index: Some(word.bits(24, 8) as u8),
        guard,
    })
}

fn atom(word: Word, guard: Guard) -> Result<Inst, Error> {
    let raw = word.bits(40, 24);
    let offset = ((raw << 8) as i32) >> 8;
    Ok(Inst::Atom {
        dest: word.bits(16, 8) as u8,
        data: word.bits(32, 8) as u8,
        addr: word.bits(24, 8) as u8,
        offset,
        one: word.opcode() == 0xf8c,
        guard,
    })
}

fn surface(word: Word, store: bool, guard: Guard) -> Result<Inst, Error> {
    Ok(Inst::Mem {
        store,
        data: word.bits(if store { 32 } else { 16 }, 8) as u8,
        addr: word.bits(24, 8) as u8,
        offset: word.bits(40, 14) as i32,
        bytes: 4,
        signed: false,
        words: 1,
        guard,
    })
}

fn redux(word: Word, guard: Guard) -> Result<Inst, Error> {
    let scale = match word.word(2) {
        0x14000 => 356,
        0x10000 => 354,
        0x4000 => 358,
        0x8000 => 359,
        _ => 349,
    };
    Ok(Inst::Alu {
        dest: Dest::Ur(word.bits(16, 8) as u8),
        op: Alu::Redux,
        a: reg_or_ur(word, 24, false),
        b: zero_op(),
        c: zero_op(),
        scale,
        sat: false,
        guard,
    })
}

fn iabs(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::IAbs,
        a: source(word, 1, false).map_err(|()| mode)?,
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

fn uldc(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let width = word.bits(73, 3);
    if width > 5 {
        return Err(mode);
    }
    let val = cbuf(word).map_err(|()| mode)?;
    let Val::CBuf { bank, byte } = val else {
        return Err(mode);
    };
    Ok(Inst::CBufLoad {
        dest: word.bits(16, 8) as u8,
        bank,
        byte,
        words: if width == 5 { 2 } else { 1 },
        index: None,
        guard,
    })
}
