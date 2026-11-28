//! Full descriptor-view geometry belongs to its original immutable view.
//! Material flags choose a retained profile; no descriptor eligibility lives here.
use super::*;
use crate::{
    Draw, TextureAccess, TextureAccessRef, execute::plan::Local, image_footprint::ImageFootprint,
};
use std::{
    mem::{size_of, size_of_val},
    sync::{
        Weak,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Default)]
struct Counts {
    builds: AtomicU64,
    lends: AtomicU64,
    built_rows: AtomicU64,
    lent_rows: AtomicU64,
}
static COUNTS: Counts = Counts {
    builds: AtomicU64::new(0),
    lends: AtomicU64::new(0),
    built_rows: AtomicU64::new(0),
    lent_rows: AtomicU64::new(0),
};

/// Immutable geometry and access flags. Resource authority remains with the
/// admitted descriptor and the operation's later ordered alias transaction.
pub struct TextureEffects {
    rows: Box<[TextureAccess]>,
    writers: Box<[usize]>,
}
impl TextureEffects {
    pub(crate) fn new(rows: Vec<TextureAccess>) -> Self {
        let writers = rows
            .iter()
            .enumerate()
            .filter_map(|(i, a)| a.write.then_some(i))
            .collect();
        Self {
            rows: rows.into_boxed_slice(),
            writers,
        }
    }
    pub(crate) fn rows(&self) -> &[TextureAccess] {
        &self.rows
    }
    /// Exact immutable effects. These describe geometry, never current byte authority.
    pub fn accesses(&self) -> &[TextureAccess] {
        &self.rows
    }
    pub(crate) fn writes(&self) -> usize {
        self.writers.len()
    }
    pub(crate) fn writer(&self, i: usize) -> &TextureAccess {
        &self.rows[self.writers[i]]
    }
    pub fn retained_metadata_bytes(&self) -> usize {
        size_of::<Self>()
            + 2 * size_of::<usize>()
            + size_of_val(self.rows.as_ref())
            + size_of_val(self.writers.as_ref())
    }
    pub(crate) fn totals() -> [u64; 4] {
        [
            &COUNTS.builds,
            &COUNTS.lends,
            &COUNTS.built_rows,
            &COUNTS.lent_rows,
        ]
        .map(|n| n.load(Ordering::Relaxed))
    }
}
impl TextureView {
    pub(crate) fn descriptor_effects(&self, write: bool) -> Arc<TextureEffects> {
        let mut built = false;
        let effects = self.0.effects[usize::from(write)].get_or_init(|| {
            built = true;
            let mut rows = ImageFootprint::default();
            rows.view(self, None, u32::MAX, self.info().aspects, write, false);
            Arc::new(TextureEffects::new(rows.finish()))
        });
        let (calls, rows) = if built {
            (&COUNTS.builds, &COUNTS.built_rows)
        } else {
            (&COUNTS.lends, &COUNTS.lent_rows)
        };
        calls.fetch_add(1, Ordering::Relaxed);
        rows.fetch_add(effects.rows.len() as u64, Ordering::Relaxed);
        effects.clone()
    }

    // This only asks whether two full-view profiles can contain identical
    // region keys. A conservative overlap chooses the exact union path below.
    pub(crate) fn effects_overlap(&self, other: &Self) -> bool {
        let a = self.info();
        let b = other.info();
        self.surface().identity() == other.surface().identity()
            && a.aspects.intersects(b.aspects)
            && a.levels.start < b.levels.end
            && b.levels.start < a.levels.end
            && (self.surface().0.info.kind == vk::ImageType::TYPE_3D
                || a.layers.start < b.layers.end && b.layers.start < a.layers.end)
    }
}

/// Lend immutable effect geometry independently of an invocation's surfaces.
#[derive(Clone, Copy)]
pub struct TextureEffectRows<'a>(Owner<'a>);

#[derive(Clone, Copy)]
enum Owner<'a> {
    Owned(&'a Arc<TextureEffects>),
    Attachment(&'a Arc<Local>, &'a Draw),
}

impl<'a> From<&'a Arc<TextureEffects>> for TextureEffectRows<'a> {
    fn from(effects: &'a Arc<TextureEffects>) -> Self {
        Self(Owner::Owned(effects))
    }
}

impl<'a> TextureEffectRows<'a> {
    pub(crate) fn attachment(recipe: &'a Arc<Local>, draw: &'a Draw) -> Self {
        Self(Owner::Attachment(recipe, draw))
    }

    /// Guards the original geometry incarnation, not the physical views or
    /// this invocation. Live image/mapping authority still belongs to issue.
    pub fn identity(self) -> usize {
        match self.0 {
            Owner::Owned(effects) => Arc::as_ptr(effects) as usize,
            Owner::Attachment(recipe, _) => Arc::as_ptr(recipe) as usize,
        }
    }

    pub fn downgrade(self) -> Weak<dyn Send + Sync> {
        match self.0 {
            Owner::Owned(effects) => Arc::downgrade(effects) as Weak<dyn Send + Sync>,
            Owner::Attachment(recipe, _) => Arc::downgrade(recipe) as Weak<dyn Send + Sync>,
        }
    }

    pub fn iter(self) -> impl Iterator<Item = TextureAccessRef<'a>> {
        let (owned, attachment) = match self.0 {
            Owner::Owned(effects) => (effects.accesses(), None),
            Owner::Attachment(recipe, draw) => (&[][..], Some((recipe, draw))),
        };
        owned.iter().map(TextureAccessRef::from).chain(
            attachment
                .into_iter()
                .flat_map(|(recipe, draw)| recipe.effects(draw)),
        )
    }
}
