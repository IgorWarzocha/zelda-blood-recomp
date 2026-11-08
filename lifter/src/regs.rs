//! Function-local general registers.
//!
//! The hottest registers are copied into C locals. A call spills the dirty
//! ones first. Afterwards the trusted set (x19-x29 and SP, from `guest-fn`)
//! is left alone; the others are reloaded. The markers below are what the
//! function emitter inserts and [`RegPlan::resolve`] expands.

use std::collections::{BTreeMap, BTreeSet};

use guest_fn::{AfterCall, CalleeSavedTrust};

use crate::RegError;

/// Spill dirty locals before a call, SVC, trap, return, or tail exit.
pub const SPILL: &str = "\0S";
/// Reload every local. Used after an SVC and a setjmp continuation.
pub const RELOAD: &str = "\0R";
/// Reload the locals a call may have changed.
pub const RELOAD_CALL: &str = "\0C";

/// Locals per function. More than this costs more than it saves.
pub const LOCALS: usize = 6;

/// Index of SP in the register sets. x31 is not a `Cpu.x` slot.
pub const SP: u8 = 31;

/// Registers kept in locals, and what each instruction must spill.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegPlan {
    pub regs: Vec<u8>,
    spill: Vec<BTreeSet<u8>>,
    kept: BTreeSet<u8>,
}

impl RegPlan {
    pub fn decl(&self) -> String {
        if self.regs.is_empty() {
            return String::new();
        }
        let locals = self
            .regs
            .iter()
            .map(|reg| format!("{} = {}", name(*reg), cpu(*reg)))
            .collect::<Vec<_>>()
            .join(", ");
        format!("uint64_t {locals};")
    }

    pub fn spilled(&self, insn: usize) -> impl Iterator<Item = u8> + '_ {
        self.spill.get(insn).into_iter().flatten().copied()
    }

    /// `text` with locals substituted and the sync markers expanded.
    pub fn resolve(&self, insn: usize, text: &str) -> Result<String, RegError> {
        if !text.is_ascii() {
            return Err(RegError::Encoding);
        }
        let local: BTreeSet<u8> = self.regs.iter().copied().collect();
        let mut text = replace_regs(text, &local);
        let spill = self
            .spilled(insn)
            .map(|reg| format!("{} = {}; ", cpu(reg), name(reg)))
            .collect::<String>();
        let reload = self
            .regs
            .iter()
            .map(|reg| format!(" {} = {};", name(*reg), cpu(*reg)))
            .collect::<String>();
        let reload_call = self
            .regs
            .iter()
            .filter(|reg| !self.kept.contains(reg))
            .map(|reg| format!(" {} = {};", name(*reg), cpu(*reg)))
            .collect::<String>();
        text = text.replace(SPILL, &spill);
        text = text.replace(RELOAD, &reload);
        text = text.replace(RELOAD_CALL, &reload_call);
        Ok(text)
    }
}

/// `texts[i]` is instruction i, including sync markers. `succ[i]` stays inside
/// `texts`. `clean[i]` is a call or SVC whose locals match `Cpu` afterwards.
pub fn plan_regs(
    texts: &[String],
    succ: &[Vec<usize>],
    clean: &[bool],
    n_locals: usize,
    trust: CalleeSavedTrust,
) -> Result<RegPlan, RegError> {
    let n = texts.len();
    if succ.len() != n || clean.len() != n {
        return Err(RegError::Shape);
    }
    for text in texts {
        if !text.is_ascii() {
            return Err(RegError::Encoding);
        }
    }
    for (insn, nexts) in succ.iter().enumerate() {
        for &next in nexts {
            if next >= n {
                return Err(RegError::Successor { insn, next });
            }
        }
    }
    let mut counts = BTreeMap::<u8, usize>::new();
    for text in texts {
        for reg in refs(text) {
            *counts.entry(reg).or_insert(0) += 1;
        }
    }
    let mut ranked: Vec<(u8, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    ranked.truncate(n_locals);
    let chosen: BTreeSet<u8> = ranked.into_iter().map(|(reg, _)| reg).collect();
    let writes: Vec<BTreeSet<u8>> = texts
        .iter()
        .map(|text| {
            written(text)
                .into_iter()
                .filter(|reg| chosen.contains(reg))
                .collect()
        })
        .collect();
    let mut dirty = vec![BTreeSet::new(); n];
    let mut seen = vec![false; n];
    let mut work = Vec::new();
    if n != 0 {
        seen[0] = true;
        work.push(0);
    }
    while let Some(insn) = work.pop() {
        let out = if clean[insn] {
            BTreeSet::new()
        } else {
            dirty[insn].union(&writes[insn]).copied().collect()
        };
        for &next in &succ[insn] {
            if !seen[next] || !out.is_subset(&dirty[next]) {
                seen[next] = true;
                dirty[next].extend(out.iter().copied());
                work.push(next);
            }
        }
    }
    let every: BTreeSet<u8> = writes.iter().flatten().copied().collect();
    for insn in 0..n {
        if !seen[insn] {
            dirty[insn].clone_from(&every);
        }
    }
    let spill = (0..n)
        .map(|insn| {
            if texts[insn].contains(SPILL) {
                dirty[insn].union(&writes[insn]).copied().collect()
            } else {
                BTreeSet::new()
            }
        })
        .collect();
    Ok(RegPlan {
        regs: chosen.into_iter().collect(),
        spill,
        kept: kept_set(trust),
    })
}

fn kept_set(trust: CalleeSavedTrust) -> BTreeSet<u8> {
    let mut kept = BTreeSet::new();
    for reg in 0..31 {
        if guest_fn::Gpr::new(reg)
            .map(|gpr| gpr.after_call(trust) == AfterCall::Keep)
            .unwrap_or(false)
        {
            kept.insert(reg);
        }
    }
    if guest_fn::sp_after_call(trust) == AfterCall::Keep {
        kept.insert(SP);
    }
    kept
}

fn name(reg: u8) -> String {
    if reg == SP {
        "sp_".to_string()
    } else {
        format!("x{reg}")
    }
}

fn cpu(reg: u8) -> String {
    if reg == SP {
        "c->sp".to_string()
    } else {
        format!("c->x[{reg}]")
    }
}

fn refs(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < text.len() {
        if let Some((reg, end)) = reg_at(text, index) {
            out.push(reg);
            index = end;
        } else {
            index += 1;
        }
    }
    out
}

fn written(text: &str) -> BTreeSet<u8> {
    let mut out = BTreeSet::new();
    let mut index = 0;
    while index < text.len() {
        if let Some((reg, end)) = reg_at(text, index) {
            let mut cursor = end;
            while cursor < text.len() && text.as_bytes()[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor < text.len()
                && text.as_bytes()[cursor] == b'='
                && text.as_bytes().get(cursor + 1) != Some(&b'=')
            {
                out.insert(reg);
            }
            index = end;
        } else {
            index += 1;
        }
    }
    out
}

fn replace_regs(text: &str, local: &BTreeSet<u8>) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < text.len() {
        if let Some((reg, end)) = reg_at(text, index) {
            if local.contains(&reg) {
                out.push_str(&name(reg));
            } else {
                out.push_str(&text[index..end]);
            }
            index = end;
        } else {
            out.push(text.as_bytes()[index] as char);
            index += 1;
        }
    }
    out
}

fn reg_at(text: &str, index: usize) -> Option<(u8, usize)> {
    let rest = &text[index..];
    if let Some(after) = rest.strip_prefix("c->x[") {
        let digits = after
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits == 0 || !after[digits..].starts_with(']') {
            return None;
        }
        let reg = after[..digits].parse::<u8>().ok()?;
        return Some((reg, index + "c->x[".len() + digits + 1));
    }
    if let Some(after) = rest.strip_prefix("c->sp") {
        let boundary = after.is_empty() || !is_ident(after.as_bytes()[0]);
        if boundary {
            return Some((SP, index + "c->sp".len()));
        }
    }
    None
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}
