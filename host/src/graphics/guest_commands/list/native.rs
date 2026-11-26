//! Encode and seal native programs while retaining their exact resource owners.
use super::*;

impl Native {
    pub(super) fn clear(
        &mut self,
        clear: Clear,
        graphics: &dyn super::super::graphics::GraphicsRead,
        owner: &mut Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        let encode =
            |native: &mut Native, owner: &mut Realize<'_>, pending: &mut Option<nvn::Recording>| {
                let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
                native.requirements.contextual();
                native.requirements.modes(owner.modes)?;
                clear.record(graphics, owner.modes, owner.device, recording)?;
                platform::frame_trace::event("nvn_projected_launch", format_args!("kind=clear"));
                Ok(true)
            };
        if let Some(test) = graphics
            .condition()
            .flatten()
            .filter(|_| graphics.render_enable() != Some(false))
        {
            self.flush(owner, pending)?;
            self.conditional(test, false, owner, encode)?;
        } else {
            encode(self, owner, pending)?;
        }
        Ok(())
    }

    pub(in crate::graphics::guest_commands) fn after_draw(
        &mut self,
        scene: Option<render::SceneDraw>,
        owner: &Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        match scene {
            Some(render::SceneDraw::Before { marker, draw }) => {
                self.flush(owner, pending)?;
                self.point(self.programs.len(), &Point::Scene(marker));
                let ready = matches!(draw.pipelines_ready(), Ok(true));
                *pending = Some(draw);
                if !ready {
                    self.flush(owner, pending)?;
                }
            }
            Some(render::SceneDraw::After(marker)) => {
                self.flush(owner, pending)?;
                self.point(self.programs.len(), &Point::Scene(marker));
            }
            Some(render::SceneDraw::Deferred { draw, after }) => {
                self.flush_ready(owner.device, pending)?;
                *pending = Some(draw);
                self.flush(owner, pending)?;
                if let Some(marker) = after {
                    self.point(self.programs.len(), &Point::Scene(marker));
                }
            }
            None => {}
        }
        Ok(())
    }

    /// Ordered draw/clear bodies emit directly behind the condition. Keep only
    /// their uncommitted requirements separate until the final seal succeeds.
    pub(super) fn conditional(
        &mut self,
        test: super::super::predicate::Condition,
        reference: bool,
        owner: &mut Realize<'_>,
        encode: impl FnOnce(
            &mut Self,
            &mut Realize<'_>,
            &mut Option<nvn::Recording>,
        ) -> Result<bool, BootFault>,
    ) -> Result<bool, BootFault> {
        let start = self.programs.len();
        let guard = self.points.len();
        self.points.push((
            start,
            Point::Conditional {
                test,
                programs: 0,
                points: 0,
                scene_window_reference: reference,
            },
        ));
        let scope = self.requirements.conditional_scope();
        let parent = std::mem::replace(&mut self.requirements, scope);
        let mut pending = None;
        let recorded = encode(self, owner, &mut pending).and_then(|recorded| {
            self.flush(owner, &mut pending)?;
            Ok(recorded)
        });
        let body = std::mem::replace(&mut self.requirements, parent);
        self.requirements.contextual();
        let (recorded, commit) = match recorded {
            Ok(recorded) => (recorded, true),
            Err(error) => {
                self.programs.truncate(start);
                self.points.truncate(guard + 1);
                self.points.push((start, Point::Failure(Arc::new(error))));
                self.unstable = true;
                (false, false)
            }
        };
        let point_count = self.points.len() - guard - 1;
        let Point::Conditional {
            programs, points, ..
        } = &mut self.points[guard].1
        else {
            unreachable!("original guard position")
        };
        *programs = self.programs.len() - start;
        *points = point_count;
        if commit {
            self.requirements.include(&body)?;
        }
        Ok(recorded)
    }

    pub(super) fn append(&mut self, child: &Self) -> Result<(), BootFault> {
        self.unstable |= child.unstable;
        let offset = self.programs.len();
        for (at, point) in &child.points {
            self.point(at + offset, point);
        }
        self.programs.extend_from_slice(&child.programs);
        self.requirements.include(&child.requirements)
    }

    pub(super) fn point(&mut self, at: usize, point: &Point) {
        if let Point::Scene(marker) = point
            && let crate::graphics::native_scene::Marker::Origin(origin) = &**marker
        {
            self.requirements.mappings(origin.mapping_witnesses());
        }
        if let Point::Engine(engine) = point {
            if self.engine == Some(*engine) {
                return;
            }
            self.engine = Some(*engine);
        }
        self.points.push((at, point.clone()));
    }

    pub(super) fn flush(
        &mut self,
        owner: &Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        self.finish_prefix(pending, |recording| {
            owner
                .device
                .finish_retained(recording, owner.recording_pool)
        })
    }

    /// A consumer is about to suspend. Do not enqueue older ready metadata
    /// behind the successor's already-admitted stage jobs.
    pub(super) fn flush_ready(
        &mut self,
        device: &crate::graphics::native_backend::Preparation,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        self.finish_prefix(pending, |recording| device.finish_linkable(recording))
    }

    fn finish_prefix(
        &mut self,
        pending: &mut Option<nvn::Recording>,
        finish: impl FnOnce(nvn::Recording) -> Result<nvn::Program, nvn::Error>,
    ) -> Result<(), BootFault> {
        if let Some(pending) = pending.take()
            && pending.native_commands() != 0
        {
            self.requirements.mappings(pending.mapping_witnesses());
            self.programs.push(finish(pending).map_err(fault)?);
        }
        Ok(())
    }
}
