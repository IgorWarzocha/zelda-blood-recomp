//! Descriptor-use expressions and dependencies belong to the source, not selected TIC values.
use super::*;

type Origin = (n::ImageHandleValue, u32, Box<[BankWord]>);
pub(in crate::graphics::guest_shaders) struct Program {
    images: Box<[n::ImageUse]>,
    origins: Box<[Option<Origin>]>,
}

impl Program {
    pub(in crate::graphics::guest_shaders) fn new(analysis: &n::Analysis) -> Self {
        let origins = analysis
            .images
            .iter()
            .map(|usage| {
                uniform_origin(*usage, analysis)
                    .map(|(value, offset, words)| (value, offset, words.into_boxed_slice()))
            })
            .collect();
        Self {
            images: analysis.images.clone().into_boxed_slice(),
            origins,
        }
    }

    pub(in crate::graphics::guest_shaders::resident) fn bind(
        &self,
        descriptors: &super::super::super::descriptors::Descriptors<CheckedView>,
        words: &[Option<u32>],
    ) -> Option<Plan> {
        if self.images.len() != words.len() {
            return None;
        }
        let mut plan = Plan {
            fixed: BTreeMap::new(),
            whole: BTreeSet::new(),
            picks: Vec::new(),
            dependencies: BTreeSet::new(),
        };
        for (index, group) in descriptors.images.iter().enumerate() {
            if group.declaration.kind != n::ImageKind::Sampled {
                plan.whole.insert(index);
            }
        }
        for ((usage, word), origin) in self.images.iter().zip(words).zip(self.origins.iter()) {
            if usage.kind != n::ImageKind::Sampled {
                continue;
            }
            let groups: Vec<_> = descriptors
                .images
                .iter()
                .enumerate()
                .filter(|(_, group)| group.declaration.instructions.contains(&usage.instruction))
                .map(|(index, _)| index)
                .collect();
            if groups.is_empty() {
                continue;
            }
            if let Some(word) = word {
                for index in groups {
                    plan.fixed.entry(index).or_default().insert(word & TIC_MASK);
                }
                continue;
            }
            if let Some((source, word_offset, words)) = origin {
                let pick = Pick {
                    groups,
                    source: source.clone(),
                    word_offset: *word_offset,
                };
                if !plan.picks.contains(&pick) {
                    plan.dependencies.extend(words.iter().copied());
                    plan.picks.push(pick);
                }
            } else {
                plan.whole.extend(groups);
            }
        }
        (!plan.picks.is_empty()).then_some(plan)
    }

    pub(in crate::graphics::guest_shaders) fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + std::mem::size_of_val(self.images.as_ref())
            + std::mem::size_of_val(self.origins.as_ref())
            + self
                .origins
                .iter()
                .flatten()
                .map(|(_, _, words)| std::mem::size_of_val(words.as_ref()))
                .sum::<usize>()
    }
}
