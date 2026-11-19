//! Bounded admission and compile-failure facts.
use super::*;
use crate::native::DeviceSession;

#[derive(Clone)]
pub(super) struct Admission {
    pub instruction: u32,
    pub class: &'static str,
    pub views: usize,
    pub serials: usize,
}

#[derive(Default)]
pub(super) struct Admissions {
    enabled: Option<bool>,
    calls: u64,
    buffer_calls: u64,
    root_calls: u64,
    top: Vec<([u8; 32], Admission)>,
    buffers: Vec<([u8; 32], u64, u32, u32, u64, u64, u64, u64)>,
    roots: Vec<RootProof>,
    opaque_uniforms: Vec<([u8; 32], u32, u8, u32, u64)>,
}

#[derive(Clone, Copy)]
struct RootProof {
    source: [u8; 32],
    program: u64,
    unresolved: u32,
    counts: [u64; 7],
    narrowed: [u64; 3],
    bindings: [u64; 2],
}

impl RootProof {
    fn misses(self) -> u64 {
        self.counts[3..]
            .iter()
            .copied()
            .fold(0, u64::saturating_add)
    }
}

pub(in crate::native::replay::native_shader) fn record_root_proofs(
    source: [u8; 32],
    program: u64,
    compiler_unresolved: u32,
    candidates: u64,
    checked: u64,
    covered: u64,
    missing_inputs: u64,
    pointer_changed: u64,
    unbounded_offset: u64,
    outside_allocation: u64,
    narrowed: [u64; 3],
    bindings: [u64; 2],
) {
    let mut stats = stats().lock().unwrap();
    if !stats.enabled() {
        return;
    }
    stats.root_calls += 1;
    let current = RootProof {
        source,
        program,
        unresolved: compiler_unresolved,
        counts: [
            candidates,
            checked,
            covered,
            missing_inputs,
            pointer_changed,
            unbounded_offset,
            outside_allocation,
        ],
        narrowed,
        bindings,
    };
    if let Some(entry) = stats.roots.iter_mut().find(|entry| {
        entry.source == source
            && entry.program == program
            && entry.unresolved == compiler_unresolved
    }) {
        if current.misses() > entry.misses() {
            *entry = current;
        }
    } else if stats.roots.len() < 16 {
        stats.roots.push(current);
    } else if let Some((index, smallest)) = stats
        .roots
        .iter()
        .enumerate()
        .min_by_key(|(_, entry)| entry.misses())
    {
        if current.misses() > smallest.misses() {
            stats.roots[index] = current;
        }
    }
    if stats.root_calls.is_power_of_two() {
        let [
            candidates,
            checked,
            covered,
            missing,
            changed,
            unbounded,
            outside,
        ] = current.counts;
        eprintln!(
            "nvn.root_proofs_current calls={} source={} program={:#x} compiler_unresolved={:#x} candidates={} checked={} covered={} missing_inputs={} pointer_changed={} unbounded_offset={} outside_allocation={} narrowed_roots={} narrowed_from_bytes={} narrowed_to_bytes={} binding_parts={} binding_regions={}; current operation, overlapping candidate sums, not executed accesses",
            stats.root_calls,
            source_hex(&current.source),
            current.program,
            current.unresolved,
            candidates,
            checked,
            covered,
            missing,
            changed,
            unbounded,
            outside,
            current.narrowed[0],
            current.narrowed[1],
            current.narrowed[2],
            current.bindings[0],
            current.bindings[1]
        );
        for root in &stats.roots {
            let [
                candidates,
                checked,
                covered,
                missing,
                changed,
                unbounded,
                outside,
            ] = root.counts;
            eprintln!(
                "nvn.root_proofs calls={} source={} program={:#x} compiler_unresolved={:#x} candidates={} checked={} covered={} missing_inputs={} pointer_changed={} unbounded_offset={} outside_allocation={} narrowed_roots={} narrowed_from_bytes={} narrowed_to_bytes={} binding_parts={} binding_regions={}; worst retained operation, overlapping candidate sums, not executed accesses",
                stats.root_calls,
                source_hex(&root.source),
                root.program,
                root.unresolved,
                candidates,
                checked,
                covered,
                missing,
                changed,
                unbounded,
                outside,
                root.narrowed[0],
                root.narrowed[1],
                root.narrowed[2],
                root.bindings[0],
                root.bindings[1]
            );
        }
    }
}

fn stats() -> &'static std::sync::Mutex<Admissions> {
    static STATS: std::sync::OnceLock<std::sync::Mutex<Admissions>> = std::sync::OnceLock::new();
    STATS.get_or_init(Default::default)
}

fn source_hex(source: &[u8; 32]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(64);
    for byte in source {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

pub(super) fn enabled() -> bool {
    stats().lock().unwrap().enabled()
}

pub(super) fn record(source: [u8; 32], admissions: &[Admission]) {
    stats().lock().unwrap().record(source, admissions);
}

pub(super) fn opaque_uniform(
    runtime: &DeviceSession,
    source: [u8; 32],
    instruction: u32,
    bank: u8,
    byte: u32,
    range: Range,
) {
    {
        let mut stats = stats().lock().unwrap();
        if !stats.enabled() || stats.opaque_uniforms.len() >= 16 {
            return;
        }
        let key = (source, instruction, bank, byte, range.address);
        if stats.opaque_uniforms.contains(&key) {
            return;
        }
        stats.opaque_uniforms.push(key);
    }
    let result = runtime
        .gpu_spans(range.address, range.size)
        .and_then(|spans| {
            spans
                .into_iter()
                .map(|span| runtime.resource_provenance(span).map(|facts| (span, facts)))
                .collect::<Result<Vec<_>, _>>()
        });
    match result {
        Ok(spans) => {
            if spans.is_empty() {
                eprintln!(
                    "nvn.image_opaque source={} instruction={:#x} bank={} byte={} guest_range={:#x}+{} provenance=no_spans; observed opaque not a known-to-opaque transition",
                    source_hex(&source),
                    instruction,
                    bank,
                    byte,
                    range.address,
                    range.size
                );
            }
            for (span, facts) in spans {
                eprintln!(
                    "nvn.image_opaque source={} instruction={:#x} bank={} byte={} guest_range={:#x}+{} physical_span={:?} queued_inputs={:?} omitted_writers={} observed_opaque_not_transition=true",
                    source_hex(&source),
                    instruction,
                    bank,
                    byte,
                    range.address,
                    range.size,
                    span,
                    facts.queued_inputs,
                    facts.omitted_writers
                );
                for (serial, offset, last, first_full) in facts.invalidations {
                    for (which, invalidation) in [("last", last), ("first_full", first_full)] {
                        if let Some(i) = invalidation {
                            let producer = i.producer.as_ref();
                            eprintln!(
                                "nvn.image_opaque_invalidation source={} instruction={:#x} capture_serial={} capture_offset={} which={} kind={} epoch={} ticket={:?} invalidated_serial={} invalidated_range={:#x}+{} producer_retired={} producer_command={:?} producer_epoch={:?} producer_sources={:02x?}; snapshot metadata may not overlap requested word",
                                source_hex(&source),
                                instruction,
                                serial,
                                offset,
                                which,
                                i.kind,
                                i.epoch,
                                i.ticket,
                                i.serial,
                                i.offset,
                                i.size,
                                i.producer_metadata_retired,
                                producer.and_then(|p| p.command),
                                producer.and_then(|p| p.epoch),
                                producer.map(|p| &p.native_sources)
                            );
                        }
                    }
                }
                for writer in facts.writers {
                    eprintln!(
                        "nvn.image_opaque_writer source={} instruction={:#x} writer_kind={} writer_span={:?} producer_command={:?} producer_epoch={:?} producer_sources={:02x?}; overlap is not proof of cause",
                        source_hex(&source),
                        instruction,
                        writer.kind,
                        writer.span,
                        writer.producer.command,
                        writer.producer.epoch,
                        writer.producer.native_sources
                    );
                }
            }
        }
        Err(error) => eprintln!(
            "nvn.image_opaque source={} instruction={:#x} bank={} byte={} guest_range={:#x}+{} provenance_unavailable={error:?}; observed opaque not a known-to-opaque transition",
            source_hex(&source),
            instruction,
            bank,
            byte,
            range.address,
            range.size
        ),
    }
}

pub(in crate::native::replay::native_shader) fn record_buffer_admission(
    source: [u8; 32],
    program: u64,
    global_access: u32,
    unresolved_access: u32,
    bound_ranges: u64,
    bound_bytes: u64,
    written_ranges: u64,
    written_bytes: u64,
) {
    let mut stats = stats().lock().unwrap();
    if !stats.enabled() {
        return;
    }
    stats.buffer_calls += 1;
    let value = (
        source,
        program,
        global_access,
        unresolved_access,
        bound_ranges,
        bound_bytes,
        written_ranges,
        written_bytes,
    );
    if let Some(entry) = stats.buffers.iter_mut().find(|entry| {
        entry.0 == source
            && entry.1 == program
            && entry.2 == global_access
            && entry.3 == unresolved_access
    }) {
        if written_bytes > entry.7 {
            *entry = value;
        }
    } else if stats.buffers.len() < 16 {
        stats.buffers.push(value);
    } else if let Some((index, smallest)) = stats
        .buffers
        .iter()
        .enumerate()
        .min_by_key(|(_, entry)| entry.7)
    {
        if written_bytes > smallest.7 {
            stats.buffers[index] = value;
        }
    }
    if stats.buffer_calls.is_power_of_two() {
        for (source, program, global, unresolved, ranges, bytes, written, written_bytes) in
            &stats.buffers
        {
            eprintln!(
                "nvn.buffer_admission calls={} source={} program={:#x} global_access={:#x} unresolved_access={:#x} bound_ranges={} bound_bytes={} written_ranges={} written_bytes={}; binding sums may overlap, declared candidates not executed stores",
                stats.buffer_calls,
                source_hex(source),
                program,
                global,
                unresolved,
                ranges,
                bytes,
                written,
                written_bytes
            );
        }
    }
}

impl Admissions {
    pub fn enabled(&mut self) -> bool {
        *self.enabled.get_or_insert_with(|| {
            let default =
                std::env::var("ZELDA_REPLAY_PHASE_PROFILE").as_deref() == Ok("1");
            match std::env::var("ZELDA_NATIVE_ADMISSION_DIAGNOSTICS").as_deref() {
                Ok("0") => false,
                Ok("1") => true,
                Err(std::env::VarError::NotPresent) => default,
                _ => {
                    eprintln!(
                        "nvn: ZELDA_NATIVE_ADMISSION_DIAGNOSTICS must be 0 or 1; retaining phase-linked diagnostic default"
                    );
                    default
                }
            }
        })
    }

    pub fn record(&mut self, source: [u8; 32], admissions: &[Admission]) {
        if !self.enabled() {
            return;
        }
        self.calls += 1;
        for admission in admissions {
            let key = |entry: &([u8; 32], Admission)| {
                entry.0 == source
                    && entry.1.instruction == admission.instruction
                    && entry.1.class == admission.class
            };
            if let Some(entry) = self.top.iter_mut().find(|entry| key(entry)) {
                if admission.views > entry.1.views {
                    entry.1 = admission.clone();
                }
            } else if self.top.len() < 16 {
                self.top.push((source, admission.clone()));
            } else if let Some((index, smallest)) =
                self.top.iter().enumerate().min_by_key(|(_, e)| e.1.views)
            {
                if admission.views > smallest.1.views {
                    self.top[index] = (source, admission.clone());
                }
            }
        }
        if self.calls.is_power_of_two() {
            for (source, entry) in &self.top {
                eprintln!(
                    "nvn.image_admission calls={} source={} instruction={:#x} class={} max_unique_views={} unique_serials={} backing_owners=unknown instruction_limit=256; admitted alternatives, not executed selections",
                    self.calls,
                    source_hex(source),
                    entry.instruction,
                    entry.class,
                    entry.views,
                    entry.serials
                );
            }
        }
    }
}

pub(in crate::native::replay::native_shader) fn compile_failure_facts(
    spec: &n::Specialization,
) -> String {
    use std::fmt::Write;
    let mut facts =
        String::from("immutable native image/sampler specialization at compilation failure:\n");
    for image in spec.images.iter().take(255) {
        let kept = image.instructions.len().min(16);
        let _ = writeln!(
            facts,
            "binding={} count={} kind={:?} shape={:?} component={:?} arrayed={} multisampled={} physical_depth={} format={:#x} access={:#x} swizzle={:?} instructions={:x?} omitted_instructions={}",
            image.binding,
            image.count,
            image.kind,
            image.shape,
            image.component,
            image.arrayed,
            image.multisampled,
            image.depth,
            image.format,
            image.access,
            image.texel_swizzle,
            &image.instructions[..kept],
            image.instructions.len() - kept
        );
    }
    for sampler in spec.samplers.iter().take(8) {
        let kept = sampler.address_modes.len().min(16);
        let _ = writeln!(
            facts,
            "sampler_binding={} count={} address_modes={:?} omitted_address_modes={}",
            sampler.binding,
            sampler.count,
            &sampler.address_modes[..kept],
            sampler.address_modes.len() - kept
        );
    }
    let _ = write!(
        facts,
        "image_groups={} omitted_image_groups={} sampler_groups={} omitted_samplers={}; declared typed facts, not proof of an executed descriptor selection",
        spec.images.len(),
        spec.images.len().saturating_sub(255),
        spec.samplers.len(),
        spec.samplers.len().saturating_sub(8)
    );
    facts
}
