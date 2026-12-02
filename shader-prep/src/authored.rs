//! Source-side extraction of the game's renderer construction.
//! A pass row is an obligation, not pipeline readiness. It includes neither
//! runtime program selection operands nor device-qualified stage products.

mod model_shadow;
pub use model_shadow::{MAIN_STATIC_SHADOW_CONFIG, MainStaticShadow, qualify_main_static_shadow};

use shader::{
    Stage,
    archive::{SourceInventory, SourceProgram},
};
use std::{fs::File, io, os::unix::fs::FileExt, path::Path};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Submission {
    Indexed,
    MeshTasks,
}

/// Shared SDK color state for one color view in slot 0 and no depth/stencil.
/// Other state, including alpha-to-coverage, is not qualified here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ColorTarget {
    pub nvn_format: u32,
    pub samples: u8,
    pub logic_op: u8,
    pub blend_bits: u32,
    pub channel_bits: u32,
}

/// Address-free fetch declarations. The producer has not supplied a host
/// address-residue class, so this alone does not authorize a RADV prolog.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct IndexedFetch {
    pub primitive: u32,
    pub index_type: u32,
    pub stride: u32,
    pub attributes: Vec<IndexedAttribute>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct IndexedAttribute {
    pub location: u32,
    pub format: u32,
    pub offset: u32,
}

pub struct Pass<'a> {
    pub name: String,
    pub submission: Submission,
    pub target: ColorTarget,
    pub indexed_fetch: Option<IndexedFetch>,
    /// More than one program means the original pass has variation selection,
    /// not that every program can be paired with every other pass.
    pub programs: Vec<&'a SourceProgram>,
}

// These are anchors in the original *renderer* for this build, not names
// or hashes of shaders inferred from draw history. Both submissions below
// use the same target and SDK color-state construction.
const MAIN_BUILD_ID: [u8; 32] = [
    0xe0, 0xf3, 0xcc, 0xfa, 0xf5, 0x00, 0x65, 0xae, 0x4e, 0xa0, 0x1e, 0xb5, 0xae, 0xb1, 0x3b, 0x1a,
    0x45, 0xda, 0x33, 0x48, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const AGL: &str = concat!(
    "Shader/ApplicationPackage.Nin_Ounce_NVN2.release.sarc.zs/",
    "AglShader.sharcb BAHS program "
);

#[derive(Clone, Copy)]
struct Site {
    lookup: u32,
    init: u32,
    submit: u32,
    submission: Submission,
}

const SITES: [Site; 2] = [
    Site {
        lookup: 0xc340f4,
        init: 0x28825c,
        submit: 0x288668,
        submission: Submission::Indexed,
    },
    Site {
        lookup: 0xc34038,
        init: 0x288a50,
        submit: 0x288b40,
        submission: Submission::MeshTasks,
    },
];

/// Both submits in the same original shading-rate pass owner. Resolution and
/// rectangle count select resource extents and draw operands, not shader state.
/// A different main or archive is uncovered; no recorded recipe fills a gap.
pub fn shading_rate_passes<'a>(
    main: &Path,
    inventory: &'a SourceInventory,
) -> Result<[Pass<'a>; 2], String> {
    let image = Main::open(main).map_err(|e| format!("read {}: {e}", main.display()))?;
    let result = || -> io::Result<_> {
        let nvn_format = image.rate_format()?;
        let [indexed, mesh] = SITES;
        Ok([
            image.pass(indexed, nvn_format, inventory)?,
            image.pass(mesh, nvn_format, inventory)?,
        ])
    };
    result().map_err(|e| format!("shading-rate renderer construction: {e}"))
}

struct Main {
    file: File,
    header: [u8; 0x100],
}

impl Main {
    fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let mut header = [0; 0x100];
        file.read_exact_at(&mut header, 0)?;
        if &header[..4] != b"NSO0"
            || header[0x40..0x60] != MAIN_BUILD_ID
            || word(&header, 0xc) & 7 != 0
        {
            return Err(uncovered("unrecognised or compressed main"));
        }
        Ok(Self { file, header })
    }

    fn rate_format(&self) -> io::Result<u32> {
        // 0x63f220 constructs the per-view 2D image. Lowering at 0x37694
        // reads the conversion table and 0x37d28 passes the NVN format to
        // TextureBuilderSetFormat. The non-MSAA builder clears the sample
        // byte (0x3769c) consumed by TextureBuilderSetSamples (0x37d64).
        let format = movz(self.text(0x63f1f0)?, 0xd280_000a)?;
        if self.text(0x63f200)? != 0xf2c0_002a
            || self.text(0x3769c)? != 0x3901_227f
            || self.text(0xc33f94)? != 0xf900_16e8
            || branch(0x2883c4, self.text(0x2883c4)?)? != 0x245760
        {
            return Err(uncovered("unrecognised render-target constructor"));
        }
        self.read_word(0x20, 0x3f2848c + 4 * format)
    }

    fn pass<'a>(
        &self,
        site: Site,
        nvn_format: u32,
        inventory: &'a SourceInventory,
    ) -> io::Result<Pass<'a>> {
        let name = self.program_name(site.lookup)?;
        let mut programs = Vec::new();
        for program in &inventory.programs {
            let Some(declaration) = program.name.strip_prefix(AGL) else {
                continue;
            };
            if declaration.split_ascii_whitespace().nth(1) == Some(name.as_str()) {
                programs.push(program);
            }
        }
        let input = match site.submission {
            Submission::Indexed => Stage::Vertex,
            Submission::MeshTasks => Stage::Mesh,
        };
        if programs.is_empty()
            || programs.iter().any(|p| {
                p.stages.len() != 2
                    || !p.stages.iter().any(|s| s.stage == input)
                    || !p.stages.iter().any(|s| s.stage == Stage::Fragment)
            })
        {
            return Err(uncovered("missing or incompatible BAHS stage ownership"));
        }
        let submit = match site.submission {
            Submission::Indexed => 0xd63f_0100,
            Submission::MeshTasks => 0xd63f_0120,
        };
        if self.text(site.submit)? != submit
            || branch(site.init, self.text(site.init)?)? != 0x282bf0
            || branch(site.init + 28, self.text(site.init + 28)?)? != 0x282fc0
            // Both callers explicitly clear blend bit 0 before binding.
            || self.text(site.init + 20)? != 0x121f_7908
        {
            return Err(uncovered("unrecognised color state submission"));
        }

        // Common defaults at 0x282bf0, consumed by the color and channel
        // mask setters at 0x283014 and 0x28312c. Upper MOVK bits of x8
        // at 0x282c1c do not affect the blend-mask word read by the binder.
        let default_blend = movz(self.text(0x282c18)?, 0xd280_0008)?;
        let channel_bits = !movz(self.text(0x282c7c)?, 0x1280_0008)?;
        let logic_op = u8::try_from(movz(self.text(0x2830e8)?, 0x5280_0001)?)
            .map_err(|_| uncovered("NVN logic op out of range"))?;
        Ok(Pass {
            name,
            submission: site.submission,
            target: ColorTarget {
                nvn_format,
                samples: 1,
                logic_op,
                blend_bits: default_blend & !1,
                channel_bits,
            },
            indexed_fetch: if site.submission == Submission::Indexed {
                Some(self.indexed_fetch()?)
            } else {
                None
            },
            programs,
        })
    }

    fn indexed_fetch(&self) -> io::Result<IndexedFetch> {
        // The draw binds the two SDK arrays produced at 0x8e56e4.
        // Both attribute selectors read the same buffer initialized at
        // 0x8ed7b0, and 0x8e5cc0 derives stream stride from that buffer.
        if self.text(0x288554)? != 0x5282_7c88
            || self.text(0x28856c)? != 0x5282_8508
            || self.text(0x8e56a4)? != 0x5282_5916
            || self.text(0x8e56bc)? != 0x910e_02a2
            || self.text(0x8e56d0)? != 0x910e_02a2
            || self.text(0x8e56d8)? != 0x5280_0043
            || branch(0x8e56e4, self.text(0x8e56e4)?)? != 0x8e5cc0
            || branch(0x8ed7b0, self.text(0x8ed7b0)?)? != 0x8e6bd0
            || self.text(0x8ed7d8)? != 0xf901_de68
            || self.text(0x8ed804)? != 0xf901_ea68
            || branch(0xc2b590, self.text(0xc2b590)?)? != 0xc2bd90
            || self.text(0xc2bdb0)? != 0xa900_2408
            || branch(0x8ed8d4, self.text(0x8ed8d4)?)? != 0x8eca10
            || self.text(0x8eca6c)? != 0xb900_0a82
        {
            return Err(uncovered("unrecognised indexed fetch ownership"));
        }
        let primitive_word = self.text(0xc2bda4)?;
        let offset_word = self.text(0x8ed800)?;
        if primitive_word & !0x001f_ffe0 != 0xf2c0_0009
            || offset_word & !0x001f_ffe0 != 0xf2c0_0008
            || self.text(0x8ed8c0)? != 0x2a1f_03e2
        {
            return Err(uncovered(
                "unrecognised indexed primitive or attribute words",
            ));
        }
        Ok(IndexedFetch {
            primitive: (primitive_word >> 5) & 0xffff,
            index_type: 0,
            stride: movz(self.text(0x8ed7a8)?, 0x5280_0002)?,
            attributes: vec![
                IndexedAttribute {
                    location: 0,
                    format: movz(self.text(0x8ed7c0)?, 0x5280_0008)?,
                    offset: 0,
                },
                IndexedAttribute {
                    location: 1,
                    format: movz(self.text(0x8ed7fc)?, 0xd280_0008)?,
                    offset: (offset_word >> 5) & 0xffff,
                },
            ],
        })
    }

    fn program_name(&self, site: u32) -> io::Result<String> {
        let page = self.text(site)?;
        let page_offset = self.text(site + 4)?;
        if page & 0x9f00_001f != 0x9000_0001 || page_offset & 0xffc0_03ff != 0x9100_0021 {
            return Err(uncovered("unrecognised program lookup"));
        }
        let delta = i64::from(sign(
            ((page >> 29) & 3) | (((page >> 5) & 0x7ffff) << 2),
            21,
        ));
        let slot = i64::from(site & !0xfff) + delta * 4096 + i64::from((page_offset >> 10) & 0xfff);
        let pointer = u32::try_from(slot).map_err(|_| uncovered("program pointer index"))?;
        let mut address = [0; 8];
        self.read(0x30, pointer, &mut address)?;
        let address = u32::try_from(u64::from_le_bytes(address))
            .map_err(|_| uncovered("program name address"))?;
        let mut text = [0; 64];
        self.read(0x20, address, &mut text)?;
        let len = text
            .iter()
            .position(|&byte| byte == 0)
            .filter(|&len| len > 0)
            .ok_or_else(|| uncovered("unterminated program name"))?;
        String::from_utf8(text[..len].to_vec()).map_err(|_| uncovered("program name encoding"))
    }

    fn text(&self, address: u32) -> io::Result<u32> {
        self.read_word(0x10, address)
    }

    fn read_word(&self, section: usize, address: u32) -> io::Result<u32> {
        let mut bytes = [0; 4];
        self.read(section, address, &mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn read(&self, section: usize, address: u32, into: &mut [u8]) -> io::Result<()> {
        let relative = address
            .checked_sub(word(&self.header, section + 4))
            .filter(|&r| {
                u64::from(r) + into.len() as u64 <= u64::from(word(&self.header, section + 8))
            })
            .ok_or_else(|| uncovered("guest pass address outside its NSO section"))?;
        self.file.read_exact_at(
            into,
            u64::from(word(&self.header, section)) + u64::from(relative),
        )
    }
}

fn movz(op: u32, opcode: u32) -> io::Result<u32> {
    if op & !0x001f_ffe0 != opcode {
        return Err(uncovered("unrecognised immediate"));
    }
    Ok((op >> 5) & 0xffff)
}

fn branch(site: u32, op: u32) -> io::Result<u32> {
    if op >> 26 != 0b100101 {
        return Err(uncovered("unrecognised SDK call"));
    }
    Ok(site.wrapping_add_signed(sign(op & 0x3ff_ffff, 26) * 4))
}

fn sign(value: u32, bits: u32) -> i32 {
    ((value << (32 - bits)) as i32) >> (32 - bits)
}

fn word(header: &[u8; 0x100], at: usize) -> u32 {
    u32::from_le_bytes(header[at..at + 4].try_into().unwrap())
}

fn uncovered(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
