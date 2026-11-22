//! Attachment/rate effects depend on exact target views, area and write roles.
use super::*;
use crate::{
    TextureEffects, TextureView,
    image_footprint::ImageFootprint,
    output::{Output, Roles},
};
use ash::vk;

pub(super) struct Local {
    draw: Option<Targets>,
    pub accesses: Arc<TextureEffects>,
}

struct Targets {
    roles: Arc<Roles>,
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
            let output = p.0.output.as_ref().unwrap();
            output.attachments(d, |view, aspect, write| {
                accesses.view(view, Some(d.area), 1, aspect, write, false);
            });
            Some(Targets {
                roles: output.roles().clone(),
                colors: d.colors.clone(),
                depth: d.depth.clone(),
                stencil: d.stencil.clone(),
                rate: d.rate.as_ref().map(|r| r.source().clone()),
                area: d.area,
                runs: Output::runs(d),
            })
        } else {
            None
        };
        Self {
            draw,
            accesses: Arc::new(TextureEffects::new(accesses.finish())),
        }
    }

    pub fn matches(&self, p: &Pipeline, action: &Action) -> bool {
        match (&self.draw, action) {
            (None, Action::Dispatch(_) | Action::Indirect(_)) => true,
            (Some(prior), Action::Draw(next)) => {
                let roles = p.0.output.as_ref().unwrap().roles();
                prior.area == next.area
                    && prior.runs == Output::runs(next)
                    && (Arc::ptr_eq(&prior.roles, roles) || prior.roles == *roles)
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

    /// Called only after matching the complete current target dependencies.
    pub fn lends_roles(&self, p: &Pipeline) -> bool {
        self.draw
            .as_ref()
            .zip(p.0.output.as_ref())
            .is_some_and(|(d, output)| !Arc::ptr_eq(&d.roles, output.roles()))
    }

    pub fn refers_to(&self, query: &impl ResourceQuery) -> bool {
        self.accesses
            .accesses()
            .iter()
            .any(|a| query.surface(&a.surface))
    }

    pub fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.accesses.retained_metadata_bytes()
            + self.draw.as_ref().map_or(0, |d| {
                std::mem::size_of_val(d.colors.as_ref()) + d.roles.bytes()
            })
    }
}
