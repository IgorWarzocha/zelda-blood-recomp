use super::linked::{self, HashKind, Rel, Spec, Sym};
use super::{Scratch, load_one, qword};
use crate::FIRST_BASE;

fn with_hash(hash: HashKind) -> linked::Built {
    let mut spec = Spec::default();
    spec.hash = hash;
    spec.symbols.push(Sym::defined("foo", 0x18));
    spec.symbols.push(Sym::defined("bar", 0x28));
    spec.rels.push(Rel::glob(0x1010, 3, 0));
    linked::build(&spec)
}

#[test]
fn gnu_hash_counts_through_the_last_chain_symbol() {
    let built = with_hash(HashKind::Gnu);
    let scratch = Scratch::new("gnu");
    scratch.write("main", &built.file);
    let loaded = load_one(scratch.path(), built.size).expect("load");
    assert_eq!(qword(loaded.image(), 0x1010), FIRST_BASE.get() + 0x28);
}

#[test]
fn sysv_hash_wins_when_a_gnu_hash_would_undercount() {
    let built = with_hash(HashKind::SysvOverGnu);
    let scratch = Scratch::new("both-hash");
    scratch.write("main", &built.file);
    let loaded = load_one(scratch.path(), built.size).expect("load");
    assert_eq!(qword(loaded.image(), 0x1010), FIRST_BASE.get() + 0x28);
}
