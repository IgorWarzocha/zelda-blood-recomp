//! Immutable attachment/rate effects for one native pipeline and target shape.
use super::*;
use crate::{DrawArgs, TextureView, image_footprint::ImageFootprint};
use ash::vk;

pub(super) struct Local {
    pipeline: Pipeline,
    draw: Option<Targets>,
    pub accesses: Arc<[TextureAccess]>,
}

struct Targets {
    colors: Arc<[Option<TextureView>]>,
    depth: Option<TextureView>,
    stencil: Option<TextureView>,
    rate: Option<TextureView>,
    area: vk::Rect2D,
    runs: bool,
}

fn same(a: &Option<TextureView>, b: Option<&TextureView>) -> bool {
    match (a.as_ref(), b) {
        (Some(a), Some(b)) => a.same_view(b),
        (None, None) => true,
        _ => false,
    }
}

fn runs(draw: &crate::Draw) -> bool {
    match draw.args {
        DrawArgs::Direct {
            count, instances, ..
        }
        | DrawArgs::Indexed {
            count, instances, ..
        } => count != 0 && instances != 0,
        DrawArgs::Mesh { groups } => !groups.contains(&0),
        DrawArgs::Indirect { count, .. } => count != 0,
        DrawArgs::MeshIndirect { .. } => true,
    }
}

impl Local {
    pub fn new(p: &Pipeline, action: &Action) -> Self {
        let mut accesses = ImageFootprint::default();
        let draw = if let Action::Draw(d) = action {
            if let Some(rate) = &d.rate {
                accesses.view(
                    rate.source(),
                    None,
                    1,
                    vk::ImageAspectFlags::COLOR,
                    false,
                    false,
                );
            }
            p.0.output
                .as_ref()
                .unwrap()
                .attachments(d, |view, aspect, write| {
                    accesses.view(view, Some(d.area), 1, aspect, write, false);
                });
            Some(Targets {
                colors: d.colors.clone(),
                depth: d.depth.clone(),
                stencil: d.stencil.clone(),
                rate: d.rate.as_ref().map(|r| r.source().clone()),
                area: d.area,
                runs: runs(d),
            })
        } else {
            None
        };
        Self {
            pipeline: p.clone(),
            draw,
            accesses: accesses.finish().into(),
        }
    }

    pub fn matches(&self, p: &Pipeline, action: &Action) -> bool {
        if !Arc::ptr_eq(&self.pipeline.0, &p.0) {
            return false;
        }
        match (&self.draw, action) {
            (None, Action::Dispatch(_) | Action::Indirect(_)) => true,
            (Some(prior), Action::Draw(next)) => {
                prior.area == next.area
                    && prior.runs == runs(next)
                    && prior.colors.len() == next.colors.len()
                    && (Arc::ptr_eq(&prior.colors, &next.colors)
                        || prior
                            .colors
                            .iter()
                            .zip(next.colors.iter())
                            .all(|(a, b)| same(a, b.as_ref())))
                    && same(&prior.depth, next.depth.as_ref())
                    && same(&prior.stencil, next.stencil.as_ref())
                    && same(&prior.rate, next.rate.as_ref().map(|r| r.source()))
            }
            _ => false,
        }
    }

    pub fn refers_to(&self, query: &impl ResourceQuery) -> bool {
        self.accesses.iter().any(|a| query.surface(&a.surface))
    }

    pub fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + std::mem::size_of_val(self.accesses.as_ref())
            + self
                .draw
                .as_ref()
                .map_or(0, |d| std::mem::size_of_val(d.colors.as_ref()))
    }
}
