//! Admit each exact action shape once to the private whole-tape arena.
use super::super::stream::Entry;
use super::{identity::Identity, plan::Kind};
use crate::{Error, context::Context, generated::TapeActions};
use std::sync::Arc;

pub(super) struct Draws {
    pub actions: TapeActions,
    pub publication: [u64; 2],
    pub root_work: [u64; 6],
}

impl Draws {
    pub fn new(
        ctx: &Arc<Context>,
        entries: &[Entry<'_>],
        input: &Identity,
    ) -> Result<Option<Self>, Error> {
        let inputs = input.draws.iter().enumerate().map(|(i, &at)| {
            let launch = input.launch(entries, i);
            let Kind::Draw { count, gate, .. } = input.kinds[at] else {
                unreachable!()
            };
            (
                launch.generated_pipeline(),
                launch.generated_shape().unwrap(),
                gate.is_none(),
                count,
                launch.immutable_stage_roots(),
                launch.ordinal_operands(),
            )
        });
        let Some(mut actions) = TapeActions::new(ctx, input.regions, inputs)? else {
            return Ok(None);
        };
        let mut root_work = [0; 6];
        let (publication, _) = actions.publish(
            (0..input.draws.len()).map(|i| input.launch(entries, i)),
            None,
            &mut root_work,
        )?;
        Ok(Some(Self {
            actions,
            publication,
            root_work,
        }))
    }
}
