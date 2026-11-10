//! Hints fulfilled by the serial renderer's full barriers/owned allocations.
//! No render-enabling, shading-rate or other unimplemented work is accepted here.
use super::{Error, Runtime};

impl Runtime {
    pub(super) fn record_hints(&self, name: &str, cpu: &cpu::Cpu) -> Result<bool, Error> {
        let x = cpu.x;
        match name {
            // Execution ordering is conservative; allowing overlap or giving
            // this sole physical queue a priority cannot require more work.
            "nvnCommandBufferSetComputeOverlapMode"|"nvnCommandBufferSetComputeWorkloadPriority"
            // Vulkan owns shader scratch and image/depth compression metadata.
            |"nvnCommandBufferSetShaderScratchMemory"|"nvnCommandBufferSetStencilCullCriteria"
            |"nvnCommandBufferSetColorReductionEnable"|"nvnCommandBufferSetColorReductionThresholds"
            |"nvnCommandBufferSetTiledCacheAction"|"nvnCommandBufferSetTiledCacheTileSize"
            |"nvnCommandBufferOverrideSubtileSize"|"nvnCommandBufferSetZCullZF32CompressionEnable"
            |"nvnCommandBufferSaveZCullData"|"nvnCommandBufferRestoreZCullData"
            // Discard permits undefined contents; retaining contents is valid.
            |"nvnCommandBufferDiscardColor"|"nvnCommandBufferDiscardDepthStencil"=>{},
            "nvnCommandBufferSetPatchSize"=> {
                if !(1..=32).contains(&(x[1] as u32)) {return Err(Error::Argument);}
                // No patch workload can run: binding tessellation stages is
                // rejected explicitly before pipeline construction.
            }
            "nvnCommandBufferSetProvokingVertexMode"=> {
                if x[1] as u32!=0 {return Err(Error::Unsupported("nondefault NVN provoking vertex mode".into()));}
                // Mode zero is LAST, already the actual NVN raster contract.
            }
            "nvnCommandBufferSetConservativeRasterEnable" if x[1]&255==0=>{},
            "nvnCommandBufferSetConservativeRasterDilate" if cpu.v[0] as u32==0=>{},
            "nvnCommandBufferSetDepthBounds" if x[1]&255==0=>{},
            _=>return Ok(false),
        }
        let command = self.commands.get(&x[0]).ok_or(Error::Object(x[0]))?;
        if !command.is_recording() {
            return Err(Error::Recording(crate::RecordError::NotRecording));
        }
        Ok(true)
    }
}
