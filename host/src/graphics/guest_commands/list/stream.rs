//! Publish only sealed native prefixes. A cursor belongs to one retained list;
//! nested cached lists advance it without replaying the child's published work.
use super::*;

pub(in crate::graphics::guest_commands) trait Publisher {
    fn wants_prefix(&self) -> bool;
    fn publish(&mut self, span: Publication<'_>) -> Result<(), BootFault>;
}

/// Sealed transient rows move to reservation-owned storage. Only a cached,
/// immutable list lends a shared owner.
pub(in crate::graphics::guest_commands) enum Publication<'a> {
    Produced(&'a mut SpanBody),
    Borrowed {
        body: &'a SpanBody,
        programs: usize,
        points: usize,
    },
    Retained(Arc<Native>),
}

impl Publication<'_> {
    pub fn commands(&self) -> Commands<'_> {
        match self {
            Self::Produced(body) => body.commands(),
            Self::Borrowed {
                body,
                programs,
                points,
            } => Commands {
                programs: &body.programs[*programs..],
                points: &body.points[*points..],
                program_base: *programs,
            },
            Self::Retained(native) => native.span().commands(),
        }
    }

    pub fn syncs(&self) -> impl ExactSizeIterator<Item = &Point> {
        let (body, start) = match self {
            Self::Produced(body) => (&**body, 0),
            Self::Borrowed { body, points, .. } => (*body, *points),
            Self::Retained(native) => (native.span(), 0),
        };
        body.sync_points[body.sync_points.partition_point(|&i| i < start)..]
            .iter()
            .map(|&i| &body.points[i].1)
    }
}

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) struct Commands<'a> {
    pub programs: &'a [nvn::Program],
    pub points: &'a [(usize, Point)],
    // Nonzero only when checking a borrowed suffix before publication.
    pub program_base: usize,
}

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct SpanBody {
    pub programs: Vec<nvn::Program>,
    pub points: Vec<(usize, Point)>,
    sync_points: Vec<usize>,
}

impl SpanBody {
    pub fn sync_count(&self) -> usize {
        self.sync_points.len()
    }

    pub fn commands(&self) -> Commands<'_> {
        Commands {
            programs: &self.programs,
            points: &self.points,
            program_base: 0,
        }
    }

    pub fn clear_syncs(&mut self) {
        self.sync_points.clear();
    }

    fn clear(&mut self) {
        self.programs.clear();
        self.points.clear();
        self.clear_syncs();
    }

    pub(super) fn push_point(&mut self, at: usize, point: Point) {
        if matches!(point, Point::Wait(_) | Point::Fence(_)) {
            self.sync_points.push(self.points.len());
        }
        self.points.push((at, point));
    }

    pub(super) fn is_empty(&self) -> bool {
        self.programs.is_empty() && self.points.is_empty()
    }
}

#[derive(Default)]
pub(super) struct Cursor {
    programs: usize,
    points: usize,
}

impl Cursor {
    pub(super) fn advance(&mut self, native: &Native) {
        self.programs = native.span.programs.len();
        self.points = native.span.points.len();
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
        if native.span.is_empty() {
            return Ok(());
        }
        let result = self
            .publisher
            .publish(Publication::Produced(&mut native.span));
        if result.is_err() {
            // The failed publication owns these rows, not the error cleanup
            // path's attempt to seal any remaining useful work.
            native.span.clear();
        }
        result
    }

    pub(super) fn lend_prefix(
        &mut self,
        native: &Native,
        cursor: &mut Cursor,
    ) -> Result<(), BootFault> {
        let body = &native.span;
        if cursor.programs == body.programs.len() && cursor.points == body.points.len() {
            return Ok(());
        }
        // Requirements protect variant reuse. Issue consumes the programs' own
        // retained resources, so a fragment never copies the accumulated proof map.
        self.publisher.publish(Publication::Borrowed {
            body,
            programs: cursor.programs,
            points: cursor.points,
        })?;
        cursor.advance(native);
        Ok(())
    }

    pub(super) fn whole(&mut self, native: Arc<Native>) -> Result<(), BootFault> {
        if !native.span.is_empty() {
            self.publisher.publish(Publication::Retained(native))?;
        }
        Ok(())
    }
}
