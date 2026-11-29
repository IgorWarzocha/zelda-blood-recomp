//! Original immutable input groups retain their geometry and admission recipe.
//! Composition borrows those groups instead of rebuilding each physical row.
use super::PhysicalUse;
use crate::{commands::LogicalUse, footprint::Footprint};
use std::{ops::Range, sync::Arc};

mod plan;
use plan::Plan;

#[derive(Clone, Default)]
pub struct PhysicalInputs(Inputs);

/// A launch lends each completed stage's groups in original order instead of
/// flattening them into another allocation. Compute and internal helpers use
/// the first slot.
#[derive(Clone, Default)]
pub struct ShaderInputs([PhysicalInputs; 4]);

impl ShaderInputs {
    pub fn stages(stages: [PhysicalInputs; 4]) -> Self {
        Self(stages)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.iter().map(PhysicalInputs::len).sum()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PhysicalUse> + Clone {
        self.0.iter().flat_map(PhysicalInputs::iter)
    }

    pub(crate) fn products(&self) -> impl Iterator<Item = &PhysicalInputs> + Clone {
        self.0.iter()
    }
}

impl From<PhysicalInputs> for ShaderInputs {
    fn from(input: PhysicalInputs) -> Self {
        let mut stages = Self::default();
        stages.0[0] = input;
        stages
    }
}

impl From<Vec<PhysicalUse>> for ShaderInputs {
    fn from(rows: Vec<PhysicalUse>) -> Self {
        Self::from(PhysicalInputs::from(rows))
    }
}

#[derive(Clone, Default)]
enum Inputs {
    #[default]
    Empty,
    One(Arc<Group>),
    Joined(Arc<Owner>),
}

struct Owner {
    groups: Box<[Arc<Group>]>,
    len: usize,
}

pub(crate) struct Group {
    pub rows: Box<[PhysicalUse]>,
    plan: Option<Box<Plan>>,
    guest_span: Option<(Range<u64>, bool)>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Effects {
    pub shader_writes: bool,
    pub present: bool,
    pub write: bool,
    pub conditional_write: bool,
}

impl Effects {
    pub fn of(input: &PhysicalUse) -> Self {
        let present = plan::effect(input);
        Self {
            shader_writes: input.write,
            present,
            write: present && input.write,
            conditional_write: present && input.write && input.range.span.buffer.conditional,
        }
    }

    pub fn join(&mut self, other: Self) {
        self.shader_writes |= other.shader_writes;
        self.present |= other.present;
        self.write |= other.write;
        self.conditional_write |= other.conditional_write;
    }
}

impl Group {
    /// A successful loan retains the effects from the original admission walk.
    pub fn admit(
        self: &Arc<Self>,
        recorder: &mut crate::Recorder<'_>,
    ) -> Result<Option<Effects>, crate::Error> {
        if let [row] = self.rows.as_ref() {
            if !recorder.footprint.has_group(self) {
                recorder.admit_physical(&row.range, true, row.write, false)?;
                self.remember(recorder);
            }
            return Ok(Some(Effects::of(row)));
        }
        let Some(plan) = self.plan.as_deref() else {
            return Ok(None);
        };
        if !recorder.footprint.has_group(self) {
            plan.admit(recorder)?;
            self.remember(recorder);
            if !plan.logical.is_empty() {
                if let Some(journal) = recorder.detached.as_deref_mut() {
                    journal.uses.push(LogicalUse::Group(self.clone()));
                } else {
                    self.apply_logical(recorder.footprint);
                }
            }
        }
        Ok(Some(plan.scope))
    }

    fn remember(self: &Arc<Self>, recorder: &mut crate::Recorder<'_>) {
        // These groups only read and may write. Prior complete overwrites can
        // only grow, so later visits cannot contribute new input or writes.
        let key = recorder.footprint.remember_group(self);
        if let Some(journal) = recorder.detached.as_deref_mut() {
            journal.new_inputs.push(key);
        }
    }

    pub(crate) fn apply_logical(&self, footprint: &mut Footprint) {
        let plan = self.plan.as_deref().expect("admitted input plan");
        footprint.use_group(&plan.logical);
    }

    pub fn effect_rows(&self) -> impl Iterator<Item = (&crate::allocation::Span, bool)> + Clone {
        let (effects, rows): (&[plan::Effect], &[PhysicalUse]) = match self.plan.as_deref() {
            Some(plan) => (&plan.effects, &[]),
            None => (&[], &self.rows),
        };
        effects
            .iter()
            .map(|effect| (&effect.span, effect.write))
            .chain(
                rows.iter()
                    .filter(|row| plan::effect(row))
                    .map(|row| (&row.range.span, row.write)),
            )
    }

    #[inline]
    pub(crate) fn try_visit_effect_rows<B>(
        &self,
        mut visit: impl FnMut(&crate::allocation::Span, bool) -> std::ops::ControlFlow<B>,
    ) -> std::ops::ControlFlow<B> {
        if let Some(plan) = self.plan.as_deref() {
            for effect in &plan.effects {
                visit(&effect.span, effect.write)?;
            }
        } else {
            for row in &self.rows {
                if plan::effect(row) {
                    visit(&row.range.span, row.write)?;
                }
            }
        }
        std::ops::ControlFlow::Continue(())
    }

    pub(crate) fn guest_write_rows(
        &self,
    ) -> impl Iterator<Item = &crate::allocation::Span> + Clone {
        let may_write = if let Some(plan) = self.plan.as_deref() {
            plan.guest_writes
        } else if self.rows.len() == 1 {
            self.guest_span.as_ref().is_some_and(|(_, write)| *write)
        } else {
            true
        };
        may_write
            .then(|| self.effect_rows())
            .into_iter()
            .flatten()
            .filter_map(|(span, write)| {
                (write && span.buffer.guest_origin.get().is_some()).then_some(span)
            })
    }

    /// An envelope can prove there is no representation bridge, never that
    /// bytes are covered or that a guest pool is still registered.
    pub(crate) fn visit_alias_rows(
        &self,
        may_bridge: &mut impl FnMut(Range<u64>) -> bool,
        mut visit: impl FnMut(&crate::allocation::Span, bool, bool),
    ) {
        if let Some(plan) = self.plan.as_deref() {
            let spans = plan.guest_spans.as_ref();
            if spans.is_empty() {
                return;
            }
            if spans.len() == 1 {
                let bridge = may_bridge(spans[0].clone());
                if !bridge && !plan.guest_writes {
                    return;
                }
                for effect in &plan.effects {
                    if effect.guest_span != u32::MAX && (bridge || effect.write) {
                        visit(&effect.span, effect.write, bridge);
                    }
                }
                return;
            }
            let mut any_bridge = false;
            let mut mask = 0u64;
            let mut overflow = Vec::new();
            if spans.len() <= 64 {
                for (i, span) in spans.iter().enumerate() {
                    if may_bridge(span.clone()) {
                        mask |= 1u64 << i;
                        any_bridge = true;
                    }
                }
            } else {
                overflow.resize(spans.len(), false);
                for (i, span) in spans.iter().enumerate() {
                    if may_bridge(span.clone()) {
                        overflow[i] = true;
                        any_bridge = true;
                    }
                }
            }
            if !any_bridge && !plan.guest_writes {
                return;
            }
            for effect in &plan.effects {
                let idx = effect.guest_span as usize;
                if idx == u32::MAX as usize {
                    continue;
                }
                let bridge = if overflow.is_empty() {
                    (mask & (1u64 << idx)) != 0
                } else {
                    overflow[idx]
                };
                if bridge || effect.write {
                    visit(&effect.span, effect.write, bridge);
                }
            }
        } else if let [row] = self.rows.as_ref() {
            if let Some((span, write)) = &self.guest_span {
                let bridge = may_bridge(span.clone());
                if bridge || *write {
                    visit(&row.range.span, *write, bridge);
                }
            }
        } else {
            // Diagnostic and rejected multi-row plans keep the exact visit.
            for row in &self.rows {
                if plan::effect(row) {
                    visit(&row.range.span, row.write, true);
                }
            }
        }
    }
}

impl From<Vec<PhysicalUse>> for PhysicalInputs {
    fn from(rows: Vec<PhysicalUse>) -> Self {
        if rows.is_empty() {
            return Self::default();
        }
        let rows = rows.into_boxed_slice();
        let plan = (rows.len() > 1)
            .then(|| Plan::new(&rows).map(Box::new))
            .flatten();
        let guest_span = if plan.is_none()
            && let [row] = rows.as_ref()
            && plan::effect(row)
            && row.range.span.buffer.guest_origin.get().is_some()
        {
            let start = row.range.address();
            Some((start..start + row.range.size(), row.write))
        } else {
            None
        };
        Self(Inputs::One(Arc::new(Group {
            rows,
            plan,
            guest_span,
        })))
    }
}

impl FromIterator<PhysicalUse> for PhysicalInputs {
    fn from_iter<T: IntoIterator<Item = PhysicalUse>>(rows: T) -> Self {
        rows.into_iter().collect::<Vec<_>>().into()
    }
}

impl PhysicalInputs {
    /// Retain each original group in operand order. No row, mapping, upload
    /// owner or canonical effect is rebuilt when another stage is appended.
    pub fn join(inputs: impl IntoIterator<Item = Self>) -> Self {
        let mut inputs = inputs.into_iter().filter(|input| !input.is_empty());
        let Some(first) = inputs.next() else {
            return Self::default();
        };
        let Some(second) = inputs.next() else {
            return first;
        };
        let mut groups = first.groups().to_vec();
        let mut len = first.len();
        for input in std::iter::once(second).chain(inputs) {
            len += input.len();
            groups.extend(input.groups().iter().cloned());
        }
        Self(Inputs::Joined(Arc::new(Owner {
            groups: groups.into_boxed_slice(),
            len,
        })))
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            Inputs::Empty => 0,
            Inputs::One(group) => group.rows.len(),
            Inputs::Joined(owner) => owner.len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn last(&self) -> Option<&PhysicalUse> {
        self.groups().last()?.rows.last()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PhysicalUse> + Clone {
        self.groups().iter().flat_map(|group| group.rows.iter())
    }

    pub(crate) fn groups(&self) -> &[Arc<Group>] {
        match &self.0 {
            Inputs::Empty => &[],
            Inputs::One(group) => std::slice::from_ref(group),
            Inputs::Joined(owner) => &owner.groups,
        }
    }

    /// Charge the owned rows and a bound on their lazy admission metadata.
    /// Compositions share their child groups rather than duplicating rows.
    pub(crate) fn metadata_bytes(&self) -> usize {
        let joined = match &self.0 {
            Inputs::Joined(owner) => {
                std::mem::size_of::<Owner>()
                    + 2 * std::mem::size_of::<usize>()
                    + std::mem::size_of_val(owner.groups.as_ref())
            }
            _ => 0,
        };
        joined
            + self
                .groups()
                .iter()
                .map(|group| {
                    std::mem::size_of::<Group>()
                        + 2 * std::mem::size_of::<usize>()
                        + std::mem::size_of_val(group.rows.as_ref())
                        + if group.rows.len() == 1 {
                            0
                        } else {
                            Plan::reserved_bytes(&group.rows)
                        }
                })
                .sum::<usize>()
    }
}
