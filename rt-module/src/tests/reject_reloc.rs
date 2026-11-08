use super::linked::{self, Rel, Spec, Sym};
use super::{load_one, Scratch};
use crate::{GuestAddr, HostSymbol, LoadError, ModuleName, RelocationBindings, FIRST_BASE};

fn fail(spec: &Spec) -> LoadError {
    let built = linked::build(spec);
    let scratch = Scratch::new("reloc");
    scratch.write(ModuleName::Main.as_str(), &built.file);
    load_one(scratch.path(), built.size).expect_err("rejected relocation")
}

#[test]
fn a_relocation_into_text_is_rejected() {
    let mut spec = Spec::default();
    spec.rels.push(Rel::relative(0x40, 1));
    assert!(matches!(
        fail(&spec),
        LoadError::Relocation { offset: 0x40, .. }
    ));
}

#[test]
fn an_unknown_relocation_type_is_rejected() {
    let mut spec = Spec::default();
    spec.rels.push(Rel {
        at: 0x1010,
        ty: 1,
        sym: 1,
        add: 0,
        jump: false,
    });
    assert!(matches!(
        fail(&spec),
        LoadError::RelocationType { reloc_type: 1, .. }
    ));
}

#[test]
fn symbol_zero_is_rejected_on_a_symbolic_relocation() {
    let mut spec = Spec::default();
    spec.rels.push(Rel::abs(0x1010, 0, 0));
    assert!(matches!(
        fail(&spec),
        LoadError::SymbolIndex { symbol: 0, .. }
    ));
}

#[test]
fn a_strong_unresolved_import_fails_the_load() {
    let mut spec = Spec::default();
    spec.symbols.push(Sym::import("missing"));
    spec.rels.push(Rel::abs(0x1010, 2, 0));
    assert!(matches!(fail(&spec), LoadError::Unresolved { ref symbol, .. } if symbol == "missing"));
}

#[test]
fn nn_main_must_exist() {
    let mut spec = Spec::default();
    spec.symbols.clear();
    spec.rels = vec![Rel::relative(0x1010, 1)];
    assert!(matches!(fail(&spec), LoadError::IdentityMissing));
}

#[test]
fn nn_main_needs_a_non_jump_reference() {
    let mut spec = Spec::default();
    spec.rels = vec![Rel::jump(0x1010, 1, 0)];
    assert!(matches!(fail(&spec), LoadError::IdentityAbsent));
}

#[test]
fn an_override_of_nn_main_fails_the_identity_check() {
    let built = linked::build(&Spec::default());
    let scratch = Scratch::new("nnmain");
    scratch.write("main", &built.file);
    let over = [HostSymbol {
        name: "nnMain",
        address: GuestAddr::new(0x1111),
    }];
    let bindings = RelocationBindings {
        overrides: &over,
        observers: &[],
    };
    let layout = [super::entry(ModuleName::Main, FIRST_BASE.get(), built.size)];
    let err = crate::load(scratch.path(), &layout, bindings).expect_err("identity");
    assert!(matches!(
        err,
        LoadError::IdentityMismatch { actual: 0x1111, .. }
    ));
}

#[test]
fn a_relr_entry_outside_the_data_segment_is_rejected() {
    let mut spec = Spec::default();
    spec.relr = vec![0x40];
    assert!(matches!(
        fail(&spec),
        LoadError::Relocation { offset: 0x40, .. }
    ));
}
