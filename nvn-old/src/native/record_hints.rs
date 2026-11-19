//! Metadata hints covered by native allocation ownership or capability bounds.
//! No render-enabling, shading-rate or other unimplemented work is accepted here.
use super::{Error, Runtime};

impl Runtime {
    pub(super) fn record_hints(&self, name: &str, cpu: &cpu::Cpu) -> Result<bool, Error> {
        let x = cpu.x;
        match name {
            // These are scheduling permissions, not completion requirements.
            // Queue priority is fixed at device creation; no work is omitted.
            "nvnCommandBufferSetComputeOverlapMode"|"nvnCommandBufferSetComputeWorkloadPriority"
            // Vulkan owns shader scratch and image/depth compression metadata.
            |"nvnCommandBufferSetShaderScratchMemory"|"nvnCommandBufferSetStencilCullCriteria"
            |"nvnCommandBufferSetColorReductionEnable"|"nvnCommandBufferSetColorReductionThresholds"
            |"nvnCommandBufferSetTiledCacheAction"|"nvnCommandBufferSetTiledCacheTileSize"
            |"nvnCommandBufferOverrideSubtileSize"|"nvnCommandBufferSetZCullZF32CompressionEnable"
            |"nvnCommandBufferSaveZCullData"|"nvnCommandBufferRestoreZCullData"=>{},
            "nvnCommandBufferSetProvokingVertexMode"=> {
                if x[1] as u32!=0 {return Err(Error::Unsupported("nondefault NVN provoking vertex mode".into()));}
                // Mode zero is LAST, already the actual NVN raster contract.
            }
            "nvnCommandBufferSetConservativeRasterEnable" if x[1]&255==0=>{},
            "nvnCommandBufferSetConservativeRasterDilate" if cpu.v[0] as u32==0=>{},
            "nvnCommandBufferSetDepthBounds" if x[1]&255==0=>{},
            _=>return Ok(false),
        }
        self.shared.commands.with(x[0], |command| {
            if !command.is_recording() {
                return Err(Error::Recording(crate::RecordError::NotRecording));
            }
            Ok(true)
        })
    }
}
