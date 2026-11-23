//! Attachment/rate effects depend on exact target views, area and write roles.
use super::*;
use crate::{
    TextureAccess, TextureEffects, TextureRegion, TextureView, WeakSurface,
    image_footprint::ImageFootprint,
    output::{Output, Roles},
    texture::View,
};
use ash::vk;
use std::sync::OnceLock;

pub(super) struct Local {
    draw: Option<Targets>,
    geometry: Box<[Effect]>,
    live: Mutex<Weak<TextureEffects>>,
}

struct Targets {
    roles: Arc<Roles>,
    color_owner: Weak<[Option<TextureView>]>,
    colors: Box<[Option<Weak<View>>]>,
    depth: Option<Weak<View>>,
    stencil: Option<Weak<View>>,
    rate: Option<Weak<View>>,
    area: vk::Rect2D,
    runs: bool,
}

struct Effect {
    surface: WeakSurface,
    region: TextureRegion,
    read: bool,
    write: bool,
    overwrite: bool,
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

fn empty() -> Arc<TextureEffects> {
    static EMPTY: OnceLock<Arc<TextureEffects>> = OnceLock::new();
    EMPTY
        .get_or_init(|| Arc::new(TextureEffects::new(Vec::new())))
        .clone()
}

impl Local {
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
        draw.colors.len().hash(&mut hash);
        for color in draw.colors.iter() {
            key(color.as_ref()).hash(&mut hash);
        }
        key(draw.depth.as_ref()).hash(&mut hash);
        key(draw.stencil.as_ref()).hash(&mut hash);
        key(draw.rate.as_ref().map(|r| r.source())).hash(&mut hash);
        hash.finish()
    }
    pub fn new(p: &Pipeline, action: &Action) -> (Self, Arc<TextureEffects>) {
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
                color_owner: Arc::downgrade(&d.colors),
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
        let rows = accesses.finish();
        let effects = if rows.is_empty() {
            empty()
        } else {
            Arc::new(TextureEffects::new(rows))
        };
        let geometry = effects
            .accesses()
            .iter()
            .map(|row| Effect {
                surface: row.surface.downgrade(),
                region: row.region,
                read: row.read,
                write: row.write,
                overwrite: row.overwrite,
            })
            .collect();
        (
            Self {
                draw,
                geometry,
                live: Mutex::new(Arc::downgrade(&effects)),
            },
            effects,
        )
    }

    /// Exact target matching has already proved that these incarnations are
    /// kept alive by the admitted action. The idle recipe retains no backing.
    pub fn effects(&self) -> Result<Arc<TextureEffects>, Error> {
        if self.geometry.is_empty() {
            return Ok(empty());
        }
        let mut live = self.live.lock().unwrap();
        if let Some(effects) = live.upgrade() {
            return Ok(effects);
        }
        let rows = self
            .geometry
            .iter()
            .map(|row| {
                Ok(TextureAccess {
                    surface: row
                        .surface
                        .upgrade()
                        .ok_or(Error::Invalid("matched launch target expired"))?,
                    region: row.region,
                    read: row.read,
                    write: row.write,
                    overwrite: row.overwrite,
                })
            })
            .collect::<Result<_, Error>>()?;
        let effects = Arc::new(TextureEffects::new(rows));
        *live = Arc::downgrade(&effects);
        stats::local_rehydrate();
        Ok(effects)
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
                    && (std::ptr::eq(prior.color_owner.as_ptr(), Arc::as_ptr(&next.colors))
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

    pub fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + std::mem::size_of_val(self.geometry.as_ref())
            + self.draw.as_ref().map_or(0, |d| {
                std::mem::size_of_val(d.colors.as_ref()) + d.roles.bytes()
            })
    }
}
