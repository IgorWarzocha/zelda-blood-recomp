//! Lend immutable effect geometry independently of an invocation's surfaces.
use super::TextureEffects;
use crate::{Draw, TextureAccessRef, execute::plan::Local};
use std::sync::{Arc, Weak};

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
