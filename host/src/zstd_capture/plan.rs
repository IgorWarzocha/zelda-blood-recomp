//! Original helper operand inventory. A declined plan never executes a substitute.
use cpu::Cpu;
use memory::{CpuReadIdentity, CpuReadLoan, GuestAddr};

const BLOCK: u64 = 128 << 10;
const HISTORY: u64 = 256 << 10;
const OUTPUT: u64 = 512 << 10;
const TOTAL: u64 = 2 << 20;

#[derive(Clone, Copy, Debug)]
pub enum Decline {
    Range,
    Layout,
    Memory,
    Contended,
    MappingChanged,
    RegisterOnly,
}

impl Decline {
    pub fn name(self) -> &'static str {
        match self {
            Self::Range => "range_or_capture_limit",
            Self::Layout => "unsupported_observed_layout",
            Self::Memory => "cpu_read_loan_unavailable",
            Self::Contended => "address_space_contended",
            Self::MappingChanged => "original_mapping_or_topology_changed",
            Self::RegisterOnly => "register_only_entry",
        }
    }
}

pub struct Bytes {
    pub label: String,
    pub address: u64,
    pub identity: CpuReadIdentity,
    pub data: Vec<u8>,
}

struct Span {
    label: String,
    address: u64,
    size: u64,
}

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("fixed original field"))
}

fn read<const N: usize>(loan: &CpuReadLoan<'_>, address: u64) -> Result<[u8; N], Decline> {
    let mut bytes = [0; N];
    loan.read(GuestAddr::new(address), &mut bytes)
        .ok_or(Decline::Memory)?;
    Ok(bytes)
}

fn at(base: u64, offset: u64) -> Result<u64, Decline> {
    base.checked_add(offset).ok_or(Decline::Range)
}

fn add(
    spans: &mut Vec<Span>,
    label: &str,
    address: u64,
    size: u64,
    maximum: u64,
) -> Result<(), Decline> {
    if size > maximum || address.checked_add(size).is_none() {
        return Err(Decline::Range);
    }
    if size != 0 {
        spans.push(Span {
            label: label.into(),
            address,
            size,
        });
    }
    Ok(())
}

fn sequence(loan: &CpuReadLoan<'_>, cpu: &Cpu) -> Result<Vec<Span>, Decline> {
    let mut spans = Vec::new();
    let context = read::<24>(loan, at(cpu.x[0], 0x7050)?)?;
    let literal_size = word(&read::<8>(loan, at(cpu.x[0], 0x7138)?)?, 0);
    let state = read::<0x70>(loan, cpu.x[1])?;
    let literal = word(&read::<8>(loan, cpu.x[3])?, 0);
    let prefix = word(&context, 0);
    let virtual_start = word(&context, 8);
    let dictionary_end = word(&context, 16);
    let stream_start = word(&state, 0x18);
    let stream_pointer = word(&state, 0x10);
    let stream_size = stream_pointer
        .checked_sub(stream_start)
        .and_then(|size| size.checked_add(8))
        .ok_or(Decline::Range)?;
    let output_size = cpu.x[5].checked_sub(cpu.x[4]).ok_or(Decline::Range)?;
    let prefix_size = cpu.x[4].checked_sub(prefix).ok_or(Decline::Range)?;
    let dictionary_size = prefix.checked_sub(virtual_start).ok_or(Decline::Range)?;
    let dictionary_start = dictionary_end
        .checked_sub(dictionary_size)
        .ok_or(Decline::Range)?;
    add(&mut spans, "context_history", at(cpu.x[0], 0x7050)?, 24, 24)?;
    add(
        &mut spans,
        "context_literal_size",
        at(cpu.x[0], 0x7138)?,
        8,
        8,
    )?;
    add(&mut spans, "sequence_state", cpu.x[1], 0x70, 0x70)?;
    add(&mut spans, "remaining_sequences", cpu.x[2], 4, 4)?;
    add(&mut spans, "literal_pointer", cpu.x[3], 8, 8)?;
    add(
        &mut spans,
        "bitstream",
        stream_start,
        stream_size,
        BLOCK + 8,
    )?;
    add(
        &mut spans,
        "literals_and_padding",
        literal,
        at(literal_size, 8)?,
        BLOCK + 8,
    )?;
    add(&mut spans, "prefix_history", prefix, prefix_size, HISTORY)?;
    add(
        &mut spans,
        "dictionary_history",
        dictionary_start,
        dictionary_size,
        HISTORY,
    )?;
    add(
        &mut spans,
        "output_and_padding",
        cpu.x[4],
        at(output_size, 16)?,
        OUTPUT + 16,
    )?;
    add(
        &mut spans,
        "original_stack",
        cpu.sp.checked_sub(0x1b0).ok_or(Decline::Range)?,
        0x1b0,
        0x1b0,
    )?;
    // Original eight-byte FSE symbols, with the preceding table header.
    // Capture the complete maximum table class, including unused entries.
    for (name, state_at, table_at, entries) in [
        ("literal_length_table", 0x28, 0x30, 512u64),
        ("offset_table", 0x38, 0x40, 256),
        ("match_length_table", 0x48, 0x50, 512),
    ] {
        if word(&state, state_at) >= entries {
            return Err(Decline::Layout);
        }
        let table = word(&state, table_at)
            .checked_sub(8)
            .ok_or(Decline::Range)?;
        add(&mut spans, name, table, 8 + entries * 8, 4104)?;
    }
    Ok(spans)
}

fn huffman(loan: &CpuReadLoan<'_>, cpu: &Cpu) -> Result<Vec<Span>, Decline> {
    let mut spans = Vec::new();
    let header = read::<4>(loan, cpu.x[4])?;
    // The original producer writes the table log at +2 and preserves +3.
    // The decoder's halfword load is masked by its modulo-64 shift count.
    let log = header[2];
    if header[1] != 0 || !(1..=12).contains(&log) {
        return Err(Decline::Layout);
    }
    add(&mut spans, "compressed_literals", cpu.x[2], cpu.x[3], BLOCK)?;
    add(
        &mut spans,
        "literal_output_and_padding",
        cpu.x[0],
        at(cpu.x[1], 16)?,
        BLOCK + 16,
    )?;
    add(
        &mut spans,
        "huffman_table",
        cpu.x[4],
        4 + (2u64 << log),
        8196,
    )?;
    add(
        &mut spans,
        "original_stack",
        cpu.sp.checked_sub(0xb0).ok_or(Decline::Range)?,
        0xb0,
        0xb0,
    )?;
    Ok(spans)
}

pub fn before(loan: &CpuReadLoan<'_>, cpu: &Cpu, kind: usize) -> Result<Vec<Bytes>, Decline> {
    let mut spans = if kind == 0 {
        sequence(loan, cpu)?
    } else {
        huffman(loan, cpu)?
    };
    spans.sort_by_key(|span| span.address);
    let mut merged: Vec<Span> = Vec::new();
    for span in spans {
        if let Some(last) = merged.last_mut()
            && span.address < last.address + last.size
        {
            last.size = (span.address + span.size).max(last.address + last.size) - last.address;
            last.label.push('+');
            last.label.push_str(&span.label);
        } else {
            merged.push(span);
        }
    }
    let total = merged
        .iter()
        .try_fold(0u64, |sum, span| sum.checked_add(span.size));
    if total.is_none_or(|size| size > TOTAL) {
        return Err(Decline::Range);
    }
    merged
        .into_iter()
        .map(|span| {
            let mut data = vec![0; span.size as usize];
            let identity = loan
                .read(GuestAddr::new(span.address), &mut data)
                .ok_or(Decline::Memory)?;
            Ok(Bytes {
                label: span.label,
                address: span.address,
                identity,
                data,
            })
        })
        .collect()
}

pub fn after(loan: &CpuReadLoan<'_>, before: &[Bytes]) -> Result<Vec<Bytes>, Decline> {
    before
        .iter()
        .map(|original| {
            let mut data = vec![0; original.data.len()];
            let identity = loan
                .read(GuestAddr::new(original.address), &mut data)
                .ok_or(Decline::Memory)?;
            if identity != original.identity {
                return Err(Decline::MappingChanged);
            }
            Ok(Bytes {
                label: original.label.clone(),
                address: original.address,
                identity,
                data,
            })
        })
        .collect()
}
