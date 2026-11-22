use super::{Command, GraphicsRead, Vertices, vk};
use nvn::{
    PhysicalSlice,
    scene::{FadeFetch, FadeOperand},
};

/// The overlay's color weights use attribute locations zero and one. Keep
/// their exact fetch layout; only physically compact declared streams and the
/// exact direct index span are eligible for a passive GPU copy.
pub(super) fn fetch(
    input: &Vertices,
    graphics: &dyn GraphicsRead,
    vertices: &[(u32, PhysicalSlice)],
    command: Command,
    index: Option<&(PhysicalSlice, vk::IndexType)>,
) -> FadeFetch {
    let attributes: Vec<_> = input
        .attributes
        .iter()
        .copied()
        .filter(|a| a.location <= 1)
        .collect();
    let bindings: Vec<_> = input
        .bindings
        .iter()
        .copied()
        .filter(|b| attributes.iter().any(|a| a.binding == b.binding))
        .collect();
    let weight_streams = vertices
        .iter()
        .filter_map(|(slot, data)| {
            if data.size() > 256 || !bindings.iter().any(|b| b.binding == *slot) {
                return None;
            }
            let guest = graphics.vertex(*slot as usize).as_ref()?.address;
            Some((
                *slot,
                FadeOperand {
                    guest,
                    data: data.clone(),
                },
            ))
        })
        .collect();
    let index = match (command, index) {
        (Command::Indexed { index, .. }, Some((data, kind))) if data.size() <= 128 => Some((
            *kind,
            FadeOperand {
                guest: index.address,
                data: data.clone(),
            },
        )),
        _ => None,
    };
    FadeFetch {
        attributes,
        bindings,
        weight_streams,
        index,
    }
}
