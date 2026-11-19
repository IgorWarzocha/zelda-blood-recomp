use super::{BootFault, Call, fault, raster};
use nvn::abi as vk;

#[derive(Clone, Copy)]
pub(super) struct Draw {
    pub topology: Option<vk::PrimitiveTopology>,
    pub command: Command,
}

#[derive(Clone, Copy)]
pub(super) enum Command {
    Direct {
        first: u32,
        count: u32,
        first_instance: u32,
        instances: u32,
    },
    Indexed {
        count: u32,
        index: Index,
        vertex_offset: i32,
        first_instance: u32,
        instances: u32,
    },
    Indirect {
        arguments: u64,
        index: Option<Index>,
    },
    Mesh {
        first: u32,
        groups: [u32; 3],
    },
    MeshIndirect {
        arguments: u64,
        one_dimensional: bool,
    },
}

#[derive(Clone, Copy)]
pub(super) struct Index {
    pub address: u64,
    pub format: vk::IndexType,
    pub bytes: u64,
}

impl Index {
    fn new(address: u64, kind: u64) -> Result<Self, BootFault> {
        let (format, bytes) = raster::index(kind)?;
        if !address.is_multiple_of(bytes) {
            return Err(fault(("unaligned NVN index address", address, bytes)));
        }
        Ok(Self {
            address,
            format,
            bytes,
        })
    }
}

impl Draw {
    pub fn decode(call: &Call<'_>, name: &str) -> Result<Option<Self>, BootFault> {
        let x = call.cpu.x;
        let word = |idx: usize| {
            u32::try_from(x[idx] as i32)
                .map_err(|_| fault(("negative NVN draw argument", idx, x[idx])))
        };
        let command = match name {
            "nvnCommandBufferDrawArrays" | "nvnCommandBufferDrawArraysInstanced" => {
                Command::Direct {
                    first: word(2)?,
                    count: word(3)?,
                    first_instance: if name.ends_with("Instanced") {
                        word(4)?
                    } else {
                        0
                    },
                    instances: if name.ends_with("Instanced") {
                        word(5)?
                    } else {
                        1
                    },
                }
            }
            "nvnCommandBufferDrawElements"
            | "nvnCommandBufferDrawElementsBaseVertex"
            | "nvnCommandBufferDrawElementsInstanced" => Command::Indexed {
                count: word(3)?,
                index: Index::new(x[4], x[2])?,
                vertex_offset: if name.ends_with("DrawElements") {
                    0
                } else {
                    x[5] as i32
                },
                first_instance: if name.ends_with("Instanced") {
                    word(6)?
                } else {
                    0
                },
                instances: if name.ends_with("Instanced") {
                    word(7)?
                } else {
                    1
                },
            },
            "nvnCommandBufferDrawArraysIndirect" => Command::Indirect {
                arguments: x[2],
                index: None,
            },
            "nvnCommandBufferDrawElementsIndirect" => Command::Indirect {
                arguments: x[4],
                index: Some(Index::new(x[3], x[2])?),
            },
            "nvnCommandBufferDrawMeshTasks" => Command::Mesh {
                first: x[1] as u32,
                groups: [x[2] as u32, 1, 1],
            },
            "nvnCommandBufferDrawMeshTasks3D" => Command::Mesh {
                first: 0,
                groups: [x[1] as u32, x[2] as u32, x[3] as u32],
            },
            "nvnCommandBufferDrawMeshTasksIndirect" | "nvnCommandBufferDrawMeshTasks3DIndirect" => {
                Command::MeshIndirect {
                    arguments: x[1],
                    one_dimensional: !name.contains("3D"),
                }
            }
            _ => return Ok(None),
        };
        let topology = if matches!(command, Command::Mesh { .. } | Command::MeshIndirect { .. }) {
            None
        } else {
            Some(raster::topology(x[1])?)
        };
        Ok(Some(Self { topology, command }))
    }

    pub fn empty(&self) -> bool {
        match self.command {
            Command::Direct {
                count, instances, ..
            }
            | Command::Indexed {
                count, instances, ..
            } => count == 0 || instances == 0,
            Command::Mesh { groups, .. } => groups.contains(&0),
            _ => false,
        }
    }
}
