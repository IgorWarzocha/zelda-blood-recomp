//! Admit each exact action shape once to the private whole-tape arena.
use super::plan::{Input, Kind};
use crate::{Error, context::Context, generated::TapeActions};
use std::sync::Arc;

pub(super) struct Draws {
    pub actions: TapeActions,
    pub publication: [u64; 2],
    pub root_work: [u64; 6],
}

impl Draws {
    pub fn new(ctx: &Arc<Context>, input: &Input<'_>) -> Result<Option<Self>, Error> {
        let inputs = input.draws.iter().enumerate().map(|(i, draw)| {
            let launch = input.launch(i);
            (
                launch.generated_pipeline(),
                launch.generated_shape().unwrap(),
                matches!(input.kinds[draw.at], Kind::Draw { gate: None, .. }),
                launch.immutable_stage_roots(),
                launch.ordinal_operands(),
            )
        });
        let Some(mut actions) = TapeActions::new(ctx, inputs)? else {
            return Ok(None);
        };
        let mut root_work = [0; 6];
        let (publication, _) = actions.publish(
            |i, row| input.pack(i, row),
            |i| input.launch(i).immutable_stage_roots(),
            |i| input.launch(i).ordinal_operands(),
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
