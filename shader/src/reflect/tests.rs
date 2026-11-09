use super::*;
use crate::types::ScalarType;

fn host() -> ReflectHost {
    ReflectHost {
        geometry_subgroup: Some(32),
        matrix_max_shared: 0,
    }
}

fn header(bound: u32) -> Vec<u32> {
    vec![0x0723_0203, 0x0001_0000, 0, bound, 0]
}

fn vs_with_location() -> Vec<u32> {
    let mut words = header(8);
    words.extend_from_slice(&[
        (4 << 16) | 71,
        4,
        30,
        0,
        (3 << 16) | 22,
        1,
        32,
        (4 << 16) | 23,
        2,
        1,
        4,
        (4 << 16) | 32,
        3,
        1,
        2,
        (4 << 16) | 59,
        3,
        4,
        1,
    ]);
    words
}

#[test]
fn vertex_reflection_reads_textures_locations_and_queried_slots() {
    let json = br#"{"stage":"vs","tex_queried":[0],"cbufs":[{"binding":1,"slot":3}],"sbufs":[],"textures":[{"binding":3,"type":3,"format":"R8G8B8A8Unorm","cbuf_slot":2,"handle":8,"array":1}],"images":[]}"#;
    let spirv = vs_with_location()
        .into_iter()
        .flat_map(|word| word.to_le_bytes())
        .collect::<Vec<_>>();
    let reflected = parse_shader(json, &spirv, &host(), ReflectFlags::default()).unwrap();
    assert_eq!(reflected.stage, Stage::Vertex);
    assert_eq!(reflected.use_mask.slots, 1);
    assert_eq!(reflected.use_mask.attrs, 1);
    assert_eq!(reflected.inputs.mask, 1);
    assert_eq!(reflected.inputs.slots[0].scalar, ScalarType::Float);
    assert_eq!(reflected.inputs.slots[0].comps, 4);
    assert_eq!(reflected.inputs.slots[0].scalar_bits, 32);
    assert_eq!(reflected.uniform_buffers[0].binding, 1);
    assert_eq!(reflected.uniform_buffers[0].slot, 3);
    assert_eq!(reflected.textures[0].sampler_type, 3);
    assert_eq!(reflected.textures[0].format, 25);
    assert_eq!(reflected.textures[0].slot, 0);
    assert_eq!(reflected.local_size, [1, 1, 1]);
    assert!(reflected.geometry.is_none());
    assert!(reflected.c0.is_none());
}

#[test]
fn fragment_map_keeps_the_sign_bit_and_rejects_a_missing_map() {
    let spirv = header(1)
        .into_iter()
        .flat_map(|word| word.to_le_bytes())
        .collect::<Vec<_>>();
    let reflected = parse_shader(
        br#"{"stage":"ps","frag_out_map":-1}"#,
        &spirv,
        &host(),
        ReflectFlags::default(),
    )
    .unwrap();
    assert_eq!(reflected.fragment_output_map, u32::MAX);
    assert!(
        parse_shader(
            br#"{"stage":"ps"}"#,
            &spirv,
            &host(),
            ReflectFlags::default()
        )
        .is_none()
    );
}

#[test]
fn truncated_spirv_and_bad_pointer_chains_are_rejected() {
    let mut words = header(1);
    words.push(2 << 16);
    let spirv = words
        .into_iter()
        .flat_map(|word| word.to_le_bytes())
        .collect::<Vec<_>>();
    assert!(
        parse_shader(
            br#"{"stage":"vs"}"#,
            &spirv,
            &host(),
            ReflectFlags::default()
        )
        .is_none()
    );
    let good = header(1)
        .into_iter()
        .flat_map(|word| word.to_le_bytes())
        .collect::<Vec<_>>();
    let json = br#"{"stage":"vs","sbufs":[{"binding":1,"flags":128,"pointer_offsets":[4]}]}"#;
    assert!(parse_shader(json, &good, &host(), ReflectFlags::default()).is_none());
}
