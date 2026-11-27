//! A binding owns the original attachment effects and these weak target facts.
use super::*;
use crate::{
    TextureEffects, TextureView,
    draw::WeakColorTargets,
    image_footprint::ImageFootprint,
    output::{Output, Roles},
    texture::View,
};
use ash::vk;
use std::sync::OnceLock;

pub(super) struct Local {
    draw: Option<Targets>,
}

struct Targets {
    roles: Arc<Roles>,
    color_owner: WeakColorTargets,
    colors: Box<[Option<Weak<View>>]>,
    depth: Option<Weak<View>>,
    stencil: Option<Weak<View>>,
    rate: Option<Weak<View>>,
    area: vk::Rect2D,
    runs: bool,
}

fn weak(v: &TextureView) -> Weak<View> {
    Arc::downgrade(&v.0)
}

fn same(a: &Option<Weak<View>>, b: Option<&TextureView>) -> bool {
    match (a.as_ref(), b) {
        (Some(a), Some(b)) => a.as_ptr() == Arc::as_ptr(&b.0),
        (None, None) => true,
        _ => false,
    }
}

impl Local {
    pub(super) fn empty_effects() -> Arc<TextureEffects> {
        static EMPTY: OnceLock<Arc<TextureEffects>> = OnceLock::new();
        EMPTY
            .get_or_init(|| Arc::new(TextureEffects::new(Vec::new())))
            .clone()
    }
    pub(super) fn watch_targets<'a>(action: &'a Action, watch: &mut lifetime::Watch<'a>) {
        if let Action::Draw(draw) = action {
            let views = draw
                .colors
                .iter()
                .flatten()
                .chain(draw.depth.iter())
                .chain(draw.stencil.iter())
                .chain(draw.rate.iter().map(|r| r.source()));
            for view in views {
                watch.image_identity(view.surface());
            }
        }
    }
    pub fn key(p: &Pipeline, action: &Action) -> u64 {
        use std::hash::{Hash, Hasher};
        let Action::Draw(draw) = action else { return 0 };
        let mut hash = std::hash::DefaultHasher::new();
        p.0.output.as_ref().unwrap().roles().hash(&mut hash);
        let area = draw.area;
        (
            area.offset.x,
            area.offset.y,
            area.extent.width,
            area.extent.height,
        )
            .hash(&mut hash);
        Output::runs(draw).hash(&mut hash);
        let key = |v: Option<&TextureView>| v.map(|v| Arc::as_ptr(&v.0));
        draw.colors.key().hash(&mut hash);
        key(draw.depth.as_ref()).hash(&mut hash);
        key(draw.stencil.as_ref()).hash(&mut hash);
        key(draw.rate.as_ref().map(|r| r.source())).hash(&mut hash);
        hash.finish()
    }
    pub fn new(p: &Pipeline, action: &Action) -> Self {
        let draw = if let Action::Draw(d) = action {
            Some(Targets {
                roles: p.0.output.as_ref().unwrap().roles().clone(),
                color_owner: d.colors.downgrade(),
                colors: d.colors.iter().map(|v| v.as_ref().map(weak)).collect(),
                depth: d.depth.as_ref().map(weak),
                stencil: d.stencil.as_ref().map(weak),
                rate: d.rate.as_ref().map(|r| weak(r.source())),
                area: d.area,
                runs: Output::runs(d),
            })
        } else {
            None
        };
        Self { draw }
    }

    pub fn effects(p: &Pipeline, action: &Action) -> Arc<TextureEffects> {
        let mut accesses = ImageFootprint::default();
        if let Action::Draw(draw) = action {
            if let Some(rate) = &draw.rate {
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
                .attachments(draw, |view, aspect, write| {
                    accesses.view(view, Some(draw.area), 1, aspect, write, false);
                });
        }
        let rows = accesses.finish();
        if rows.is_empty() {
            Self::empty_effects()
        } else {
            Arc::new(TextureEffects::new(rows))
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
                    && (prior.color_owner.is_owner_of(&next.colors)
                        || (prior.colors.len() == next.colors.len()
                            && prior
                                .colors
                                .iter()
                                .zip(next.colors.iter())
                                .all(|(a, b)| same(a, b.as_ref()))))
                    && same(&prior.depth, next.depth.as_ref())
                    && same(&prior.stencil, next.stencil.as_ref())
                    && same(&prior.rate, next.rate.as_ref().map(|r| r.source()))
            }
            _ => false,
        }
    }

    pub fn metadata_bytes(&self) -> usize {
        self.draw.as_ref().map_or(0, |d| {
            std::mem::size_of_val(d.colors.as_ref()) + d.roles.bytes()
        })
    }
}
