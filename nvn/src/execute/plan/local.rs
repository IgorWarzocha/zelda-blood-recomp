//! An original draw procedure owns attachment geometry, not its live views.
use super::*;
use crate::{
    Draw, TextureAccessRef, TextureRegion, TextureView,
    draw::WeakColorTargets,
    image_footprint::ImageFootprint,
    output::{AttachmentSlot, Output, Roles},
    texture::View,
};
use ash::vk;
use std::sync::OnceLock;

pub(crate) struct Local {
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
    effects: Box<[Effect]>,
}

struct Effect {
    target: Target,
    region: TextureRegion,
    read: bool,
    write: bool,
    overwrite: bool,
}

#[derive(Clone, Copy)]
enum Target {
    Rate,
    Attachment(AttachmentSlot),
}

impl Target {
    fn view(self, draw: &Draw) -> Option<&TextureView> {
        match self {
            Self::Rate => draw.rate.as_ref().map(|rate| rate.source()),
            Self::Attachment(AttachmentSlot::Color(slot)) => draw.colors[slot].as_ref(),
            Self::Attachment(AttachmentSlot::Depth) => draw.depth.as_ref(),
            Self::Attachment(AttachmentSlot::Stencil) => draw.stencil.as_ref(),
        }
    }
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
    pub(super) fn key(p: &Pipeline, action: &Action) -> u64 {
        use std::hash::{Hash, Hasher};
        let Action::Draw(draw) = action else { return 0 };
        let mut hash = platform::fast_hash::FastHasher::default();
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
    pub(super) fn capture(p: &Pipeline, action: &Action) -> Arc<Self> {
        let Action::Draw(draw) = action else {
            static EMPTY: OnceLock<Arc<Local>> = OnceLock::new();
            return EMPTY.get_or_init(|| Arc::new(Self { draw: None })).clone();
        };
        let output = p.0.output.as_ref().unwrap();
        let mut accesses = ImageFootprint::default();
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
        output.attachments(draw, |view, aspect, write| {
            accesses.view(view, Some(draw.area), 1, aspect, write, false);
        });
        let slots = (0..draw.colors.len())
            .map(|slot| Target::Attachment(AttachmentSlot::Color(slot)))
            .chain([
                Target::Attachment(AttachmentSlot::Depth),
                Target::Attachment(AttachmentSlot::Stencil),
                Target::Rate,
            ]);
        let effects = accesses
            .finish()
            .into_iter()
            .map(|row| Effect {
                // Footprint unions physical aliases. Either exact operand
                // naming this same surface can supply the resulting row.
                target: slots
                    .clone()
                    .find(|slot| {
                        slot.view(draw)
                            .is_some_and(|v| v.surface().identity() == row.surface.identity())
                    })
                    .expect("local footprint belongs to an original draw view"),
                region: row.region,
                read: row.read,
                write: row.write,
                overwrite: row.overwrite,
            })
            .collect();
        Arc::new(Self {
            draw: Some(Targets {
                roles: output.roles().clone(),
                color_owner: draw.colors.downgrade(),
                colors: draw.colors.iter().map(|v| v.as_ref().map(weak)).collect(),
                depth: draw.depth.as_ref().map(weak),
                stencil: draw.stencil.as_ref().map(weak),
                rate: draw.rate.as_ref().map(|r| weak(r.source())),
                area: draw.area,
                runs: Output::runs(draw),
                effects,
            }),
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.draw
            .as_ref()
            .is_none_or(|draw| draw.effects.is_empty())
    }

    pub(crate) fn effects<'a>(
        &'a self,
        draw: &'a Draw,
    ) -> impl Iterator<Item = TextureAccessRef<'a>> {
        self.draw
            .iter()
            .flat_map(|local| local.effects.iter())
            .map(move |row| TextureAccessRef {
                surface: row
                    .target
                    .view(draw)
                    .expect("qualified draw view")
                    .surface(),
                region: row.region,
                read: row.read,
                write: row.write,
                overwrite: row.overwrite,
            })
    }

    pub(super) fn matches(&self, p: &Pipeline, action: &Action) -> bool {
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

    pub(super) fn metadata_bytes(&self) -> usize {
        size_of::<Self>()
            + 2 * size_of::<usize>()
            + self.draw.as_ref().map_or(0, |d| {
                size_of_val(d.colors.as_ref()) + size_of_val(d.effects.as_ref()) + d.roles.bytes()
            })
    }
}
