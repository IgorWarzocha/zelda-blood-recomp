use super::linked::{self, Spec};
use super::{load_one, qword, Scratch};
use crate::{ADDRESS_LIMIT, BASE_ALIGN, FIRST_BASE};

const PACIBSP: u32 = 0xD503_237F;
const ADRP: u32 = 0xB000_0001;
const LDR: u32 = 0xB940_0020;

#[test]
fn pacibsp_moves_the_constructor_pair() {
    let mut spec = Spec::default();
    spec.init = Some(0x80);
    spec.text_words = vec![(0x80, PACIBSP), (0x94, ADRP), (0x98, LDR)];
    let built = linked::build(&spec);
    let scratch = Scratch::new("pac");
    scratch.write("main", &built.file);
    let loaded = load_one(scratch.path(), built.size).expect("load");
    assert_eq!(
        loaded.module.ctor_flag.map(|addr| addr.get()),
        Some(FIRST_BASE.get() + 0x1000)
    );
}

#[test]
fn a_constructor_without_the_adrp_pattern_is_absent() {
    let mut spec = Spec::default();
    spec.init = Some(0x80);
    let built = linked::build(&spec);
    let scratch = Scratch::new("no-ctor");
    scratch.write("main", &built.file);
    let loaded = load_one(scratch.path(), built.size).expect("load");
    assert_eq!(loaded.module.ctor_flag, None);
    assert_eq!(
        loaded.module.init.map(|addr| addr.get()),
        Some(FIRST_BASE.get() + 0x80)
    );
}

#[test]
fn bss_extends_the_aligned_image() {
    let mut spec = Spec::default();
    spec.bss = 0x1000;
    let built = linked::build(&spec);
    let scratch = Scratch::new("bss");
    scratch.write("main", &built.file);
    let loaded = load_one(scratch.path(), built.size).expect("load");
    assert_eq!(loaded.module.size, 0x3000);
    assert_eq!(loaded.image().len(), 0x3000);
    assert!(loaded.image()[0x1100..].iter().all(|byte| *byte == 0));
    assert_eq!(qword(loaded.image(), 0x10F0), FIRST_BASE.get() + 0x80);
}

#[test]
fn a_module_may_end_on_the_address_limit() {
    let mut spec = Spec::default();
    spec.bss = 0x1F_EF00;
    let built = linked::build(&spec);
    assert_eq!(built.size, BASE_ALIGN);
    let base = ADDRESS_LIMIT - built.size;
    let scratch = Scratch::new("limit-ok");
    scratch.write("main", &built.file);
    let loaded = super::load_one_at(scratch.path(), base, built.size).expect("load");
    assert_eq!(loaded.module.base.get() + loaded.module.size, ADDRESS_LIMIT);
    assert_eq!(qword(loaded.image(), 0x10F0), base + 0x80);
}

#[test]
fn compressed_segments_restore_the_prefix() {
    let mut spec = Spec::default();
    spec.compress = 0b111;
    let built = linked::build(&spec);
    let scratch = Scratch::new("lz4");
    scratch.write("main", &built.file);
    let loaded = load_one(scratch.path(), built.size).expect("load");
    assert_eq!(&loaded.image()[..0x1000], &built.plain[..0x1000]);
}

#[test]
fn an_uncompressed_segment_ignores_a_zero_compressed_size() {
    let mut spec = Spec::default();
    spec.zero_csize = true;
    let built = linked::build(&spec);
    let scratch = Scratch::new("csize");
    scratch.write("main", &built.file);
    let loaded = load_one(scratch.path(), built.size).expect("load");
    assert_eq!(&loaded.image()[..0x100], &built.plain[..0x100]);
}
