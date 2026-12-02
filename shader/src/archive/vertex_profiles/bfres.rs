//! Shape-owned material/vertex joins. No scan for coincidental magic bytes.
use super::super::{
    Error,
    container::{pointer, span, u32},
};
use super::{Material, RawAttribute, read::*};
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
                let record = span(data, at, 16)?;
                let attribute = RawAttribute {
                    format: u32(data, at + 8)?,
                    offset: half(data, at + 12)?,
                    stream: record[14],
                };
                if formats.insert(name(data, at)?, attribute).is_some() {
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
            let archive = name(data, reflection)?;
            let indexed_stride = if archive == "Model" {
                indexed_stride(data, shape, vertex_record)?
            } else {
                None
            };
            result.push(Material {
                asset: format!(
                    "{asset}/{}:{}:{}",
                    name(data, model + 8)?,
                    name(data, shape + 8)?,
                    name(data, mat + 8)?
                ),
                archive,
                model: name(data, reflection + 8)?,
                attributes,
                indexed_stride,
            });
        }
    }
    Ok(result)
}

fn indexed_stride(data: &[u8], shape: usize, vertex: &[u8]) -> Result<Option<u32>, Error> {
    // Main+42d870 reads bit 4 to choose the meshlet route, otherwise +42d878
    // reads the Mesh count. Main+59b44 selects a LOD in the same 0x38-stride array.
    let lods = span(data, shape + 0x5b, 1)?[0] as usize;
    if u32(data, shape + 4)? & 0x10 != 0 || lods == 0 || vertex[0x4d] != 1 {
        return Ok(None);
    }
    let meshes = pointer(data, shape + 0x18)?;
    if meshes == 0 {
        return Ok(None);
    }
    span(data, meshes, lods * 0x38)?;
    for lod in 0..lods {
        let mesh = meshes + lod * 0x38;
        // The SDK wrappers at +27fef0 / +6f840 consume these words.
        // Original conversion tables map (3, 1) to (NVN TRIANGLES, UINT16).
        if (u32(data, mesh + 0x24)?, u32(data, mesh + 0x28)?) != (3, 1)
            || half(data, mesh + 0x34)? == 0
        {
            return Ok(None);
        }
    }
    // Main+422410 and +422444 copy stride, but not the relocated base address.
    let stride = pointer(vertex, 0x38)?;
    if stride == 0 {
        return Ok(None);
    }
    span(data, stride, 16)?;
    let stride = u32(data, stride)?;
    Ok((stride != 0).then_some(stride))
}
