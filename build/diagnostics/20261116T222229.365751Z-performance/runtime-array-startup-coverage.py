"""Read-only 26-request join at the recorded 9057-line startup snapshot."""
from pathlib import Path
import copy,hashlib,json,re,struct,time,datetime,collections,itertools
ROOT=Path('/home/igorw/Documents/zelda-rust/build/profile-rust/shader-cache/native-source')
RUN=Path('/home/igorw/Documents/zelda-worktrees/forest-runtime-image-integration-20261116/build/diagnostics/20261116T222229.365751Z-performance')
RECEIPT=Path('/home/igorw/Documents/zelda-worktrees/forest-runtime-image-integration-20261116/build/diagnostics/20261116T204821.871026Z-performance/exact-cold-request-coverage.json')
COMPILER=b'ed6564ef0e149ff9e37d9a61bae1759e27ae78c3ca215ac9232b1d494b0a7924'
OLD=b'4c4e5af11b1232b69ac71cc78da7e3590e216595a2ef2a7d557ae273417f6532'
START=datetime.datetime(2026,11,16,22,22,29,365751,tzinfo=datetime.timezone.utc).timestamp()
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



def real(path,token):
 b=path.read_bytes();assert len(b)<=1048576 and hashlib.sha256(b).hexdigest()==token;return b

def runtime_key(source,spec):
 d=canonical(source,spec)
 eligible=lambda v:v[2]==0 and v[3]!=4 and v[1]>1
 enabled=info(source)[0] in (0,4) and any(eligible(v) for v in d['images']) and all(not eligible(v) or v[1]<=1<<20 for v in d['images']) and sum(v[1] for v in d['images'] if v[2]==0)<=8388606
 if enabled:
  for v in d['images']:
   if eligible(v):v[1]=0xffffffff
 return hashlib.sha256(b'TKNSPV01'+COMPILER+b'\1'+u32(1)+bytes.fromhex(source)+encode(d)+bytes([enabled])).hexdigest(),enabled
rows=[]
for capture in json.loads(RECEIPT.read_text())['rows']:
 token=capture['token'];b=real(ROOT/'native-cold-requests'/(token+'.request'),token)
 assert b[:8]==b'TKNJOB01' and b[8:72]==OLD and b[72:77]==u32(1)+b'\1'
 source=b[77:109].hex();spec=Reader(b[109:]).spec();key,enabled=runtime_key(source,spec)
 prior=capture['nearest_prior_request'];p=real(ROOT/'native-graphics-requests'/(prior+'.request'),prior)
 assert p[12:44].hex()==source and p[:8] in [b'TKNGFX01',b'TKNGFX02',b'TKNGFX03']
 old=Reader(p[44:]+(bytes(2) if p[:8]==b'TKNGFX01' else bytes(1) if p[:8]==b'TKNGFX02' else b'')).spec()
 old['flags']=spec['flags'].copy();old['float']=spec['float'].copy();old['subgroup']=spec['subgroup']
 prior_key,prior_enabled=runtime_key(source,old)
 path=ROOT/'native-artifacts'/(key+'.spv-cache');artifact=None
 if path.exists():
  with path.open('rb') as f:header=f.read(48)
  assert header[:8]==b'TKNSPV01' and header[8:40].hex()==key
  artifact={'bytes':path.stat().st_size,'mtime':path.stat().st_mtime,'created_this_run':path.stat().st_mtime>=START}
 rows.append({'captured_token':token,'source':source,'key':key,'runtime_mode':enabled,'prior_runtime_mode':prior_enabled,'prior_key_matches':prior_key==key,'artifact':artifact})
keys={r['key'] for r in rows};jobs={};done={};events=collections.defaultdict(list);cold=[];phases={};waits={};calls={};returned=[];streaming=[]
for n,line in enumerate(itertools.islice((RUN/'game.err').open(errors='replace'),9057),1):
 line=line.rstrip()
 m=re.search(r'native.artifact_compile begin job=(\d+) source=([a-f0-9]{64}) key=([a-f0-9]{64}) stage=(\S+)',line)
 if m:
  jobs[m[1]]={'source':m[2],'key':m[3],'line':n,'stage':m[4]}
  if m[3] in keys:events[m[3]].append({'line':n,'event':'compile_begin','job':m[1]})
 m=re.search(r'native.artifact_compile end job=(\d+) success=(\S+) elapsed_ms=(\d+)',line)
 if m:
  done[m[1]]=m[2]
  if m[1] in jobs and jobs[m[1]]['key'] in keys:events[jobs[m[1]]['key']].append({'line':n,'event':'compile_end','success':m[2]=='true','elapsed_ms':int(m[3])})
 m=re.search(r'native CPU cold pending token=([a-f0-9]{64})',line)
 if m:cold.append({'line':n,'token':m[1],'text':line})
 for tag in ['graphics artifact preparation complete','retained graphics recipes=','native preparation CPU heartbeat','native preparation driver','startup request plan']:
  if tag in line:phases[tag]={'line':n,'text':line}
 m=re.search(r'vk: native driver credit wait id=(\d+) words=(\d+) elapsed_ms=(\d+)',line)
 if m:waits[m[1]]={'id':int(m[1]),'words':int(m[2]),'elapsed_ms':int(m[3]),'line':n}
 m=re.search(r'vk.native_compile active id=(\d+) kind=(\S+) .*?elapsed_ms=(\d+)',line)
 if m:calls[m[1]]={'id':int(m[1]),'kind':m[2],'elapsed_ms':int(m[3]),'line':n}
 m=re.search(r'vk.native_compile returned id=(\d+) kind=(\S+) .*?elapsed_ms=(\d+) success=(\S+)',line)
 if m:calls.pop(m[1],None);returned.append({'id':int(m[1]),'kind':m[2],'elapsed_ms':int(m[3]),'success':m[4],'line':n})
 m=re.search(r'native-compute streaming compiler .*?job=(\d+) id=(\d+).*?success=(\S+)',line)
 if m:waits.pop(m[2],None);streaming.append({'job':int(m[1]),'program_id':int(m[2]),'success':m[3],'line':n})
for row in rows:row['compile_events']=events[row['key']]
for row in cold:
 b=real(ROOT/'native-cold-requests'/(row['token']+'.request'),row['token'])
 if b[8:72]!=COMPILER:row['current_compiler']=False;continue
 spec=Reader(b[109:-1]).spec();key,mode=runtime_key(b[77:109].hex(),spec)
 row.update(source=b[77:109].hex(),runtime_flag=b[-1],predicted_runtime_key=key,was_captured_key=key in keys)
report={'snapshot_unix':time.time(),'run':str(RUN),'log_lines':n,'captured_requests':len(rows),'unique_keys':len(keys),'current_files':sum(r['artifact'] is not None for r in rows),'prior_key_matches':sum(r['prior_key_matches'] for r in rows),'recorded_startup_success_keys':sum(any(e.get('event')=='compile_end' and e.get('success') for e in events[key]) for key in keys),'rows':rows,'live_cold':cold,'phases':phases,'driver_calls_returned':len(returned),'driver_calls_returned_graphics':sum(r['kind']=='graphics' for r in returned),'streaming_completed':len(streaming),'driver_active_calls':list(calls.values()),'driver_oldest_credit_waits':sorted(waits.values(),key=lambda v:-v['elapsed_ms'])[:5],'latest_driver_returned':returned[-3:],'owner_installed_receipt_present':'retained graphics recipes=' in phases}
print(json.dumps(report,sort_keys=True))
