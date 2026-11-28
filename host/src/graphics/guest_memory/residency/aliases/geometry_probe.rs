//! Private qualifying capture, at the original ordered raw-input cut.
//! The diagnostic never reads guest RAM, submits work or waits for a receipt.
use super::{Cut, Words};
use nvn::{Draw, DrawArgs, PhysicalSlice, Program, Submission, abi as vk};
use std::{
    fmt::{self, Write as _},
    fs::{File, OpenOptions},
    io::{BufWriter, Write as _},
    ops::RangeInclusive,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

const CANDIDATES: usize = 192;
const BYTES: usize = 64 * 1024;

pub(super) struct Capture {
    counts: RangeInclusive<u32>,
    attempted: AtomicUsize,
    state: Mutex<Output>,
}

struct Output {
    file: BufWriter<File>,
    total: Counts,
    failed: bool,
}

impl Capture {
    fn open() -> Option<Self> {
        let path = std::env::var_os("ZELDA_NVN_GEOMETRY_FILE")?;
        let range = std::env::var("ZELDA_NVN_GEOMETRY_RANGE").unwrap_or_default();
        let counts = range.split_once(':').and_then(|(lo, hi)| {
            let (lo, hi) = (lo.parse::<u32>().ok()?, hi.parse::<u32>().ok()?);
            (0 < lo && lo <= hi).then_some(lo..=hi)
        });
        let Some(counts) = counts else {
            eprintln!("nvn.geometry unavailable: set ZELDA_NVN_GEOMETRY_RANGE=MIN:MAX");
            return None;
        };
        let file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) => {
                eprintln!("nvn.geometry unavailable: {path:?}: {error}");
                return None;
            }
        };
        eprintln!(
            "nvn.geometry armed range={counts:?} trials={CANDIDATES} bytes_per_trial={BYTES}"
        );
        Some(Self {
            counts,
            attempted: AtomicUsize::new(0),
            state: Mutex::new(Output {
                file: BufWriter::new(file),
                total: Counts::default(),
                failed: false,
            }),
        })
    }
}

pub(super) fn active() -> Option<&'static Capture> {
    static CAPTURE: OnceLock<Option<Capture>> = OnceLock::new();
    CAPTURE
        .get_or_init(Capture::open)
        .as_ref()
        .filter(|_| platform::frame_trace::native_probe_generation() != 0)
}

#[derive(Default)]
pub(super) struct Batch {
    capture: Option<&'static Capture>,
    counts: Counts,
    rows: Vec<String>,
}

#[derive(Default)]
struct Counts {
    reached: usize,
    indirect: usize,
    indirect_unknown: usize,
    candidates: usize,
    gated: usize,
    empty: usize,
    unavailable: usize,
    complete: usize,
    clipped: usize,
}

impl Counts {
    fn add(&mut self, rhs: &Self) {
        self.reached += rhs.reached;
        self.indirect += rhs.indirect;
        self.indirect_unknown += rhs.indirect_unknown;
        self.candidates += rhs.candidates;
        self.gated += rhs.gated;
        self.empty += rhs.empty;
        self.unavailable += rhs.unavailable;
        self.complete += rhs.complete;
        self.clipped += rhs.clipped;
    }
}

impl fmt::Display for Counts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "reached={} indirect={} indirect_unknown={} candidates={} gated={} empty={} unavailable={} complete_bytes={} clipped={}",
            self.reached,
            self.indirect,
            self.indirect_unknown,
            self.candidates,
            self.gated,
            self.empty,
            self.unavailable,
            self.complete,
            self.clipped
        )
    }
}

impl Batch {
    pub(super) fn sample(
        &mut self,
        capture: &'static Capture,
        (logical, op): (usize, usize),
        program: &Program,
        draw: &Draw,
        cut: &Cut<'_>,
    ) {
        self.capture = Some(capture);
        self.counts.reached += 1;
        let visible = Visible {
            accepted: &cut.accepted.words,
            pending: &cut.state.pending.words,
        };
        let (args, indirect) = match &draw.args {
            DrawArgs::Indexed(args) => (*args, None),
            DrawArgs::Indirect { source, count, .. } => {
                self.counts.indirect += 1;
                let mut bytes = [0; 20];
                let Some(part) = (*count == 1)
                    .then(|| visible.read(source, 0, &mut bytes).ok())
                    .flatten()
                else {
                    self.counts.indirect_unknown += 1;
                    return;
                };
                let word =
                    |i: usize| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
                (
                    vk::DrawIndexedIndirectCommand {
                        index_count: word(0),
                        instance_count: word(1),
                        first_index: word(2),
                        vertex_offset: word(3) as i32,
                        first_instance: word(4),
                    },
                    Some((source, part)),
                )
            }
            _ => return,
        };
        if args.index_count == 0 || args.instance_count == 0 {
            self.counts.empty += 1;
            return;
        }
        if !capture.counts.contains(&args.index_count) {
            return;
        }
        self.counts.candidates += 1;
        if program.predicates_image_writes() {
            self.counts.gated += 1;
            return; // No claim about conditional execution.
        }
        let Ok(trial) = capture
            .attempted
            .fetch_update(Relaxed, Relaxed, |n| (n < CANDIDATES).then_some(n + 1))
        else {
            self.counts.clipped += 1;
            return;
        };
        let (source, _) = program.source_lifetime_key();
        let mut row = format!(
            "trial={trial} phase={} logical={logical} source={source} op={op} index_count={} first_index={} vertex_offset={} instance_count={} first_instance={} shaders=",
            platform::frame_trace::native_probe_generation(),
            args.index_count,
            args.first_index,
            args.vertex_offset,
            args.instance_count,
            args.first_instance,
        );
        for id in program.diagnostic_sources_at(op) {
            hex(&mut row, id);
            row.push(',');
        }
        row.push('\n');
        if let Some((source, part)) = indirect {
            operand(&mut row, "indirect", source, 0, 20, part);
        }
        match visible.geometry(&mut row, draw, args) {
            Ok(()) => {
                row.push_str("result=complete-bytes\n");
                self.counts.complete += 1;
            }
            Err(reason) => {
                writeln!(row, "result=unavailable reason={reason}").unwrap();
                self.counts.unavailable += 1;
            }
        }
        self.rows.push(row);
    }

    pub(super) fn accepted(&self, receipt: &Submission) {
        let Some(capture) = self.capture else { return };
        let Ok(mut out) = capture.state.lock() else {
            return;
        };
        let previous = out.total.reached;
        out.total.add(&self.counts);
        if out.failed {
            return;
        }
        let value = receipt.value();
        let timeline = receipt.diagnostic_timeline();
        let result = (|| -> std::io::Result<()> {
            if self.rows.is_empty() && previous.checked_ilog2() == out.total.reached.checked_ilog2()
            {
                return Ok(());
            }
            let header = format!(
                "accepted timeline={timeline} value={value} total={} batch={}",
                out.total, self.counts
            );
            writeln!(out.file, "{header}")?;
            for row in &self.rows {
                out.file.write_all(row.as_bytes())?;
            }
            out.file.flush()
        })();
        if let Err(error) = result {
            out.failed = true;
            eprintln!("nvn.geometry output failed: {error}");
        }
    }
}

struct Visible<'a> {
    accepted: &'a Words,
    pending: &'a Words,
}

impl Visible<'_> {
    fn read(
        &self,
        source: &PhysicalSlice,
        offset: u64,
        dest: &mut [u8],
    ) -> Result<u8, &'static str> {
        let end = offset.checked_add(dest.len() as u64).ok_or("extent")?;
        if end > source.size() {
            return Err("binding-extent");
        }
        self.accepted
            .diagnostic_immutable_bytes(self.pending, source.address() + offset, dest)
    }

    fn geometry(
        &self,
        out: &mut String,
        draw: &Draw,
        args: vk::DrawIndexedIndirectCommand,
    ) -> Result<(), &'static str> {
        let (index, ty) = draw.index.as_ref().ok_or("missing-index")?;
        let width = match *ty {
            vk::IndexType::UINT8_EXT => 1,
            vk::IndexType::UINT16 => 2,
            vk::IndexType::UINT32 => 4,
            _ => return Err("index-type"),
        };
        writeln!(out, "index_type={ty:?}").unwrap();
        let len = (args.index_count as usize)
            .checked_mul(width)
            .filter(|&n| n <= BYTES)
            .ok_or("index-byte-budget")?;
        let offset = u64::from(args.first_index) * width as u64;
        let mut bytes = vec![0; len];
        operand(out, "index", index, offset, len, 0);
        let authority = self.read(index, offset, &mut bytes)?;
        payload(out, "index", authority, &bytes);
        let mut min = u32::MAX;
        let mut max = 0;
        for item in bytes.chunks_exact(width) {
            let mut word = [0; 4];
            word[..width].copy_from_slice(item);
            let word = u32::from_le_bytes(word);
            min = min.min(word);
            max = max.max(word);
        }
        if max == u32::MAX >> (32 - width * 8) {
            return Err("possible-primitive-restart");
        }
        let rebase = |index: u32| {
            u32::try_from(i64::from(index) + i64::from(args.vertex_offset))
                .map_err(|_| "invalid-base-vertex")
        };
        let (first, last) = (rebase(min)?, rebase(max)?);
        let (bindings, attributes) = draw.diagnostic_vertex_rows().ok_or("no-dynamic-layout")?;
        for a in attributes {
            writeln!(
                out,
                "attribute={} binding={} offset={} format={:?}",
                a.location, a.binding, a.offset, a.format
            )
            .unwrap();
        }
        let mut remaining = BYTES - len;
        if bindings.is_empty() || attributes.is_empty() {
            return Err("empty-layout");
        }
        for b in bindings {
            let (first, last) = if b.input_rate == vk::VertexInputRate::VERTEX {
                (first, last)
            } else {
                (
                    args.first_instance,
                    args.first_instance
                        .checked_add((args.instance_count - 1) / b.divisor)
                        .ok_or("instance-extent")?,
                )
            };
            let buffer = draw
                .vertices
                .iter()
                .find(|(slot, _)| *slot == b.binding)
                .map(|(_, s)| s)
                .ok_or("missing-binding")?;
            let offset = u64::from(first) * u64::from(b.stride);
            let len =
                usize::try_from((u64::from(last) - u64::from(first) + 1) * u64::from(b.stride))
                    .ok()
                    .filter(|&n| n != 0 && n <= remaining)
                    .ok_or("vertex-byte-budget-or-zero-stride")?;
            remaining -= len;
            writeln!(out, "binding={} stride={} rate={:?} divisor={} first_element={first} last_element={last}", b.binding, b.stride, b.input_rate, b.divisor).unwrap();
            operand(out, "vertex", buffer, offset, len, 0);
            bytes.resize(len, 0);
            let authority = self.read(buffer, offset, &mut bytes)?;
            payload(out, "vertex", authority, &bytes);
        }
        Ok(())
    }
}

fn operand(
    out: &mut String,
    role: &str,
    source: &PhysicalSlice,
    offset: u64,
    len: usize,
    proof: u8,
) {
    write!(out, "operand={role} guest={:#x?} bda={:#x} native_offset={:#x} add={offset:#x} bytes={len} ordered_cpu_proof={proof} maps=",
        source.diagnostic_guest_address(), source.address(), source.diagnostic_buffer_offset()).unwrap();
    for map in source.mapping_witnesses() {
        write!(out, "{:x},", map.identity()).unwrap();
    }
    out.push('\n');
}

fn payload(out: &mut String, role: &str, authority: u8, bytes: &[u8]) {
    write!(out, "payload={role} ordered_cpu_proof={authority} hex=").unwrap();
    hex(out, bytes);
    out.push('\n');
}

fn hex(out: &mut String, bytes: &[u8]) {
    const HEX: &[u8] = b"0123456789abcdef";
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 15) as usize] as char);
    }
}
