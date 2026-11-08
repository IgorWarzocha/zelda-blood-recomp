use super::linked::{self, Rel, Spec, Sym};
use super::{entry, load_one, qword, Scratch};
use crate::{GuestAddr, HostSymbol, ModuleName, RelocationBindings, BASE_ALIGN, FIRST_BASE};

fn host<'a>(name: &'a str, address: u64) -> HostSymbol<'a> {
    HostSymbol {
        name,
        address: GuestAddr::new(address),
    }
}

#[test]
fn a_weak_import_writes_zero_and_drops_the_addend() {
    let mut spec = Spec::default();
    spec.symbols.push(Sym::weak("weak_fn"));
    spec.rels.push(Rel::abs(0x1010, 2, 5));
    let built = linked::build(&spec);
    let scratch = Scratch::new("weak");
    scratch.write("main", &built.file);
    let loaded = load_one(scratch.path(), built.size).expect("load");
    assert_eq!(qword(loaded.image(), 0x1010), 0);
}

#[test]
fn an_override_replaces_a_weak_import() {
    let mut spec = Spec::default();
    spec.symbols.push(Sym::weak("weak_fn"));
    spec.rels.push(Rel::abs(0x1010, 2, 4));
    let built = linked::build(&spec);
    let scratch = Scratch::new("weak-over");
    scratch.write("main", &built.file);
    let over = [host("weak_fn", 0x42)];
    let bindings = RelocationBindings {
        overrides: &over,
        observers: &[],
    };
    let layout = [entry(ModuleName::Main, FIRST_BASE.get(), built.size)];
    let loaded = crate::load(scratch.path(), &layout, bindings).expect("load");
    assert_eq!(qword(loaded[0].image(), 0x1010), 0x46);
}

#[test]
fn own_symbols_beat_an_earlier_module_and_imports_follow_load_order() {
    let mut main = Spec::default();
    main.symbols.push(Sym::import("sdk_sym"));
    main.symbols.push(Sym::defined("shared", 0x30));
    main.rels.push(Rel::abs(0x1010, 2, 0));
    main.rels.push(Rel::abs(0x1018, 3, 0));
    let mut sdk = Spec::default();
    sdk.symbols = vec![Sym::defined("sdk_sym", 0x50), Sym::defined("shared", 0x20)];
    sdk.rels = vec![Rel::abs(0x1010, 2, 0)];
    let main_built = linked::build(&main);
    let sdk_built = linked::build(&sdk);
    let scratch = Scratch::new("cross");
    scratch.write("main", &main_built.file);
    scratch.write("sdk", &sdk_built.file);
    let main_base = FIRST_BASE.get();
    let sdk_base = main_base + BASE_ALIGN;
    let layout = [
        entry(ModuleName::Main, main_base, main_built.size),
        entry(ModuleName::Sdk, sdk_base, sdk_built.size),
    ];
    let loaded = crate::load(scratch.path(), &layout, RelocationBindings::NONE).expect("load");
    assert_eq!(qword(loaded[0].image(), 0x1010), sdk_base + 0x50);
    assert_eq!(qword(loaded[0].image(), 0x1018), main_base + 0x30);
    assert_eq!(qword(loaded[1].image(), 0x1010), sdk_base + 0x20);
}

#[test]
fn observers_win_on_jump_slots_and_overrides_win_elsewhere() {
    let mut spec = Spec::default();
    spec.symbols.push(Sym::defined("foo", 0x40));
    spec.rels.push(Rel::abs(0x1010, 2, 4));
    spec.rels.push(Rel::jump(0x1020, 2, 9));
    let built = linked::build(&spec);
    let scratch = Scratch::new("bind");
    scratch.write("main", &built.file);
    let over = [host("foo", 0x1111)];
    let obs = [host("foo", 0x2222)];
    let bindings = RelocationBindings {
        overrides: &over,
        observers: &obs,
    };
    let layout = [entry(ModuleName::Main, FIRST_BASE.get(), built.size)];
    let loaded = crate::load(scratch.path(), &layout, bindings).expect("load");
    assert_eq!(qword(loaded[0].image(), 0x1010), 0x1115);
    assert_eq!(qword(loaded[0].image(), 0x1020), 0x2222);
}

#[test]
fn the_first_override_of_a_name_wins() {
    let mut spec = Spec::default();
    spec.symbols.push(Sym::defined("foo", 0x40));
    spec.rels.push(Rel::abs(0x1010, 2, 0));
    let built = linked::build(&spec);
    let scratch = Scratch::new("first");
    scratch.write("main", &built.file);
    let over = [host("foo", 0x1111), host("foo", 0x3333)];
    let bindings = RelocationBindings {
        overrides: &over,
        observers: &[],
    };
    let layout = [entry(ModuleName::Main, FIRST_BASE.get(), built.size)];
    let loaded = crate::load(scratch.path(), &layout, bindings).expect("load");
    assert_eq!(qword(loaded[0].image(), 0x1010), 0x1111);
}
