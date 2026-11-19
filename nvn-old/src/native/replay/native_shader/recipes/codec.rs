//! Use the shared retained compute request format for both renderers.
use super::*;

pub(super) fn encode(identity: [u8; 32], spec: &n::Specialization) -> Result<Vec<u8>, Error> {
    shader::compute_requests::encode(identity, spec)
        .map_err(|detail| Error::Argument.context(detail))
}

pub(super) fn decode(bytes: &[u8]) -> Result<Recipe, Error> {
    let recipe = shader::compute_requests::decode(bytes)
        .map_err(|detail| Error::Argument.context(detail))?;
    Ok(Recipe {
        identity: recipe.identity,
        spec: recipe.spec,
    })
}
