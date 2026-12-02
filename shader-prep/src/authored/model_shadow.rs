//! The original Main scene's static shadow target, not a retained draw recipe.

use super::{IndexedAttribute, IndexedFetch, Main, uncovered};
use std::{io, path::Path};

pub const MAIN_STATIC_SHADOW_CONFIG: &str =
    "gsys/ModelSceneConfigParam/Main.gsys__ModelSceneConfigParam.bgyml";

pub struct MainStaticShadow {
    nvn_format: u32,
    vertex_formats: [(u32, u32); 56],
}

impl MainStaticShadow {
    pub fn load(main: &Path, romfs: &Path) -> Result<Self, String> {
        let mut rom = fs::romfs::RomFs::open_prepared(romfs)
            .map_err(|err| format!("open Main shadow RomFS: {err:?}"))?;
        let mount = "shadow-preparation";
        rom.mount(mount)
            .map_err(|err| format!("mount Main shadow RomFS: {err:?}"))?;
        let handle = rom
            .open(
                &format!("{mount}:/{MAIN_STATIC_SHADOW_CONFIG}"),
                fs::OpenMode::READ,
            )
            .map_err(|err| format!("open Main shadow config: {err:?}"))?;
        let result = (|| {
            let size = rom
                .size(handle)
                .map_err(|err| format!("size Main shadow config: {err:?}"))?;
            if !(1..=0x1_0000).contains(&size) {
                return Err("unexpected Main shadow config size".into());
            }
            let mut config = vec![0; size as usize];
            let count = rom
                .read(handle, 0, &mut config)
                .map_err(|err| format!("read Main shadow config: {err:?}"))?;
            if count != config.len() as u64 {
                return Err("short read of Main shadow config".into());
            }
            qualify_main_static_shadow(main, &config)
        })();
        let closed = rom.close(handle);
        let output = result?;
        closed.map_err(|err| format!("close Main shadow config: {err:?}"))?;
        Ok(output)
    }

    /// No color targets, no stencil, one non-MSAA depth view.
    pub fn nvn_format(&self) -> u32 {
        self.nvn_format
    }

    pub fn samples(&self) -> u8 {
        1
    }

    /// Translate the shape's BFRES format through the same table as the guest
    /// attribute constructor. Format zero does not declare a fetch.
    fn nvn_vertex_format(&self, bfres_format: u32) -> Option<u32> {
        let i = self
            .vertex_formats
            .binary_search_by_key(&bfres_format, |&(format, _)| format)
            .ok()?;
        let format = self.vertex_formats[i].1;
        (format != 0).then_some(format)
    }

    /// A source-backed class for the actual VS input mask. Runtime variant
    /// selection is not needed to rule out a missing consumed location.
    pub fn indexed_fetch(
        &self,
        fetch: &shader::archive::vertex_profiles::IndexedFetch,
        mut locations: u32,
    ) -> Option<IndexedFetch> {
        let mut attributes = Vec::with_capacity(locations.count_ones() as usize);
        for attr in &fetch.attributes {
            let bit = 1u32 << attr.location;
            if locations & bit == 0 {
                continue;
            }
            attributes.push(IndexedAttribute {
                location: attr.location,
                format: self.nvn_vertex_format(attr.bfres_format)?,
                offset: u32::from(attr.offset),
            });
            locations &= !bit;
        }
        (locations == 0 && !attributes.is_empty()).then_some(IndexedFetch {
            primitive: 4,
            index_type: 1,
            stride: fetch.stride,
            attributes,
        })
    }

    /// A2C is inherited, not implied by the material's alpha-test option.
    /// With only MRT0 RGBA exported, both host states are legal even though
    /// the pass binds no color view. Neither variant asserts guest selection.
    pub fn alpha_to_coverage(
        &self,
        fragment_mask: u32,
        writes_depth: bool,
        writes_sample_mask: bool,
    ) -> Option<[bool; 2]> {
        (fragment_mask == 0xf && !writes_depth && !writes_sample_mask).then_some([false, true])
    }
}

pub fn qualify_main_static_shadow(main: &Path, config: &[u8]) -> Result<MainStaticShadow, String> {
    let result = || -> io::Result<_> {
        let image = Main::open(main)?;
        let config = read_config(config)?;
        // Main+0x9acd6c routes the depth choice via +0x9cb270 into
        // +0x9cc990. Mode Depth bypasses the separate shadow-color pass at
        // +0xfe2c08. The depth-only bind (+0x9cca38 → +0x245950)
        // precedes the Model static shadow draw at +0x4fc64.
        if config.enabled != Some(1)
            || config.mode != Some(image.read_word(0x20, 0x3f2aa48)?)
            || config.depth != Some(image.read_word(0x20, 0x3e20980)?)
        {
            return Err(uncovered("not the enabled Main Depth_32 shadow profile"));
        }
        // Depth_32 (enum 0) through the original two consumer tables:
        // +0x708124 maps to the texture layout, +0x9c91a4 to NVN format.
        let layout = image.read_word(0x20, 0x3c831b8)?;
        if layout != 0x5c {
            return Err(uncovered("unexpected static shadow texture layout"));
        }
        let nvn_format = image.read_word(0x20, 0x3f2848c + layout * 4)?;
        if nvn_format != 0x34 {
            return Err(uncovered("unexpected static shadow NVN format"));
        }
        // +422d4c calls +12a3380 to search these original format pairs.
        let mut table = [0; 56 * 8];
        image.read(0x20, 0x3e59974, &mut table)?;
        let vertex_formats = std::array::from_fn(|i| {
            let at = i * 8;
            (
                u32::from_le_bytes(table[at..at + 4].try_into().unwrap()),
                u32::from_le_bytes(table[at + 4..at + 8].try_into().unwrap()),
            )
        });
        if !vertex_formats.windows(2).all(|p| p[0].0 < p[1].0) {
            return Err(uncovered("unexpected vertex format order"));
        }
        Ok(MainStaticShadow {
            nvn_format,
            vertex_formats,
        })
    };
    result().map_err(|err| format!("Main static shadow configuration: {err}"))
}

#[derive(Default)]
struct Config {
    enabled: Option<u32>,
    mode: Option<u32>,
    depth: Option<u32>,
}

fn read_config(data: &[u8]) -> io::Result<Config> {
    // These three scalar fields are in the root dictionary of shipped
    // little-endian BYML v7; no generic tree or unbounded string scan.
    if data.get(..4) != Some(b"YB\x07\x00") {
        return Err(uncovered("unexpected scene config BYML version"));
    }
    let keys = word(data, 4)? as usize;
    let root = word(data, 12)? as usize;
    let key_count = node(data, keys, 0xc2)?;
    let row_count = node(data, root, 0xc1)?;
    let offsets = span(data, keys + 4, (key_count + 1) * 4)?;
    let rows = span(data, root + 4, row_count * 8)?;
    let mut config = Config::default();
    for row in rows.chunks_exact(8) {
        let key = word(row, 0)?;
        let index = (key & 0xff_ffff) as usize;
        if index >= key_count {
            return Err(uncovered("scene config key outside dictionary"));
        }
        let start = word(offsets, index * 4)? as usize;
        let end = word(offsets, (index + 1) * 4)? as usize;
        let name = span(
            data,
            keys + start,
            end.checked_sub(start)
                .ok_or_else(|| uncovered("out-of-order scene config key string"))?,
        )?;
        let nul = name
            .iter()
            .position(|&byte| byte == 0)
            .ok_or_else(|| uncovered("unterminated scene config key"))?;
        let name = &name[..nul];
        let (slot, kind) = match name {
            b"CreateStaticDepthShadow" => (&mut config.enabled, 0xd0),
            b"StaticSdwShadowMapType" => (&mut config.mode, 0xd3),
            b"StaticSdwDepthFormatName" => (&mut config.depth, 0xd3),
            _ => continue,
        };
        if key >> 24 != kind || slot.replace(word(row, 4)?).is_some() {
            return Err(uncovered("ambiguous static shadow config field"));
        }
    }
    Ok(config)
}

fn node(data: &[u8], at: usize, expected: u8) -> io::Result<usize> {
    let head = word(data, at)?;
    if head as u8 != expected {
        return Err(uncovered("unexpected scene config BYML node"));
    }
    Ok((head >> 8) as usize)
}

fn word(data: &[u8], at: usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(span(data, at, 4)?.try_into().unwrap()))
}

fn span(data: &[u8], at: usize, len: usize) -> io::Result<&[u8]> {
    at.checked_add(len)
        .and_then(|end| data.get(at..end))
        .ok_or_else(|| uncovered("scene config BYML range"))
}
