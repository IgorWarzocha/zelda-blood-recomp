"""Checked x86-64-v3 Clang objects from exact, already-preprocessed inputs."""
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import struct
import subprocess
import sys
import tempfile

MAX_SOURCE = 128 * 1024 * 1024
MAX_OBJECT = 64 * 1024 * 1024
COMPILE = ['-x', 'cpp-output', '-c']
FLAGS = {'-O1', '-fPIC', '-fno-strict-aliasing', '-march=x86-64-v3',
         '-fvisibility=hidden', '-Wno-unused-label', '-Wno-return-type',
         '-ffunction-sections'}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def file_hash(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def identity(clang):
    executable = Path(shutil.which(clang) or clang).resolve(strict=True)
    if platform.machine() != 'x86_64':
        raise ValueError('distributed guest compilation requires x86_64 hosts')
    libraries = subprocess.check_output(['ldd', str(executable)], text=True)
    inputs = {'clang': file_hash(executable)}
    for line in libraries.splitlines():
        match = re.search(r'(lib(?:clang[^ ]*|LLVM[^ ]*)) => (/[^ ]+)', line)
        if match:
            inputs[match[1]] = file_hash(match[2])
    version = subprocess.check_output([str(executable), '--version'], text=True)
    target = subprocess.check_output([str(executable), '-dumpmachine'], text=True).strip()
    return str(executable), dict(inputs=inputs, version=version, target=target)


def key_for(input_hash, flags, compiler):
    if not re.fullmatch('[0-9a-f]{64}', input_hash) or any(f not in FLAGS for f in flags):
        raise ValueError('invalid preprocessed input identity or unsupported Clang flags')
    return digest(json.dumps(dict(recipe=COMPILE, source=input_hash, flags=flags,
                                  compiler=compiler), sort_keys=True).encode())


def object_check(data):
    if not 64 <= len(data) <= MAX_OBJECT or data[:6] != b'\x7fELF\x02\x01':
        raise ValueError('Clang output is not a bounded little-endian ELF64 object')
    if struct.unpack_from('<HH', data, 16) != (1, 62):
        raise ValueError('Clang output is not an x86-64 relocatable object')


def cached(cache, key):
    obj = cache / (key + '.object')
    if not obj.exists():
        return None
    if obj.stat().st_size > MAX_OBJECT + 65536:
        raise ValueError('cached Clang object exceeds output bound')
    with obj.open('rb') as stream:
        metadata = header(stream)
        if not 64 <= metadata['size'] <= MAX_OBJECT:
            raise ValueError('invalid cached Clang object size')
        data = exact(stream, metadata['size'])
        if stream.read(1):
            raise ValueError('trailing bytes in cached Clang object')
    object_check(data)
    if metadata != dict(key=key, sha256=digest(data), size=len(data)):
        raise ValueError(f'cached Clang object identity mismatch: {key}')
    return data


def store(cache, key, data):
    object_check(data)
    cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='publish-', dir=cache) as temporary:
        obj = Path(temporary) / 'output.object'
        with obj.open('wb') as stream:
            emit(stream, dict(key=key, sha256=digest(data), size=len(data)))
            stream.write(data)
        obj.replace(cache / (key + '.object'))


def compile_object(cache, key, source, flags, clang, runner=subprocess.run):
    cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='compile-', dir=cache) as temporary:
        temp = Path(temporary)
        src, obj, errors = temp / (key + '.i'), temp / 'output.o', temp / 'errors'
        src.write_bytes(source)
        with errors.open('wb') as log:
            result = runner([clang, *flags, *COMPILE, str(src),
                             '-o', str(obj)], stderr=log, timeout=300)
        if result.returncode:
            with errors.open('rb') as log:
                log.seek(max(0, errors.stat().st_size - 32768))
                detail = log.read().decode(errors='replace')
            raise RuntimeError(f'Clang exited {result.returncode}: {detail}')
        if errors.stat().st_size:
            with errors.open('rb') as log:
                log.seek(max(0, errors.stat().st_size - 32768))
                print(log.read().decode(errors='replace'), file=sys.stderr, end='')
        if obj.stat().st_size > MAX_OBJECT:
            raise ValueError('Clang object exceeds output bound')
        data = obj.read_bytes()
        object_check(data)
        store(cache, key, data)
        return data


def header(stream):
    line = stream.readline(65537)
    if not line:
        raise EOFError('Clang worker pipe closed')
    if len(line) > 65536 or not line.endswith(b'\n'):
        raise ValueError('oversize Clang worker header')
    return json.loads(line)


def emit(stream, value):
    stream.write(json.dumps(value).encode() + b'\n')
    stream.flush()


def exact(stream, size):
    if not 0 < size <= max(MAX_SOURCE, MAX_OBJECT):
        raise ValueError('invalid Clang transport payload size')
    data = bytearray()
    while len(data) < size:
        part = stream.read(min(size - len(data), 1024 * 1024))
        if not part:
            raise EOFError('truncated Clang transport payload')
        data.extend(part)
    return bytes(data)


def main():
    from contextlib import redirect_stdout
    from cpu_envelope import configure_parent
    with redirect_stdout(sys.stderr):
        configure_parent()
    clang, cache_arg, requested_workers = sys.argv[1:]
    cpus = len(os.sched_getaffinity(0))
    workers = min(int(requested_workers) or max(1, cpus * 3 // 4), max(1, cpus * 3 // 4))
    if workers < 1:
        raise ValueError('invalid remote Clang worker budget')
    group = Path('/proc/self/cgroup').read_text().strip().split(':', 2)[2]
    unit = Path(group).name
    if not re.fullmatch(r'zelda_clang_[0-9a-f]{32}_[0-9]+\.scope', unit):
        raise ValueError('Clang worker is not inside its owned scope')
    total = next(int(line.split()[1]) * 1024 for line in Path('/proc/meminfo').read_text().splitlines()
                 if line.startswith('MemTotal:'))
    page = os.sysconf('SC_PAGE_SIZE')
    memory = (total * 3 // 4 // workers) // page * page
    subprocess.run(['systemctl', '--user', 'set-property', '--runtime', unit,
                    f'MemoryMax={memory}', f'MemoryHigh={memory * 9 // 10}',
                    'MemorySwapMax=0'], check=True, stdout=sys.stderr)
    scope = Path('/sys/fs/cgroup') / group.lstrip('/')
    actual = (scope / 'memory.max').read_text().strip()
    if actual == 'max' or int(actual) > memory or (scope / 'memory.swap.max').read_text().strip() != '0':
        raise RuntimeError('owned remote Clang memory budget was not applied')
    cache = Path(cache_arg).expanduser().resolve()
    executable, compiler = identity(clang)
    emit(sys.stdout.buffer, dict(kind='hello', version=1, compiler=compiler,
                                cpus=cpus, memory_max_bytes=int(actual),
                                cgroup=Path('/proc/self/cgroup').read_text(),
                                helper=file_hash(__file__),
                                envelope=file_hash(Path(__file__).with_name('cpu_envelope.py'))))
    while True:
        try:
            request = header(sys.stdin.buffer)
        except EOFError:
            return
        if request.get('kind') == 'close':
            return
        try:
            key = key_for(request['source'], request['flags'], compiler)
            if key != request['key'] or not 0 < request['size'] <= MAX_SOURCE:
                raise ValueError('remote Clang recipe identity mismatch')
            data = cached(cache, key)
            reused = data is not None
            if data is None:
                emit(sys.stdout.buffer, dict(kind='need-source', key=key))
                source = exact(sys.stdin.buffer, request['size'])
                if digest(source) != request['source']:
                    raise ValueError('remote preprocessed source checksum mismatch')
                data = compile_object(cache, key, source, request['flags'], executable)
            emit(sys.stdout.buffer, dict(kind='object', key=key, size=len(data),
                                        sha256=digest(data), reused=reused))
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()
        except Exception as error:
            emit(sys.stdout.buffer, dict(kind='error', message=str(error)[-32768:]))
            raise


if __name__ == '__main__':
    main()
