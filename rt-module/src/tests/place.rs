use super::linked::{self, Rel, Spec, Sym};
use super::{entry, load_one, qword, Scratch};
use crate::{GuestAddr, ModuleName, RelocationBindings};

const ADRP: u32 = 0xB000_0001;
const LDR: u32 = 0xB940_0020;

fn placed() -> Spec {
    let mut spec = Spec::default();
    spec.symbols.push(Sym::defined("foo", 0x40));
    spec.rels.push(Rel::relative(0x1010, 0x55));
    spec.rels.push(Rel::glob(0x1020, 2, 8));
    spec.rels.push(Rel::jump(0x1028, 2, 0x99));
    spec.relr = vec![0x1030, 3];
    spec.data_qwords = vec![(0x1030, 0x11), (0x1038, 7)];
    spec.init = Some(0x80);
    spec.init_array = Some(0x1040);
    spec.init_array_size = 16;
    spec.text_words = vec![(0x90, ADRP), (0x94, LDR)];
    spec
}

#[test]
fn relocates_the_data_segment_and_seals_the_prefix() {
    let spec = placed();
    let built = linked::build(&spec);
    let scratch = Scratch::new("place");
    scratch.write("main", &built.file);
    let loaded = load_one(scratch.path(), built.size).expect("load");
    let base = crate::FIRST_BASE.get();
    assert_eq!(loaded.module.name, ModuleName::Main);
    assert_eq!(loaded.module.base, GuestAddr::new(base));
    assert_eq!(loaded.module.size, 0x2000);
    assert_eq!(loaded.module.text_end, 0x100);
    assert_eq!(loaded.module.data_off, 0x1000);
    assert_eq!(loaded.module.init, Some(GuestAddr::new(base + 0x80)));
    assert_eq!(
        loaded.module.init_array,
        Some(GuestAddr::new(base + 0x1040))
    );
    assert_eq!(loaded.module.init_array_size, 16);
    assert_eq!(loaded.module.ctor_flag, Some(GuestAddr::new(base + 0x1000)));
    assert_eq!(loaded.image().len(), 0x2000);
    assert_eq!(&loaded.image()[..0x1000], &built.plain[..0x1000]);
    assert_eq!(qword(loaded.image(), 0x1010), base + 0x55);
    assert_eq!(qword(loaded.image(), 0x1020), base + 0x48);
    assert_eq!(qword(loaded.image(), 0x1028), base + 0x40);
    assert_eq!(qword(loaded.image(), 0x1030), base + 0x11);
    assert_eq!(qword(loaded.image(), 0x1038), base + 7);
    assert_eq!(qword(loaded.image(), 0x10F0), base + 0x80);
    loaded_again(&scratch, &built);
}

fn loaded_again(scratch: &Scratch, built: &linked::Built) {
    let again = load_one(scratch.path(), built.size).expect("second load");
    assert_eq!(
        again.image(),
        load_one(scratch.path(), built.size).expect("third").image()
    );
    let mut owned = load_one(scratch.path(), built.size).expect("mutate");
    owned.data_mut()[0] ^= 0xff;
    assert_eq!(&owned.image()[..0x1000], &built.plain[..0x1000]);
    let (module, image) = owned.into_image();
    assert_eq!(module.size, image.len() as u64);
}

#[test]
fn layout_order_is_the_vector_order() {
    let main = linked::build(&Spec::default());
    let mut sdk_spec = Spec::default();
    sdk_spec.symbols.clear();
    sdk_spec.rels.clear();
    let sdk = linked::build(&sdk_spec);
    let scratch = Scratch::new("order");
    scratch.write("main", &main.file);
    scratch.write("sdk", &sdk.file);
    let layout = [
        entry(ModuleName::Main, crate::FIRST_BASE.get(), main.size),
        entry(
            ModuleName::Sdk,
            crate::FIRST_BASE.get() + crate::BASE_ALIGN,
            sdk.size,
        ),
    ];
    let loaded =
        crate::load(scratch.path(), &layout, RelocationBindings::NONE).expect("two modules");
    assert_eq!(loaded[0].module.name, ModuleName::Main);
    assert_eq!(loaded[1].module.name, ModuleName::Sdk);
}
