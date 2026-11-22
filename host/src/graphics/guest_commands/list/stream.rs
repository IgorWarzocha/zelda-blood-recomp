//! Publish only sealed native prefixes. A cursor belongs to one retained list;
//! nested cached lists advance it without replaying the child's published work.
use super::*;

pub(in crate::graphics::guest_commands) trait Publisher {
    fn publish(&mut self, owner: &mut Realize<'_>, native: Arc<Native>) -> Result<(), BootFault>;
}

#[derive(Default)]
pub(super) struct Cursor {
    programs: usize,
    points: usize,
}

impl Cursor {
    pub(super) fn advance(&mut self, native: &Native) {
        self.programs = native.programs.len();
        self.points = native.points.len();
    }
}

pub(super) struct Output<'a> {
    publisher: Option<&'a mut dyn Publisher>,
}

impl<'a> Output<'a> {
    pub(super) fn new(publisher: &'a mut dyn Publisher) -> Self {
        Self {
            publisher: Some(publisher),
        }
    }

    pub(super) fn disabled() -> Self {
        Self { publisher: None }
    }

    pub(super) fn enabled(&self) -> bool {
        self.publisher.is_some()
    }

    pub(super) fn ready(
        &mut self,
        native: &Native,
        cursor: &mut Cursor,
        owner: &mut Realize<'_>,
    ) -> Result<(), BootFault> {
        // Sealed sources already own their operands and queue positions.
        // Publish that ready prefix now; the issue accumulator owns physical
        // batching and can combine all immediately available compatible work.
        self.drain(native, cursor, owner)
    }

    pub(super) fn drain(
        &mut self,
        native: &Native,
        cursor: &mut Cursor,
        owner: &mut Realize<'_>,
    ) -> Result<(), BootFault> {
        if !self.enabled()
            || (cursor.programs == native.programs.len() && cursor.points == native.points.len())
        {
            return Ok(());
        }
        // Requirements protect variant reuse. Issue consumes the programs' own
        // retained resources, so a fragment never copies the accumulated proof map.
        let fragment = Arc::new(Native {
            programs: native.programs[cursor.programs..].to_vec(),
            points: native.points[cursor.points..]
                .iter()
                .map(|(at, point)| (at - cursor.programs, point.clone()))
                .collect(),
            ..Default::default()
        });
        self.whole(fragment, owner)?;
        cursor.advance(native);
        Ok(())
    }

    pub(super) fn whole(
        &mut self,
        native: Arc<Native>,
        owner: &mut Realize<'_>,
    ) -> Result<(), BootFault> {
        if let Some(publisher) = self.publisher.as_mut()
            && (!native.programs.is_empty() || !native.points.is_empty())
        {
            publisher.publish(owner, native)?;
        }
        Ok(())
    }
}
