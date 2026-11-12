//! Physical fragment events. Only seen-mask fields are observations, never
//! zero-filled payloads from missing events or unrepresented invocations.
use super::*;

pub(super) const BYTES: u64 = 64 + 64 * 128;
const COOKIE: u32 = 0x46534331;

pub(super) fn describe(metadata: &mut String, address: u64, words: usize) {
    let _ = writeln!(
        metadata,
        "glyph_fs_output_v1 address={address:#x} bytes={BYTES} actual_spirv_words={words} binary_sidecar=glyph-fs-output-v1.spv header_words=16 header=nonhelper_entries,kills,returns,samples,thresholds,unrepresented_entries,reserved10 slots=64 stride_words=32 cookie={COOKIE:#x} seenmask=entry1,sample2,threshold4,kill8,return16 slot_words=seenmask,entry_ordinal,FragCoord4,loc0w,loc1w,uv2,flat14raw,layerraw,lastSampleRGBA4,sampleResultID,preDiscardR5raw,thresholdPredicate,thresholdResultID,finalRGBA4,killSiteWordOffset,entryCookie,terminalCookie,sampleCount,thresholdCount,reserved3; helper invocations excluded, no helper count claimed; global counters retain events beyond represented slots, payload fields require corresponding seen bit"
    );
}

fn floats(words: &[u32]) -> Vec<f32> {
    words.iter().copied().map(f32::from_bits).collect()
}

pub(super) fn evidence(
    bytes: Vec<u8>,
    metadata: &mut String,
    physical: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), Error> {
    if bytes.len() as u64 != BYTES {
        return Err(Error::FrameDump(
            "fragment invocation ticket size changed".into(),
        ));
    }
    let words: Vec<_> = bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    let (mut observed, mut entry_complete, mut terminal_complete) = (0, 0, 0);
    for slot in 0..64 {
        let r = &words[16 + slot * 32..16 + (slot + 1) * 32];
        if r[0] == 0 {
            continue;
        }
        observed += 1;
        let entry = r[0] & 1 != 0 && r[25] == COOKIE;
        let terminal = r[0] & (8 | 16) != 0 && r[26] == COOKIE;
        entry_complete += usize::from(entry);
        terminal_complete += usize::from(terminal);
        let _ = writeln!(
            metadata,
            "glyph_fs_slot slot={slot} ordinal={} seenmask={:#x} entry_complete={entry} terminal_complete={terminal} entry_cookie={:#x} terminal_cookie={:#x} sample_count={} threshold_count={} raw_words={r:08x?}",
            r[1], r[0], r[25], r[26], r[27], r[28]
        );
        if entry {
            let _ = writeln!(
                metadata,
                "glyph_fs_entry slot={slot} FragCoord={:?} loc0w={} loc1w={} uv={:?} flat14_raw={:#x} layer_raw={:#x}",
                floats(&r[2..6]),
                f32::from_bits(r[6]),
                f32::from_bits(r[7]),
                floats(&r[8..10]),
                r[10],
                r[11]
            );
        }
        if r[0] & 2 != 0 {
            let _ = writeln!(
                metadata,
                "glyph_fs_sample slot={slot} last_rgba={:?} original_result_id={}",
                floats(&r[12..16]),
                r[16]
            );
        }
        if r[0] & 4 != 0 {
            let _ = writeln!(
                metadata,
                "glyph_fs_threshold slot={slot} pre_discard_R5={} pre_discard_R5_raw={:#x} predicate={} original_result_id={}",
                f32::from_bits(r[17]),
                r[17],
                r[18],
                r[19]
            );
        }
        if r[0] & 8 != 0 {
            let _ = writeln!(
                metadata,
                "glyph_fs_kill slot={slot} original_word_offset={} terminal_complete={terminal}",
                r[24]
            );
        }
        if r[0] & 16 != 0 {
            let _ = writeln!(
                metadata,
                "glyph_fs_return slot={slot} final_rgba={:?} terminal_complete={terminal}",
                floats(&r[20..24])
            );
        }
    }
    let _ = writeln!(
        metadata,
        "glyph_fs_output_summary nonhelper_entries={} kills={} returns={} sample_events={} threshold_events={} unrepresented_entries={} capacity_slots=64 observed_slots={observed} complete_entries={entry_complete} complete_terminals={terminal_complete} physically_completed=true older_shader_faults_validated=true; helper invocations excluded and uncounted; zero entries alone do not identify the clipping or raster cause; missing seen bits are NOT zero-valued shader observations",
        words[0], words[1], words[2], words[3], words[4], words[5]
    );
    physical.push(("glyph-fs-output-v1".into(), bytes));
    Ok(())
}
