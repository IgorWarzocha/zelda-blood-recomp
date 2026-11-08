//! Translator names for texture shapes, image formats, and geometry topologies.

pub(crate) const TEX_NAMES: [&str; 11] = [
    "", "1d", "1darray", "buffer", "2d", "2darray", "2dms", "2dmsarray", "3d", "cube", "cubearray",
];
pub(crate) const FMT_NAMES: [&str; 40] = [
    "",
    "R8Unorm",
    "R8Snorm",
    "R8Uint",
    "R8Sint",
    "R16Float",
    "R16Unorm",
    "R16Snorm",
    "R16Uint",
    "R16Sint",
    "R32Float",
    "R32Uint",
    "R32Sint",
    "R8G8Unorm",
    "R8G8Snorm",
    "R8G8Uint",
    "R8G8Sint",
    "R16G16Float",
    "R16G16Unorm",
    "R16G16Snorm",
    "R16G16Uint",
    "R16G16Sint",
    "R32G32Float",
    "R32G32Uint",
    "R32G32Sint",
    "R8G8B8A8Unorm",
    "R8G8B8A8Snorm",
    "R8G8B8A8Uint",
    "R8G8B8A8Sint",
    "R16G16B16A16Float",
    "R16G16B16A16Unorm",
    "R16G16B16A16Snorm",
    "R16G16B16A16Uint",
    "R16G16B16A16Sint",
    "R32G32B32A32Float",
    "R32G32B32A32Uint",
    "R32G32B32A32Sint",
    "R10G10B10A2Unorm",
    "R10G10B10A2Uint",
    "R11G11B10Float",
];
pub(crate) const GEOMETRY_NAMES: [&str; 6] =
    ["", "points", "lines", "lines_adjacency", "triangles", "triangles_adjacency"];
pub(crate) const GEOMETRY_VERTICES: [u32; 6] = [0, 1, 2, 4, 3, 6];
pub(crate) const GEOMETRY_OUTPUTS: [&str; 4] = ["", "points", "line_strip", "triangle_strip"];
