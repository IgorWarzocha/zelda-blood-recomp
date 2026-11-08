//! One synthetic linked image: MOD0, symbols, and relocation tables in rodata.

use super::linked_emit::{self, DATA_LEN, TEXT};
use super::nso_file::{self, put_i32};

pub(super) struct Sym {
    pub name: &'static str,
    pub value: u64,
    pub defined: bool,
    pub weak: bool,
}

impl Sym {
    pub(super) fn defined(name: &'static str, value: u64) -> Self {
        Self {
            name,
            value,
            defined: true,
            weak: false,
        }
    }

    pub(super) fn import(name: &'static str) -> Self {
        Self {
            name,
            value: 0,
            defined: false,
            weak: false,
        }
    }

    pub(super) fn weak(name: &'static str) -> Self {
        Self {
            name,
            value: 0,
            defined: false,
            weak: true,
        }
    }
}

pub(super) struct Rel {
    pub at: u64,
    pub ty: u32,
    pub sym: u32,
    pub add: i64,
    pub jump: bool,
}

impl Rel {
    pub(super) fn abs(at: u64, sym: u32, add: i64) -> Self {
        Self {
            at,
            ty: crate::dynamic::R_AARCH64_ABS64,
            sym,
            add,
            jump: false,
        }
    }

    pub(super) fn glob(at: u64, sym: u32, add: i64) -> Self {
        Self {
            at,
            ty: crate::dynamic::R_AARCH64_GLOB_DAT,
            sym,
            add,
            jump: false,
        }
    }

    pub(super) fn jump(at: u64, sym: u32, add: i64) -> Self {
        Self {
            at,
            ty: crate::dynamic::R_AARCH64_JUMP_SLOT,
            sym,
            add,
            jump: true,
        }
    }

    pub(super) fn relative(at: u64, add: i64) -> Self {
        Self {
            at,
            ty: crate::dynamic::R_AARCH64_RELATIVE,
            sym: 0,
            add,
            jump: false,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum HashKind {
    Sysv,
    Gnu,
    SysvOverGnu,
    Missing,
}

pub(super) struct Spec {
    pub symbols: Vec<Sym>,
    pub rels: Vec<Rel>,
    pub relr: Vec<u64>,
    pub data_qwords: Vec<(u64, u64)>,
    pub text_words: Vec<(u64, u32)>,
    pub init: Option<u64>,
    pub init_array: Option<u64>,
    pub init_array_size: u64,
    pub bss: u32,
    pub data_off: u64,
    pub compress: u8,
    pub zero_csize: bool,
    pub hash: HashKind,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            symbols: vec![Sym::defined("nnMain", 0x80)],
            rels: vec![Rel::abs(0x10F0, 1, 0)],
            relr: Vec::new(),
            data_qwords: Vec::new(),
            text_words: Vec::new(),
            init: None,
            init_array: None,
            init_array_size: 0,
            bss: 0,
            data_off: 0x1000,
            compress: 0,
            zero_csize: false,
            hash: HashKind::Sysv,
        }
    }
}

pub(super) struct Built {
    pub file: Vec<u8>,
    pub plain: Vec<u8>,
    pub size: u64,
}

pub(super) fn build(spec: &Spec) -> Built {
    assert!(spec.data_off >= 0xB00, "tables sit below the data segment");
    let size = aligned(spec.data_off, spec.bss);
    let mut image = vec![0u8; size as usize];
    image[4..8].copy_from_slice(&0x20u32.to_le_bytes());
    image[0x20..0x24].copy_from_slice(b"MOD0");
    put_i32(&mut image, 0x24, 0xE0);
    image[0x50] = 0xAB;
    image[0x150] = 0xCD;
    linked_emit::fill(&mut image, spec);
    let plain = image.clone();
    let text = image[..TEXT].to_vec();
    let ro = image[TEXT..spec.data_off as usize].to_vec();
    let data = image[spec.data_off as usize..spec.data_off as usize + DATA_LEN as usize].to_vec();
    let file = nso_file::write_nso(
        [
            nso_file::raw(0, text, spec.compress & 1 != 0, spec.zero_csize),
            nso_file::raw(TEXT as u32, ro, spec.compress & 2 != 0, spec.zero_csize),
            nso_file::raw(
                spec.data_off as u32,
                data,
                spec.compress & 4 != 0,
                spec.zero_csize,
            ),
        ],
        spec.bss,
    );
    Built { file, plain, size }
}

fn aligned(data_off: u64, bss: u32) -> u64 {
    let end = data_off + DATA_LEN + u64::from(bss);
    (end + 0xFFF) & !0xFFF
}
