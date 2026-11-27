//! Publish only sealed native prefixes. A cursor belongs to one retained list;
//! nested cached lists advance it without replaying the child's published work.
use super::*;

pub(in crate::graphics::guest_commands) trait Publisher {
    fn wants_prefix(&self) -> bool;
    fn publish(&mut self, native: Arc<Native>) -> Result<(), BootFault>;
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
    publisher: &'a mut dyn Publisher,
}

impl<'a> Output<'a> {
    pub(super) fn new(publisher: &'a mut dyn Publisher) -> Self {
        Self { publisher }
    }

    pub(super) fn wants_prefix(&self) -> bool {
        self.publisher.wants_prefix()
    }

    pub(super) fn move_prefix(&mut self, native: &mut Native) -> Result<(), BootFault> {
        if native.programs.is_empty() && native.points.is_empty() {
            return Ok(());
        }
        self.whole(Arc::new(Native {
            programs: std::mem::take(&mut native.programs),
            points: std::mem::take(&mut native.points),
            ..Default::default()
        }))
    }

    pub(super) fn lend_prefix(
        &mut self,
        native: &Native,
        cursor: &mut Cursor,
    ) -> Result<(), BootFault> {
        if cursor.programs == native.programs.len() && cursor.points == native.points.len() {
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
        self.whole(fragment)?;
        cursor.advance(native);
        Ok(())
    }

    pub(super) fn whole(&mut self, native: Arc<Native>) -> Result<(), BootFault> {
        if !native.programs.is_empty() || !native.points.is_empty() {
            self.publisher.publish(native)?;
        }
        Ok(())
    }
}
