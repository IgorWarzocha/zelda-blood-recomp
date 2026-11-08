//! Function-local NZCV.
//!
//! A flag-setting instruction records its operands in `Flags`. A reader whose
//! reaching definitions share one kind compares those operands. Mixed kinds,
//! and results that are only known packed, use `Flags.nz`. Calls publish
//! nothing: AAPCS64 does not pass NZCV across a call.

mod flag_text;

use std::collections::BTreeSet;

use crate::FlagError;
use flag_text::{
    collect_kinds, has_carry, has_cond, replace_carry, replace_cond, replace_kind_defs,
    replace_void_nz,
};

/// Kind of flags written by one instruction. `Nz` is the packed form.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum FlagKind {
    Sub32,
    Sub64,
    Add32,
    Add64,
    Logic32,
    Logic64,
    Nz,
}

impl FlagKind {
    pub(crate) fn token(self) -> &'static str {
        match self {
            FlagKind::Sub32 => "sub32",
            FlagKind::Sub64 => "sub64",
            FlagKind::Add32 => "add32",
            FlagKind::Add64 => "add64",
            FlagKind::Logic32 => "logic32",
            FlagKind::Logic64 => "logic64",
            FlagKind::Nz => "nz",
        }
    }
}

/// Per-instruction flag reads, packed definitions, and tail-exit publishes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlagPlan {
    reader: Vec<Option<FlagKind>>,
    pack: Vec<bool>,
    exit: Vec<Option<FlagKind>>,
    pub entry: bool,
    pub entry_read: bool,
    pub after_call: usize,
    pub used: bool,
}

impl FlagPlan {
    pub fn reader(&self, insn: usize) -> Option<FlagKind> {
        self.reader.get(insn).copied().flatten()
    }

    pub fn packs(&self, insn: usize) -> bool {
        self.pack.get(insn).copied().unwrap_or(false)
    }

    pub fn exit_kind(&self, insn: usize) -> Option<FlagKind> {
        self.exit.get(insn).copied().flatten()
    }

    pub fn decl(&self) -> &'static str {
        if self.entry {
            "Flags F = {.nz = c->nzcv};"
        } else {
            "Flags F = {0};"
        }
    }

    /// Statement that publishes flags at a tail exit. Empty when it need not.
    pub fn publish(&self, insn: usize) -> String {
        match self.exit_kind(insn) {
            Some(kind) => format!("c->nzcv = fnz_{}(&F); ", kind.token()),
            None => String::new(),
        }
    }

    /// `code` with its flag reads and writes moved onto `F`.
    pub fn rewrite(&self, insn: usize, code: &str) -> Result<String, FlagError> {
        if !code.is_ascii() {
            return Err(FlagError::Encoding);
        }
        let Some(rk) = self.reader.get(insn).copied() else {
            return Err(FlagError::Index(insn));
        };
        let (_, written) = flag_effect(code)?;
        let mut code = code.to_string();
        if let Some(kind) = rk {
            code = replace_cond(&code, kind);
            code = replace_carry(&code, true, kind);
            code = replace_carry(&code, false, kind);
            code = code.replace("(c->nzcv)", &format!("(fnz_{}(&F))", kind.token()));
        }
        if written == Some(FlagKind::Nz) {
            code = code.replace("c->nzcv = ", "F.nz = ");
            code = replace_void_nz(&code);
        } else if let Some(kind) = written {
            code = replace_kind_defs(&code);
            if self.packs(insn) {
                code.push_str(&format!(" F.nz = fnz_{}(&F);", kind.token()));
            }
        }
        if code.contains("c->nzcv")
            || has_cond(&code)
            || !collect_kinds(&code).is_empty()
            || has_carry(&code, false)
        {
            return Err(FlagError::Leftover);
        }
        Ok(code)
    }
}

/// `(reads flags, kind written)` for one instruction's C. `None` writes nothing.
pub fn flag_effect(code: &str) -> Result<(bool, Option<FlagKind>), FlagError> {
    if !code.is_ascii() {
        return Err(FlagError::Encoding);
    }
    let reads = has_cond(code)
        || has_carry(code, true)
        || has_carry(code, false)
        || code.contains("(c->nzcv)");
    if code.contains("c->nzcv = ") || has_carry(code, true) {
        return Ok((reads, Some(FlagKind::Nz)));
    }
    let defs = collect_kinds(code);
    if defs.len() > 1 {
        return Err(FlagError::Several);
    }
    Ok((reads, defs.first().copied()))
}

/// Data-flow of [`flag_effect`] over `succ`. `calls` leave arbitrary flags.
/// `exits` leave for another function other than by a call or a return.
///
/// Index `effects.len()` is not used. A fall-through sentinel, when the caller
/// wants one, is the last element of both slices.
pub fn plan_flags(
    effects: &[(bool, Option<FlagKind>)],
    succ: &[Vec<usize>],
    calls: &[usize],
    exits: &[usize],
) -> Result<FlagPlan, FlagError> {
    if effects.len() != succ.len() {
        return Err(FlagError::Shape);
    }
    let n = effects.len();
    let mut plan = FlagPlan {
        reader: vec![None; n],
        pack: vec![false; n],
        exit: vec![None; n],
        entry: false,
        entry_read: false,
        after_call: 0,
        used: false,
    };
    if !effects.iter().any(|(reads, kind)| *reads || kind.is_some()) {
        return Ok(plan);
    }
    plan.used = true;
    let mut call = vec![false; n];
    for &index in calls {
        if index >= n {
            return Err(FlagError::Index(index));
        }
        call[index] = true;
    }
    for (insn, nexts) in succ.iter().enumerate() {
        for &next in nexts {
            if next >= n {
                return Err(FlagError::Successor { insn, next });
            }
        }
    }
    let mut reach = vec![BTreeSet::new(); n];
    if n == 0 {
        return Ok(plan);
    }
    reach[0].insert(Def::Entry);
    let mut work = vec![0usize];
    while let Some(insn) = work.pop() {
        let out = if effects[insn].1.is_some() {
            BTreeSet::from([Def::At(insn)])
        } else if call[insn] {
            BTreeSet::from([Def::Call])
        } else {
            reach[insn].clone()
        };
        for &next in &succ[insn] {
            if !out.is_subset(&reach[next]) {
                reach[next].extend(out.iter().copied());
                work.push(next);
            }
        }
    }
    for insn in 0..n {
        if !effects[insn].0 {
            continue;
        }
        if reach[insn].contains(&Def::Call) {
            plan.after_call += 1;
        }
        let mut defs = reach[insn].clone();
        defs.remove(&Def::Call);
        plan.reader[insn] = use_kind(&mut plan, &defs, effects);
        if reach[insn].contains(&Def::Entry) {
            plan.entry_read = true;
        }
    }
    for &insn in exits {
        if insn >= n {
            return Err(FlagError::Index(insn));
        }
        let mut defs = reach[insn].clone();
        defs.remove(&Def::Call);
        if !defs.is_empty() && defs != BTreeSet::from([Def::Entry]) {
            plan.exit[insn] = use_kind(&mut plan, &defs, effects);
        }
    }
    Ok(plan)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Def {
    Entry,
    Call,
    At(usize),
}

fn use_kind(
    plan: &mut FlagPlan,
    defs: &BTreeSet<Def>,
    effects: &[(bool, Option<FlagKind>)],
) -> Option<FlagKind> {
    let mut kinds = BTreeSet::new();
    for def in defs {
        match *def {
            Def::Entry => {
                plan.entry = true;
                kinds.insert(Some(FlagKind::Nz));
            }
            Def::Call => {}
            Def::At(insn) => {
                kinds.insert(effects[insn].1);
            }
        }
    }
    if kinds.len() == 1 {
        return kinds.into_iter().next().flatten();
    }
    for def in defs {
        if let Def::At(insn) = *def {
            plan.pack[insn] = true;
        }
    }
    Some(FlagKind::Nz)
}
