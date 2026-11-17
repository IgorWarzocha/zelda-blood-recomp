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



RPT=json.loads((RUN/'prediction-usefulness.json').read_text())
EXACT=[cold(r['token'],'native-cold-requests') for r in RPT['actual_cold_rows']]
WANTED={r['source'] for r in EXACT}
PRIOR=collections.defaultdict(list)
capacity_line=next(l for l in LOG if 'graphics artifact preparation start' in l)
CAPACITY=int(re.search(r'sampled_capacity_limit=(\d+)',capacity_line)[1])
for p in (ROOT/'native-graphics-requests').glob('*.request'):
    if p.stat().st_mtime>=START:continue
    with p.open('rb') as f:b=f.read(44)
    source=b[12:44].hex()
    if source not in WANTED:continue
    b=p.read_bytes()
    assert hashlib.sha256(b).hexdigest()==p.stem
    raw=b[44:]+(b'\0\0' if b[:8]==b'TKNGFX01' else b'\0' if b[:8]==b'TKNGFX02' else b'')
    spec=Reader(raw).spec()
    assert encode(spec)==raw
    PRIOR[source].append((p.stem,spec,p.stat().st_mtime))

def adapt(spec,target):
    d=copy.deepcopy(spec)
    d['flags']=target['flags'].copy()
    d['float']=target['float'].copy()
    d['subgroup']=target['subgroup']
    used=sum(i[1] for i in d['images'] if i[2]==0)
    available=CAPACITY-used
    if available>=0:
        for i in d['images']:
            if i[2]==0 and i[3]!=4 and i[1]>1:
                next_count=1<<(i[1]-1).bit_length()
                extra=next_count-i[1]
                if extra<=available:
                    available-=extra;i[1]=next_count
    return d

def changes(a,b,path=''):
    if type(a)!=type(b):return [(path,a,b)]
    if isinstance(a,dict):
        return [c for k in a for c in changes(a[k],b[k],path+'.'+k)]
    if isinstance(a,list):
        if len(a)!=len(b):return [(path+'.length',len(a),len(b))]
        return [c for i,(x,y) in enumerate(zip(a,b)) for c in changes(x,y,f'{path}[{i}]')]
    return [(path,a,b)] if a!=b else []

rows=[]
for actual in EXACT:
    now=canonical(actual['source'],actual['spec'])
    choices=[]
    for token,old,mtime in PRIOR[actual['source']]:
        rebuilt=canonical(actual['source'],adapt(old,actual['spec']))
        delta=changes(rebuilt,now)
        fields=[k for k in now if now[k]!=rebuilt[k]]
        key=normal_key(actual['source'],rebuilt)
        choices.append((len(fields),len(delta),token,key,fields,delta,mtime,rebuilt))
    choices.sort(key=lambda x:x[:4])
    best=choices[0]
    hits=[v for v in choices if v[3]==actual['key']]
    file=ROOT/'native-artifacts'/(actual['key']+'.spv-cache')
    priorfile=ROOT/'native-artifacts'/(best[3]+'.spv-cache')
    rows.append({'token':actual['token'],'source':actual['source'],'canonical_key':actual['key'],
    'cold_record_predates_run':actual['request_mtime']<START,
    'current_normal_artifact_mtime':file.stat().st_mtime if file.exists() else None,
    'prior_current_device_request_matches':len(hits),'nearest_prior_request':best[2],
    'nearest_prior_key':best[3],'nearest_prior_normal_artifact_mtime':priorfile.stat().st_mtime if priorfile.exists() else None,
    'nearest_prior_fields':best[4],'nearest_prior_changes':best[5][:24],
    'current_counts':{'images':len(now['images']),'samplers':len(now['samplers']),'inputs':len(now['inputs']),'outputs':len(now['outputs'])},
    'current_non_image_fields':{k:v for k,v in now.items() if k not in ('images','samplers')}})
summary={'startup_graphics_line':capacity_line,'compared_cold_tokens':len(rows),
'prior_selected_observed_requests':sum(len(v) for v in PRIOR.values()),
'cold_records_predating_run':sum(r['cold_record_predates_run'] for r in rows),
'exact_current_device_prior_matches':sum(bool(r['prior_current_device_request_matches']) for r in rows),
'nearest_prior_field_patterns':dict(collections.Counter(','.join(r['nearest_prior_fields']) for r in rows))}
out={'summary':summary,'rows':rows,'field_direction':'prior startup-transformed request -> cold runtime request',
'limits':['Compares exact retained requests after current device and descriptor-capacity transforms.',
'Optional generic SingleSampledImage derivations are not reconstructed without actual source analysis.']}
summary['single_changed_field']='ImageBinding.count in the first typed image group'
summary['runtime_first_group_counts']=sorted({r['nearest_prior_changes'][0][2] for r in rows})
summary['all_differences_only_first_image_count']=all(
    len(r['nearest_prior_changes'])==1 and r['nearest_prior_changes'][0][0]=='.images[0][1]'
    for r in rows)
out['rows']=[{k:v for k,v in r.items() if k not in (
    'current_counts','current_non_image_fields','nearest_prior_fields')} for r in rows]
out['method']={
    'run_revision':'a6470d44232521d91f33bbabbc86d4c8c9b4f359',
    'host_sha256':'4e0182c4e2403ca31be2e08ad87394a1f43c0d8c9043c811afb9696d78ddf8fd',
    'original_sources':len(WANTED),
    'match_scope':'The 26 exact run cold tokens against 290 earlier requests for those 16 sources; current compiler/device/capacity transforms.'}
(RUN/'exact-cold-request-coverage.json').write_text(json.dumps(out,indent=2)+'\n')
print(json.dumps(summary,indent=2))
