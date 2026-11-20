//! Native instruction dispatch over pure operand and instruction-family decoders.
use crate::error::Error;
use crate::instruction::Word;

mod ir;
pub(crate) use ir::*;
mod operands;
use operands::*;
mod control;
pub(crate) use control::target_index;
use control::*;
mod scalar_float;
use scalar_float::*;
mod conversions;
use conversions::*;
mod scalar_integer;
use scalar_integer::*;
mod moves;
use moves::*;
mod memory;
use memory::*;
mod images;
use images::*;
mod collectives;
use collectives::*;
pub(crate) use operands::{HalfSource, cbuf, half_source, source};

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
            | 0x230
            | 0x430
            | 0x630
            | 0x234
            | 0x434
            | 0x634
            | 0x231
            | 0x431
            | 0x631
            | 0x831
            | 0xa31
            | 0x232
            | 0x832
            | 0xa32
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
            let condition = word.bits(87, 4);
            Ok(Inst::Exit {
                guard,
                condition: Guard {
                    slot: (condition & 7) as u8,
                    negate: condition & 8 != 0,
                    uniform: false,
                },
            })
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
        0x81a => extend(word, guard, mode),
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
        0x805 => zero_special(word, guard, mode),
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
        0x308 | 0x908 | 0xb08 | 0xd08 => mufu(word, guard, mode),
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
        0xe24 | 0x2a5 => imad(word, opcode, guard, mode),
        0x299 | 0x499 | 0x219 | 0xa19 | 0xc19 | 0x419 => shift_any(word, opcode, guard, mode),
        0x300 | 0xd00 | 0x2bd => unary(word, Alu::Flo, guard),
        0x309 | 0xd09 | 0x2bf => unary(word, Alu::Popc, guard),
        0x2be | 0x301 => unary(word, Alu::BitRev, guard),
        0x287 | 0x887 => usel(word, opcode, guard),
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
