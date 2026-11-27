//! One matched-pose census of original indirect headers and foliage producers.
use super::compute::Dispatch;
use crate::graphics::guest_shaders::BindingRead;
use crate::graphics::native_backend::Preparation;
use nvn::{DispatchTarget, Draw, DrawArgs, Error, PhysicalSlice, Recorder};
use std::sync::atomic::{AtomicU64, Ordering};

static OCCURRENCE: AtomicU64 = AtomicU64::new(0);
const PASS12: &str = "d55ebdbe35126662b3c640fda420c450a150ab7211f7cdfb3f572bee7550d589";
const PASS13: &str = "8489100596070ccf71700284f61b88e95914d065f555413f3906a9d5c44eea16";

pub(super) struct Compute {
    source: String,
    heads: Vec<(usize, u64)>,
    occurrence: u64,
    snapshot: Option<(DispatchTarget, Vec<(usize, u64, u64)>, String)>,
}

pub(super) fn compute(
    program: &shader::native::Source,
    bindings: &impl BindingRead,
) -> Option<Compute> {
    let arguments = nvn::argument_probe_active();
    let snapshot = nvn::dispatch_capture_active();
    if !arguments && !snapshot {
        return None;
    }
    let source = hex(&program.identity());
    let snapshot = match source.as_str() {
        PASS12 => Some((DispatchTarget::Pass12, 4..=8)),
        PASS13 => Some((DispatchTarget::Pass13, 4..=4)),
        _ => None,
    }
    .filter(|(target, _)| target.active())
    .and_then(|(target, slots)| {
        // A missing slot must refuse the capture, not stand in for membership.
        let outputs = slots
            .map(|slot| {
                bindings
                    .storage(slot)
                    .map_or((slot, 0, 0), |range| (slot, range.address, range.size))
            })
            .collect();
        let analysis = program.analysis().ok()?;
        let layout = &analysis.operand_layout;
        let mut receipt = format!("operand-words\t{}\n", layout.words());
        use std::fmt::Write;
        for (i, span) in layout.ranges(0).iter().enumerate() {
            writeln!(
                receipt,
                "c0-span-{i}\t{}\t{}\t{}",
                span.logical, span.root, span.bytes
            )
            .ok()?;
        }
        Some((target, outputs, receipt))
    });
    if !arguments && snapshot.is_none() {
        return None;
    }
    // Original sources and SSBO roles joined in the retained Talk captures.
    // Slots, rather than historical device addresses, name the current rows.
    let slots: &[usize] = match source.as_str() {
        "524b8fc720db4a785deec3f6d2f8b2f82c934bc10bc43b5dacfae591c65ecef9" => &[1, 2],
        PASS12 => &[2, 3, 4, 5],
        PASS13 => &[2, 3, 4],
        "32ef13348c0e051fb5667c97d28f1d3e39ec91ce89c36eed5b525aae9d97b4aa" => &[1, 3],
        "a53389fadcca18f482c3b487ff2f2bfa2919bf44bd954c7a1adbfb8c52250b84" => &[2],
        "ea82b8999cc125401cb0eecb096fe8efd6e8c6e9444c6512497ec00b168cfee5" => &[6],
        "b13a394e190d12c28d2169938347ed08f3b24ecb47a7752ac7288c5c2df250a7" => &[4],
        _ => return None,
    };
    let heads = slots
        .iter()
        .filter(|_| arguments)
        .filter_map(|&slot| {
            let range = bindings.storage(slot).ok()?;
            (range.size >= 12 && range.address.is_multiple_of(4)).then_some((slot, range.address))
        })
        .collect();
    Some(Compute {
        source,
        heads,
        occurrence: OCCURRENCE.fetch_add(1, Ordering::Relaxed),
        snapshot,
    })
}

impl Compute {
    pub(super) fn start_snapshot(
        &self,
        recorder: &mut Recorder<'_>,
        stage: &crate::graphics::guest_shaders::StagePacket,
        packet: &nvn::ShaderPacket,
        arguments: &PhysicalSlice,
        driver: Option<&PhysicalSlice>,
        subgroup: u32,
        pipeline: usize,
    ) -> Option<nvn::DispatchCapture> {
        let (target, outputs, receipt) = self.snapshot.as_ref()?;
        if !target.active() {
            return None;
        }
        if *target == DispatchTarget::Pass12
            && (!stage.artifact.interface.images.is_empty()
                || !stage.artifact.interface.samplers.is_empty()
                || !stage.descriptors().is_empty())
        {
            eprintln!("nvn.pass12_capture unavailable reason=descriptor-backed-input");
            return None;
        }
        let spec = stage.stage().specialization;
        let mut meta = format!(
            "source\t{}\nartifact\t{}\ncompiler\t{}\npipeline\t{pipeline:x}\noccurrence\t{}\nsubgroup\t{subgroup}\nlocal_size\t{}\t{}\t{}\n",
            self.source,
            hex(&stage.artifact.fingerprint),
            shader::native::compiler_identity(),
            self.occurrence,
            stage.artifact.local_size[0],
            stage.artifact.local_size[1],
            stage.artifact.local_size[2],
        );
        meta.push_str(receipt);
        for (id, value) in spec {
            use std::fmt::Write;
            let _ = writeln!(meta, "spec\t{id}\t{value}");
        }
        nvn::DispatchCapture::begin(recorder, *target, packet, arguments, driver, outputs, meta)
    }

    pub(super) fn heads(&self, device: &Preparation) -> Vec<(usize, u64, PhysicalSlice)> {
        self.heads
            .iter()
            .filter_map(|&(slot, addr)| match device.binding(addr, 12) {
                Ok(slice) => Some((slot, addr, slice)),
                Err(error) => {
                    eprintln!(
                        "nvn.argument_probe unavailable source={} slot={slot} reason={error:?}",
                        self.source
                    );
                    None
                }
            })
            .collect()
    }

    pub(super) fn label(&self, kind: &str, dispatch: Dispatch, artifact: &[u8; 32]) -> String {
        let groups = match dispatch {
            Dispatch::Direct(groups) => format!("{groups:?}"),
            Dispatch::Indirect(arguments) => format!("indirect guest_arguments={arguments:x}"),
        };
        format!(
            "kind={kind} occurrence={} source={} artifact={} grid={groups}",
            self.occurrence,
            self.source,
            hex(artifact)
        )
    }
}

pub(super) fn mesh(
    record: &mut Recorder<'_>,
    draw: &Draw,
    guest: Option<&PhysicalSlice>,
    stages: impl Iterator<Item = ([u8; 32], [u8; 32])>,
) -> Result<(), Error> {
    let DrawArgs::MeshIndirect { source } = &draw.args else {
        return Ok(());
    };
    if !nvn::argument_probe_active() {
        return Ok(());
    }
    let stages: Vec<_> = stages
        .map(|(source, artifact)| (hex(&source), hex(&artifact)))
        .collect();
    let role = if draw.colors.iter().any(Option::is_some) {
        "color"
    } else if draw.depth.is_some() {
        "depth-only"
    } else {
        "other"
    };
    record.probe_arguments(
        format!(
            "kind=mesh role={role} area={}x{} viewport={:?} stages={stages:?}",
            draw.area.extent.width, draw.area.extent.height, draw.viewport
        ),
        source,
        guest,
        true,
    )
}

fn hex(value: &[u8; 32]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(64);
    for byte in value {
        write!(text, "{byte:02x}").expect("string formatting");
    }
    text
}
