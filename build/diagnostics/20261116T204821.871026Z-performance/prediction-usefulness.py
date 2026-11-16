"""Join only recorded run candidates and observed requests; no shader analysis/emission."""
from pathlib import Path
import collections
import copy
import datetime
import hashlib
import json
import re
import struct

BASE = Path('/home/igorw/Documents/zelda-worktrees/forest-integration-20261116')
RUN = BASE / 'build/diagnostics/20261116T204821.871026Z-performance'
ROOT = BASE / 'build/profile-rust/shader-cache/native-source'
META = json.loads((RUN / 'run.json').read_text())
COMPILER = META['executable']['expected_compiler_id'].encode()
START = datetime.datetime(2026, 11, 16, 20, 48, 21, 871026, datetime.timezone.utc).timestamp()
STOP = (RUN / 'game.err').stat().st_mtime
LOG = (RUN / 'game.err').read_text(errors='replace').splitlines()


class Reader:
    def __init__(self, b):
        self.b, self.i = b, 0

    def raw(self, n):
        assert self.i + n <= len(self.b), ('truncated', self.i, n, len(self.b))
        b = self.b[self.i:self.i + n]
        self.i += n
        return b

    def u8(self):
        return self.raw(1)[0]

    def u32(self):
        return struct.unpack('<I', self.raw(4))[0]

    def vec(self, get):
        n = self.u32()
        assert n <= len(self.b)
        return [get() for _ in range(n)]

    def option(self, get):
        b = self.u8()
        assert b in (0, 1)
        return get() if b else None

    def image(self):
        return [self.u32(), self.u32(), *self.raw(6), self.u32(), self.u32(),
                self.vec(self.u32), list(self.raw(4))]

    def sampler(self):
        return [self.u32(), self.u32(), self.vec(lambda: list(self.raw(3)))]

    def io(self):
        return [self.u32(), *self.raw(4)]

    def spec(self):
        d = {'flags': list(self.raw(3)), 'images': self.vec(self.image),
             'samplers': self.vec(self.sampler), 'inputs': self.vec(self.io),
             'outputs': self.vec(self.u8), 'subgroup': self.u32(),
             'geometry': self.option(self.u8), 'patch': self.u32(),
             'tess': self.option(lambda: list(self.raw(4))), 'float': list(self.raw(2))}
        assert self.i == len(self.b), ('trailing', self.i, len(self.b))
        return d


def u32(v):
    return struct.pack('<I', v)


def vector(values, encode):
    return u32(len(values)) + b''.join(encode(v) for v in values)


def encode(d):
    def image(v):
        return (u32(v[0]) + u32(v[1]) + bytes(v[2:8]) + u32(v[8]) + u32(v[9])
                + vector(v[10], u32) + bytes(v[11]))
    def sampler(v):
        return u32(v[0]) + u32(v[1]) + vector(v[2], bytes)
    def option(v, enc):
        return b'\0' if v is None else b'\1' + enc(v)
    return (bytes(d['flags']) + vector(d['images'], image)
            + vector(d['samplers'], sampler)
            + vector(d['inputs'], lambda v: u32(v[0]) + bytes(v[1:]))
            + vector(d['outputs'], lambda v: bytes([v])) + u32(d['subgroup'])
            + option(d['geometry'], lambda v: bytes([v])) + u32(d['patch'])
            + option(d['tess'], bytes) + bytes(d['float']))


INFO = {}


def info(source):
    if source in INFO:
        return INFO[source]
    link = (ROOT / 'native-direct' / (source + '.origin')).read_bytes()
    assert len(link) == 136 and link[:8] == b'TKNDIR02'
    assert link[8:40].hex() == source and hashlib.sha256(link[:104]).digest() == link[104:]
    b = (ROOT / 'originals' / (link[40:72].hex() + '.source')).read_bytes()
    assert b[:8] == b'TKNOR001' and hashlib.sha256(b[:-32]).digest() == b[-32:]
    cn, sn, tn = struct.unpack_from('<QQQ', b, 40)
    assert len(b) == 72 + cn + sn + tn + 32
    control, code = b[72:72 + cn], b[72 + cn:72 + cn + sn]
    h = struct.unpack_from('<I', code)[0]
    native = control[0x56]
    graphics = h & 31 in (1, 2) and (h >> 5) & 31 == 4
    stage = native if native in (6, 7) else ((h >> 10) & 15) - 1 if graphics else 5
    mask = struct.unpack_from('<I', code, 72)[0] if stage == 4 else 0
    INFO[source] = stage, mask
    return stage, mask


def canonical(source, spec):
    d = copy.deepcopy(spec)
    stage, mask = info(source)
    for v in d['images']:
        if v[2] == 0 and v[3] != 4:
            v[8] = 0
    if stage != 4:
        d['outputs'] = []
    for v in d['samplers']:
        if len(v[2]) == v[1] and all(x in (1, 3, 5, 6, 7) for modes in v[2] for x in modes):
            v[2] = [[7, 7, 7] for _ in range(v[1])]
    default = lambda v: v[2] == 0 and v[3] == 0
    unique = (any(default(v) for v in d['inputs'])
              and len({(v[0] & 255, v[1]) for v in d['inputs']}) == len(d['inputs']))
    if unique:
        d['inputs'] = [v for v in d['inputs'] if not default(v)]
    for v in d['inputs']:
        v[4] = 0
    if stage == 4:
        d['outputs'] = [v if at < 8 and (mask >> (at * 4)) & 15 else 0
                        for at, v in enumerate(d['outputs'])]
        while d['outputs'] and d['outputs'][-1] == 0:
            d['outputs'].pop()
    return d


def normal_key(source, spec, abi=1, optimize=1):
    payload = b'TKNSPV01' + COMPILER + bytes([optimize]) + u32(abi) + bytes.fromhex(source)
    return hashlib.sha256(payload + encode(canonical(source, spec))).hexdigest()


def cold(token, directory):
    p = ROOT / directory / (token + '.request')
    b = p.read_bytes()
    assert b[:8] == b'TKNJOB01' and b[8:72] == COMPILER
    assert hashlib.sha256(b).hexdigest() == token
    abi, optimize = struct.unpack_from('<IB', b, 72)
    source, raw = b[77:109].hex(), b[109:]
    spec = Reader(raw).spec()
    assert encode(spec) == raw
    return {'token': token, 'source': source, 'spec': spec,
            'key': normal_key(source, spec, abi, optimize), 'request_mtime': p.stat().st_mtime}


begins, ends, exact_tokens, compile_keys = {}, {}, {}, collections.defaultdict(list)
for number, line in enumerate(LOG, 1):
    m = re.search(r'native CPU isolated begin kind=candidate token=([0-9a-f]{64})', line)
    if m:
        begins[m[1]] = number
    m = re.search(r'native CPU isolated end kind=candidate token=([0-9a-f]{64}).*?status=exit status: (\d+) elapsed_ms=(\d+)', line)
    if m:
        ends[m[1]] = {'line': number, 'success': m[2] == '0', 'elapsed_ms': int(m[3])}
    m = re.search(r'native CPU cold pending token=([0-9a-f]{64}).*?anticipated=(\w+)', line)
    if m:
        exact_tokens[m[1]] = {'line': number, 'anticipated': m[2] == 'true'}
    m = re.search(r'native.artifact_compile begin job=(\d+) source=([0-9a-f]{64}) key=([0-9a-f]{64}) stage=(\w+)', line)
    if m:
        compile_keys[m[3]].append({'line': number, 'source': m[2], 'job': m[1], 'stage': m[4]})

candidates = [cold(token, 'native-candidate-requests') for token in begins]
exact = [cold(token, 'native-cold-requests') for token in exact_tokens]
candidate_sources = {c['source'] for c in candidates}
exact_keys = {c['key'] for c in exact}
exact_sources = {c['source'] for c in exact}
interesting = candidate_sources | exact_sources
observed, header_count, fresh_total, fresh_sources = [], 0, 0, set()
for p in (ROOT / 'native-graphics-requests').glob('*.request'):
    with p.open('rb') as f:
        header = f.read(44)
    header_count += 1
    assert header[:8] in (b'TKNGFX01', b'TKNGFX02', b'TKNGFX03')
    source, mtime = header[12:44].hex(), p.stat().st_mtime
    fresh = START <= mtime <= STOP
    fresh_total += fresh
    if fresh:
        fresh_sources.add(source)
    if source not in interesting:
        continue
    b = p.read_bytes()
    assert hashlib.sha256(b).hexdigest() == p.stem
    raw = b[44:] + (b'\0\0' if b[:8] == b'TKNGFX01' else b'\0' if b[:8] == b'TKNGFX02' else b'')
    spec = Reader(raw).spec()
    assert encode(spec) == raw
    observed.append({'request': p.stem, 'source': source, 'key': normal_key(source, spec),
                     'mtime': mtime, 'fresh': fresh, 'spec': spec})

by_source = collections.defaultdict(list)
for o in observed:
    by_source[o['source']].append(o)
rows = []
for c in candidates:
    o = by_source[c['source']]
    exact_matches = [v for v in o if v['key'] == c['key']]
    artifact = ROOT / 'native-artifacts' / (c['key'] + '.spv-cache')
    artifact_mtime = artifact.stat().st_mtime if artifact.exists() else None
    rows.append({'token': c['token'], 'source': c['source'], 'stage': info(c['source'])[0],
                 'key': c['key'], 'begin_line': begins[c['token']], 'end': ends.get(c['token']),
                 'request_mtime': c['request_mtime'], 'normal_artifact_mtime': artifact_mtime,
                 'compile_key_validated_in_log': c['key'] in compile_keys,
                 'actual_exact_cold_in_run': c['key'] in exact_keys,
                 'observed_same_source': len(o), 'observed_same_source_fresh': sum(v['fresh'] for v in o),
                 'matches': [{k: v[k] for k in ('request', 'mtime', 'fresh')} for v in exact_matches],
                 'mismatch_fields': sorted({k for v in o if v['fresh'] for k in c['spec']
                                           if canonical(c['source'], c['spec'])[k] != canonical(v['source'], v['spec'])[k]})})

summary = {'run': str(RUN), 'cache': str(ROOT.resolve()), 'compiler_id': COMPILER.decode(),
           'time_bounds_unix': [START, STOP], 'candidate_begins': len(begins),
           'candidate_successful_ends': sum(v['success'] for v in ends.values()),
           'candidate_failed_ends': sum(not v['success'] for v in ends.values()),
           'candidate_supervisor_ms_sum': sum(v['elapsed_ms'] for v in ends.values()),
           'canonical_keys_validated_against_compile_log': sum(r['compile_key_validated_in_log'] for r in rows),
           'graphics_header_records_examined': header_count,
           'observed_graphics_new_during_run': fresh_total,
           'observed_graphics_sources_new_record_during_run': len(fresh_sources),
           'candidate_sources_with_observed_request_any_time': sum(bool(r['observed_same_source']) for r in rows),
           'candidate_sources_with_observed_request_during_run': sum(bool(r['observed_same_source_fresh']) for r in rows),
           'candidate_keys_matching_observed_any_time': sum(bool(r['matches']) for r in rows),
           'candidate_keys_matching_observed_during_run': sum(any(v['fresh'] for v in r['matches']) for r in rows),
           'exact_cold_tokens_in_run': len(exact), 'exact_cold_sources_in_run': len(exact_sources),
           'exact_cold_sources_with_candidate': len(exact_sources & candidate_sources),
           'exact_cold_keys_with_candidate': len(exact_keys & {r['key'] for r in rows}),
           'final_prediction_line': next((l for l in reversed(LOG) if 'program prediction final=true' in l), None)}
report = {'summary': summary, 'candidate_rows': rows,
          'actual_cold_rows': [{k: c[k] for k in ('token', 'source', 'key', 'request_mtime')} | exact_tokens[c['token']] for c in exact],
          'limits': ['Canonicalization is transcribed from current artifact_store.rs and cross-checked against recorded compiler keys.',
                     'Only run candidate/cold tokens, small observed-request headers and linked selected-source headers are read; no archive-wide IR analysis.',
                     'A same-key observed request proves the actual CPU request boundary, not execution, PSO installation, pixels or forest gameplay.',
                     'Normal artifact timestamps exclude an alternate large-CFG policy artifact when no normal file exists.']}
(RUN / 'prediction-usefulness.json').write_text(json.dumps(report, indent=2) + '\n')
print(json.dumps(summary, indent=2))
for r in rows:
    if r['matches'] or r['observed_same_source_fresh']:
        print('CANDIDATE_JOIN', json.dumps(r))

from pathlib import Path
import json,collections,re
run=Path('/home/igorw/Documents/zelda-worktrees/forest-integration-20261116/build/diagnostics/20261116T204821.871026Z-performance')
root=Path('/home/igorw/Documents/zelda-rust/build/profile-rust/shader-cache/native-source')
report=json.loads((run/'prediction-usefulness.json').read_text())
start,stop=report['summary']['time_bounds_unix']
sources={r['source'] for r in report['actual_cold_rows']}
by=collections.defaultdict(list)
fresh=[]
for p in (root/'native-graphics-requests').glob('*.request'):
 with p.open('rb') as f:b=f.read(44)
 s=b[12:44].hex(); t=p.stat().st_mtime
 if s in sources:by[s].append({'request':p.stem,'mtime':t,'predates_run':t<start})
 if start<=t<=stop:fresh.append({'request':p.stem,'source':s,'mtime':t})
stages={}
for line in (run/'game.err').read_text(errors='replace').splitlines():
 m=re.search(r'native.artifact_compile begin .*?source=([0-9a-f]{64}).*?stage=(\w+)',line)
 if m and m[1] in sources:stages[m[1]]=m[2]
analysis={
 'actual_cold_source_count':len(sources),
 'actual_cold_sources_with_graphics_request_before_run':sum(any(r['predates_run'] for r in by[s]) for s in sources),
 'actual_cold_sources_with_graphics_request_any_time':sum(bool(by[s]) for s in sources),
 'actual_cold_stage_counts':dict(collections.Counter(stages.get(s,'unlogged') for s in sources)),
 'candidate_stage_counts':dict(collections.Counter({0:'Vertex',4:'Fragment'}.get(r['stage'],str(r['stage'])) for r in report['candidate_rows'])),
 'fresh_graphics_requests':fresh,
 'actual_cold_sources':[{'source':s,'stage':stages.get(s),'prior_requests':sum(r['predates_run'] for r in by[s]),'observed_requests':len(by[s])} for s in sorted(sources)]}
report['coverage']=analysis
(run/'prediction-usefulness.json').write_text(json.dumps(report,indent=2)+'\n')
print(json.dumps(analysis,indent=2))
