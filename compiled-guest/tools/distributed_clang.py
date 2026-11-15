"""Disjoint desktop/server lanes for the existing generated-C compilation list."""
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
from pathlib import Path
import queue
import re
import shlex
import signal
import subprocess
import sys
import tempfile
import threading
import time
import uuid

import clang_worker as worker


def enter_budget():
    tools = Path(__file__).resolve().parents[2] / 'tools'
    sys.path.insert(0, str(tools))
    import run_resources
    return run_resources.enter(75, entrypoint=Path(__file__).with_name('build.py'))


class Processes:
    def __init__(self):
        self.lock = threading.Lock()
        self.active = set()
        self.stopped = False

    def run(self, arguments, *, timeout=300, check=False, **kwargs):
        with self.lock:
            if self.stopped:
                raise RuntimeError('generated compilation cancelled')
            process = subprocess.Popen(list(map(str, arguments)), start_new_session=True, **kwargs)
            self.active.add(process)
        try:
            result = process.wait(timeout=timeout)
            if check and result:
                raise subprocess.CalledProcessError(result, arguments)
            return subprocess.CompletedProcess(arguments, result)
        finally:
            if process.poll() is None:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                process.wait()
            with self.lock:
                self.active.remove(process)

    def cancel(self):
        with self.lock:
            self.stopped = True
            for process in self.active:
                if process.poll() is None:
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass


class Remote:
    def __init__(self, server, command, unit, slice_name, log, expected, helper_hash, envelope_hash):
        self.server, self.unit = server, unit
        self.errors = log.open('ab', buffering=0)
        self.process = subprocess.Popen(['ssh', '-oBatchMode=yes', '-oConnectTimeout=10',
                                         '-oServerAliveInterval=5', '-oServerAliveCountMax=3',
                                         server, command], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=self.errors)
        try:
            hello = worker.header(self.process.stdout)
            if (hello.get('kind') != 'hello' or hello.get('version') != 1
                    or hello.get('compiler') != expected or hello.get('helper') != helper_hash
                    or hello.get('envelope') != envelope_hash
                    or f'/zelda_cpu.slice/{slice_name}/' not in hello.get('cgroup', '')):
                raise ValueError('server Clang/helper identity differs; use matching Clang or --desktop-only')
            self.cpus = hello['cpus']
        except BaseException:
            self.close(cancel=True)
            raise

    def compile(self, key, source, flags):
        worker.emit(self.process.stdin, dict(kind='compile', key=key, source=worker.digest(source),
                                             size=len(source), flags=flags))
        answer = worker.header(self.process.stdout)
        if answer.get('kind') == 'need-source' and answer.get('key') == key:
            self.process.stdin.write(source)
            self.process.stdin.flush()
            answer = worker.header(self.process.stdout)
        if answer.get('kind') == 'error':
            raise RuntimeError('server Clang failed: ' + answer['message'])
        if answer.get('kind') != 'object' or answer.get('key') != key:
            raise ValueError('server returned an unexpected compilation outcome')
        if not 64 <= answer['size'] <= worker.MAX_OBJECT:
            raise ValueError('remote Clang object exceeds output bound')
        data = worker.exact(self.process.stdout, answer['size'])
        worker.object_check(data)
        if worker.digest(data) != answer['sha256']:
            raise ValueError('remote Clang object transport checksum mismatch')
        return data, answer['reused']

    def close(self, cancel=False):
        try:
            if not cancel and self.process.poll() is None:
                worker.emit(self.process.stdin, dict(kind='close'))
                self.process.stdin.close()
                self.process.wait(timeout=10)
            if self.process.poll() is None:
                subprocess.run(['ssh', '-oBatchMode=yes', '-oConnectTimeout=10', self.server,
                                shlex.join(['systemctl', '--user', 'stop', self.unit])],
                               check=True, timeout=30, stdout=self.errors, stderr=self.errors)
                self.process.wait(timeout=10)
            if not cancel and self.process.returncode:
                raise RuntimeError(f'server Clang worker exited {self.process.returncode}: {self.unit}')
        finally:
            if self.process.poll() is None:
                self.process.kill()
                self.process.wait()
            self.errors.close()


def remote_setup(server, work, token, compiler, remote_clang, server_jobs):
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.@-]*', server):
        raise ValueError('compile server must be an SSH host alias')
    from cpu_envelope import child_slice
    helper = Path(worker.__file__).resolve()
    envelope = Path(__file__).resolve().parents[2] / 'tools/cpu_envelope.py'
    helper_hash, envelope_hash = worker.file_hash(helper), worker.file_hash(envelope)
    probe = subprocess.check_output(['ssh', '-oBatchMode=yes', '-oConnectTimeout=10', server,
                                     'python3 -c ' + shlex.quote(
                                         'import pathlib; print(pathlib.Path.home())')], text=True).strip()
    if not probe.startswith('/') or '\n' in probe:
        raise ValueError('invalid server home directory')
    cache = Path(probe) / '.cache/zelda-rust/clang-objects'
    bundle = cache / ('worker-' + worker.digest((helper_hash + envelope_hash).encode()))
    # Only these two owned helper sources travel; no checkout or private asset tree.
    subprocess.run(['ssh', '-oBatchMode=yes', '-oConnectTimeout=10', server,
                    shlex.join(['mkdir', '-p', str(bundle)])], check=True)
    subprocess.run(['scp', '-q', '-oBatchMode=yes', '-oConnectTimeout=10',
                    str(helper), str(envelope), server + ':' + shlex.quote(str(bundle))], check=True)
    slice_name = child_slice('native', token)

    def launch(index):
        unit = 'zelda_clang_' + token + '_' + str(index) + '.scope'
        command = shlex.join(['systemd-run', '--user', '--scope', '--quiet', '--collect',
                              '--slice=' + slice_name, '--unit=' + unit, '--',
                              'python3', str(bundle / helper.name), remote_clang, str(cache),
                              str(server_jobs or 0)])
        return Remote(server, command, unit, slice_name, work / ('clang-server-' + str(index) + '.log'),
                      compiler, helper_hash, envelope_hash)
    return launch


def compile_flags(arguments):
    result, index = [], 0
    while index < len(arguments):
        if arguments[index] in ('-I', '-include'):
            index += 2
        else:
            result.append(str(arguments[index]))
            index += 1
    return result


class Inputs:
    def __init__(self):
        self.lock = threading.Lock()
        self.hashes = {}

    def proof(self, depfile, started):
        names = shlex.split(depfile.read_text().replace('\\\n', ' ').split(':', 1)[1])
        result = {}
        with self.lock:
            for name in names:
                path = Path(name).resolve(strict=True)
                stat = path.stat()
                stamp = (stat.st_ino, stat.st_dev, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns)
                if max(stat.st_mtime_ns, stat.st_ctime_ns) > started:
                    raise ValueError(f'compiler input changed during preprocessing: {path}')
                cached = self.hashes.get(path)
                if cached is None or cached[0] != stamp:
                    digest = worker.file_hash(path)
                    after = path.stat()
                    if stamp != (after.st_ino, after.st_dev, after.st_size,
                                 after.st_mtime_ns, after.st_ctime_ns):
                        raise ValueError(f'compiler input changed during hashing: {path}')
                    self.hashes[path] = (stamp, digest)
                result[str(path)] = self.hashes[path][1]
        return result


def compile_jobs(commands, jobs, server, server_jobs, remote_clang, work):
    if not commands:
        return
    jobs = min(jobs, max(1, len(os.sched_getaffinity(0)) * 3 // 4))
    cache = work.parent / 'clang-object-cache'
    clang, compiler = worker.identity(str(commands[0][0]))
    pending, stopped = queue.Queue(), threading.Event()
    for index, command in enumerate(commands):
        pending.put((index, command))
    processes, inputs = Processes(), Inputs()
    token, remotes = uuid.uuid4().hex, []
    completed = dict(desktop=0, server=0, desktop_emitted=0, server_emitted=0, reused=0)
    lock = threading.Lock()
    receipt = (work / 'clang-distribution.jsonl').open('w')
    worker.emit(receipt.buffer, dict(kind='plan', version=1, compiler=compiler,
                                   generated_jobs=len(commands), desktop_workers=jobs,
                                   server=server, requested_server_workers=server_jobs,
                                   cpu_ceiling_percent=75,
                                   helper_sha256=worker.file_hash(worker.__file__),
                                   routing='preprocess exact original -include weak/noinline header'))

    def lane(remote=None):
        node = 'server' if remote else 'desktop'
        while not stopped.is_set():
            try:
                index, arguments = pending.get_nowait()
            except queue.Empty:
                return
            at = arguments.index('-c')
            source_path, output = Path(arguments[at + 1]), Path(arguments[-1])
            flags = compile_flags(arguments[1:at])
            with tempfile.TemporaryDirectory(prefix='preprocess-', dir=work) as temporary:
                preprocessed, dependencies = Path(temporary) / 'input.i', Path(temporary) / 'input.d'
                started = time.time_ns()
                processes.run([clang, *arguments[1:at], '-Wno-unused-command-line-argument',
                               '-E', '-P', '-MD', '-MF', dependencies,
                               '-MT', 'input', source_path, '-o', preprocessed], check=True)
                if preprocessed.stat().st_size > worker.MAX_SOURCE:
                    raise ValueError('generated preprocessed source exceeds transport bound')
                source = preprocessed.read_bytes()
                proof = inputs.proof(dependencies, started)
            input_hash = worker.digest(source)
            key = worker.key_for(input_hash, flags, compiler)
            data = worker.cached(cache, key)
            reused = data is not None
            origin = 'desktop-cache'
            if data is None and remote:
                data, reused = remote.compile(key, source, flags)
                origin = 'server-cache' if reused else 'server-compile'
                worker.store(cache, key, data)
            elif data is None:
                data = worker.compile_object(cache, key, source, flags, clang, runner=processes.run)
                origin = 'desktop-compile'
            temporary = output.with_name(output.name + '.partial-' + token)
            temporary.write_bytes(data)
            temporary.replace(output)
            with lock:
                completed[node] += 1
                completed['reused'] += reused
                if not reused:
                    completed[node + '_emitted'] += 1
                worker.emit(receipt.buffer, dict(kind='object', index=index, claim_node=node, product=origin,
                            source=str(source_path), dependencies=proof, flags=flags,
                            preprocessed_sha256=input_hash, key=key, reused=reused,
                            output=str(output), object_sha256=worker.digest(data), size=len(data)))
                count = completed['desktop'] + completed['server']
                if count % 50 == 0 or count == len(commands):
                    print(f'prepared {count}/{len(commands)} generated sources '
                          f'desktop_claims={completed["desktop"]} server_claims={completed["server"]} '
                          f'desktop_emitted={completed["desktop_emitted"]} '
                          f'server_emitted={completed["server_emitted"]} '
                          f'checked_reuse={completed["reused"]}', flush=True)

    def guarded_lane(remote=None):
        try:
            lane(remote)
        except BaseException:
            stopped.set()
            processes.cancel()
            raise

    pools = []
    try:
        # Server provisioning and each verified handshake overlap real local
        # preprocessing/compilation. A ready remote lane starts immediately.
        local_pool = ThreadPoolExecutor(max_workers=jobs)
        pools.append(local_pool)
        futures = [local_pool.submit(guarded_lane) for _ in range(jobs)]
        if server:
            launch = remote_setup(server, work, token, compiler, remote_clang, server_jobs)
            remotes.append(launch(0))
            count = min(server_jobs or max(1, remotes[0].cpus * 3 // 4), len(commands),
                        max(1, remotes[0].cpus * 3 // 4))
            remote_pool = ThreadPoolExecutor(max_workers=count)
            pools.append(remote_pool)
            futures.append(remote_pool.submit(guarded_lane, remotes[0]))
            for index in range(1, count):
                if stopped.is_set():
                    break
                remotes.append(launch(index))
                futures.append(remote_pool.submit(guarded_lane, remotes[-1]))
        print(f'Clang placement: desktop={jobs} server={len(remotes)}; '
              'disjoint dynamic claims, both nodes under shared 75% CPU envelopes', flush=True)
        for future in as_completed(futures):
            future.result()
    except BaseException:
        stopped.set()
        processes.cancel()
        raise
    finally:
        failures = []
        with ThreadPoolExecutor(max_workers=max(1, len(remotes))) as cleanup:
            closing = [cleanup.submit(remote.close, cancel=stopped.is_set()) for remote in remotes]
            for future in as_completed(closing):
                try:
                    future.result()
                except Exception as error:
                    failures.append(str(error))
        for pool in pools:
            pool.shutdown(wait=True, cancel_futures=True)
        if not failures and not stopped.is_set():
            worker.emit(receipt.buffer, dict(kind='complete', **completed))
        receipt.close()
        if failures:
            raise RuntimeError('owned Clang worker cleanup failed: ' + '; '.join(failures))
