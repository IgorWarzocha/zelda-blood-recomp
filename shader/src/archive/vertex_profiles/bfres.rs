//! Shape-owned material/vertex joins. No scan for coincidental magic bytes.
use super::super::{
    container::{pointer, span, u32},
    Error,
};
use super::{read::*, Material};
use std::collections::BTreeMap;

pub(super) fn parse(asset: &str, data: &[u8]) -> Result<Vec<Material>, Error> {
    header(data, b"FRES", 10)?;
    let models = pointer(data, 0x28)?;
    let count = half(data, 0xdc)? as usize;
    span(data, models, count * 0x78)?;
    let mut result = Vec::new();
    for i in 0..count {
        let model = models + i * 0x78;
        if span(data, model, 4)? != b"FMDL" {
            return Err(Error("FMDL array magic".into()));
        }
        let shapes = pointer(data, model + 0x28)?;
        let materials = pointer(data, model + 0x38)?;
        let vertices = pointer(data, model + 0x20)?;
        let vertex_count = half(data, model + 0x68)? as usize;
        let shape_count = half(data, model + 0x6a)? as usize;
        let material_count = half(data, model + 0x6c)? as usize;
        span(data, shapes, shape_count * 0x60)?;
        span(data, materials, material_count * 0xb0)?;
        span(data, vertices, vertex_count * 0x58)?;
        for j in 0..shape_count {
            let shape = shapes + j * 0x60;
            if span(data, shape, 4)? != b"FSHP" {
                return Err(Error("FSHP array magic".into()));
            }
            let mat_index = half(data, shape + 0x52)? as usize;
            let vertex_index = half(data, shape + 0x56)? as usize;
            if mat_index >= material_count || vertex_index >= vertex_count {
                return Err(Error(
                    "shape material/vertex index outside declared model".into(),
                ));
            }
            let mat = materials + mat_index * 0xb0;
            let vertex = vertices + vertex_index * 0x58;
            let vertex_record = span(data, vertex, 0x58)?;
            // Shipped material-only models can reserve an entirely empty
            // vertex record. It declares no formats, never implicit Float IO.
            let empty_vertex = vertex_record.iter().all(|&byte| byte == 0);
            if span(data, mat, 4)? != b"FMAT"
                || (&vertex_record[..4] != b"FVTX" && !empty_vertex)
                || pointer(data, shape + 0x10)? != vertex
            {
                return Err(Error("shape material/vertex ownership mismatch".into()));
            }
            let mut formats = BTreeMap::new();
            let attrs = pointer(data, vertex + 8)?;
            let attr_count = span(data, vertex + 0x4c, 1)?[0] as usize;
            span(data, attrs, attr_count * 16)?;
            for k in 0..attr_count {
                let at = attrs + k * 16;
                if formats
                    .insert(name(data, at)?, u32(data, at + 8)?)
                    .is_some()
                {
                    return Err(Error("duplicate FVTX attribute".into()));
                }
            }
            let variation = pointer(data, mat + 0x10)?;
            span(data, variation, 0x50)?;
            let reflection = pointer(data, variation)?;
            span(data, reflection, 0x58)?;
            let reflection_names = dictionary(data, pointer(data, reflection + 0x30)?)?;
            let bindings = pointer(data, variation + 8)?;
            let used = span(data, variation + 0x44, 1)?[0] as usize;
            span(data, bindings, used * 8)?;
            let mut attributes = BTreeMap::new();
            let remap = pointer(data, variation + 0x10)?;
            if used > reflection_names.len() {
                return Err(Error(
                    "material attributes exceed reflection dictionary".into(),
                ));
            }
            let indices = if remap == 0 {
                if used != reflection_names.len() {
                    return Err(Error(
                        "identity material map excludes reflection entries".into(),
                    ));
                }
                (0..used).collect::<Vec<_>>()
            } else {
                // Forward entries are followed by their reflection-to-variation inverse.
                let table = span(data, remap, used + reflection_names.len())?;
                let forward = table[..used]
                    .iter()
                    .map(|&v| v as usize)
                    .collect::<Vec<_>>();
                for (k, &index) in forward.iter().enumerate() {
                    if index >= reflection_names.len() || table[used + index] as usize != k {
                        return Err(Error("material attribute remap is not invertible".into()));
                    }
                }
                for (index, &k) in table[used..].iter().enumerate() {
                    if k != 255 && forward.get(k as usize) != Some(&index) {
                        return Err(Error("material inverse attribute remap mismatch".into()));
                    }
                }
                forward
            };
            for (k, &index) in indices.iter().enumerate() {
                let binding = name(data, bindings + k * 8)?;
                // Missing attributes remain absent: the compiler checks consumed slots.
                if let Some(&format) = formats.get(&binding) {
                    attributes.insert(reflection_names[index].clone(), format);
                }
            }
            result.push(Material {
                asset: format!(
                    "{asset}/{}:{}:{}",
                    name(data, model + 8)?,
                    name(data, shape + 8)?,
                    name(data, mat + 8)?
                ),
                archive: name(data, reflection)?,
                model: name(data, reflection + 8)?,
                attributes,
            });
        }
    }
    Ok(result)
}
