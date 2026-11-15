"""Owned CPU producer pipe; bounded buffering never runs a second scheduler."""
import json
import queue
import subprocess
import threading


class Node:
    def __init__(self, session, name, command, inbox):
        self.name = name
        self.inventory = None
        self.done = None
        self.pending_claim = None
        self.events = 0
        self.closed = False
        self.discovery_ready = threading.Event()
        self.failure = None
        self.stopping = threading.Event()
        self.error_name = "producer.err" if name == "server" else "desktop-producer.err"
        self.errors = (session.directory / self.error_name).open("ab", buffering=0)
        self.process = session._spawn(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.errors)
        def receive():
            def deliver(value):
                while not session.stop.is_set() and not self.stopping.is_set():
                    try:
                        inbox.put((self, value), timeout=0.1)
                        return
                    except queue.Full:
                        continue
            try:
                while True:
                    line = self.process.stdout.readline(128 * 1024 * 1024 + 1)
                    if not line:
                        break
                    if len(line) > 128 * 1024 * 1024 or not line.endswith(b"\n"):
                        raise ValueError(f"{name} producer sent an oversized or truncated record")
                    event = json.loads(line)
                    if event.get("kind") in ("inventory-files", "inventory"):
                        self.discovery_ready.set()
                    deliver(event)
            except Exception as error:
                self.failure = error
                deliver(error)
            finally:
                deliver(None)
        self.reader = threading.Thread(target=receive, name=name + "-offline-receipts")
        self.reader.start()

    def reply(self, response):
        self.process.stdin.write(response.encode())
        self.process.stdin.flush()

    def close(self, session):
        self.stopping.set()
        session._reap(self.process)
        self.reader.join(timeout=5)
        if self.reader.is_alive():
            raise RuntimeError(f"{self.name} producer pipe reader did not join")
        self.process.stdout.close()
        try:
            self.process.stdin.close()
        except BrokenPipeError:
            pass
        self.errors.close()
