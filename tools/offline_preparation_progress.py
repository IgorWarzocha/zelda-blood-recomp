"""Read actual offline receipts for the desktop loading screen, including old jobs."""
from collections import Counter
import json
from pathlib import Path

from server_preparation_transport import atomic_text


MEANINGS = {
    "waiting": "Waiting to start shader preparation",
    "connecting": "Connecting to shader server",
    "producer-check": "Checking shader tools on server",
    "desktop-producer-check": "Checking shader tools on desktop",
    "desktop-discovery": "Discovering shader archives on desktop",
    "building": "Building shader tools on server",
    "mirroring": "Transferring game inputs to server",
    "verifying-local": "Verifying game inputs on desktop",
    "verifying-remote": "Verifying game inputs on server",
    "transferring": "Transferring changed game inputs to server",
    "discovering": "Discovering shader archives on server",
    "known-requests": "Preparing retained shader requests on server",
    "preparing": "Preparing shaders",
    "offline-coverage": "Recording shader coverage on desktop",
    "offline-finished": "Offline shader work finished",
    "cancelling": "Cancelling shader preparation",
    "cancelled": "Shader preparation cancelled",
    "failed": "Shader preparation failed. See the log for details.",
    "incomplete": "Preparation finished with unresolved shaders. See the log for details.",
    "done": "Shader preparation complete",
}


def phase_meaning(phase):
    return MEANINGS.get(phase, phase)


def fields(path):
    if not path.exists():
        return {}
    return dict(line.split("\t", 1) for line in path.read_text().splitlines() if "\t" in line)


class Progress:
    def __init__(self, run):
        self.run = Path(run)
        self.backend = self.run / "shader-server"
        self.offset = 0
        self.pending = b""
        self.counts = Counter()

    def receipts(self):
        path = self.backend / "ready.tsv"
        if not path.exists():
            return False
        if path.stat().st_size < self.offset:
            raise ValueError("offline receipt ledger shrank while being observed")
        with path.open("rb") as stream:
            stream.seek(self.offset)
            chunk = stream.read()
            self.offset += len(chunk)
        lines = (self.pending + chunk).split(b"\n")
        self.pending = lines.pop()
        for line in lines:
            columns = line.decode().split("\t")
            if (len(columns) != 6 or int(columns[0]) != sum(self.counts.values())
                    or columns[3] not in ("compute", "graphics", "candidate", "typed", "unavailable")):
                raise ValueError("invalid offline receipt ledger")
            self.counts[columns[3]] += 1
        return True

    def update(self, *, legacy_released=False):
        raw = fields(self.backend / "progress.tsv")
        inventory = fields(self.backend / "inventory-ready")
        phase = raw.get("phase", "waiting")
        result = None
        path = self.run / "result.json"
        if path.exists():
            try:
                result = json.loads(path.read_text())
            except json.JSONDecodeError:
                pass  # An older controller publishes this file without rename.
        snapshot = dict(version=1, phase=phase, placement=raw.get("placement", "server-offline-only"),
                        desktop_pso_phase="not-started", unit="jobs")
        for key in ("claimed_jobs", "declared_programs", "declared_stages", "unresolved_declarations", "live_nodes",
                    "desktop_claimed_jobs", "desktop_completed_jobs", "desktop_pending_jobs",
                    "server_claimed_jobs", "server_completed_jobs", "server_pending_jobs"):
            if key in raw:
                snapshot[key] = int(raw[key])
        for key in ("desktop_phase", "server_phase"):
            if key in raw:
                snapshot[key] = raw[key]
        if inventory:
            snapshot.update(sources_total=int(inventory["sources"]),
                            recipes_total=int(inventory["recipes"]),
                            graphics_total=int(inventory.get("graphics", 0)),
                            candidates_total=int(inventory.get("candidates", 0)))
            snapshot["total"] = sum(snapshot[key] for key in ("sources_total", "recipes_total", "graphics_total", "candidates_total"))
            if self.receipts():
                snapshot["completed"] = sum(self.counts.values())
                snapshot.update({key + "_completed": self.counts[key]
                                 for key in ("compute", "graphics", "candidate", "typed", "unavailable")})
            elif "completed_jobs" in raw:
                snapshot["completed"] = int(raw["completed_jobs"])
                for key in ("compute", "graphics", "unavailable"):
                    if key + "_completed" in raw:
                        snapshot[key + "_completed"] = int(raw[key + "_completed"])
            if phase in ("waiting", "discovering", "known-requests"):
                phase = "preparing"
        elif raw.get("policy") == "selected-batches" and "total_jobs" in raw:
            snapshot["total"] = int(raw["total_jobs"])
            snapshot["completed"] = int(raw["completed_jobs"])
            for key in ("compute", "graphics", "candidate", "typed", "unavailable"):
                snapshot[key + "_completed"] = int(raw.get(key + "_completed", "0"))
        if phase in ("verifying-local", "verifying-remote", "transferring"):
            for key in ("files_done", "files_total", "bytes_done", "bytes_total", "hashed_bytes"):
                if key in raw:
                    snapshot[key] = int(raw[key])
            if ("bytes_done" in snapshot and "bytes_total" in snapshot
                    and raw.get("bytes_total_known") not in ("False", "false", "0")):
                snapshot.update(completed=snapshot["bytes_done"], total=snapshot["bytes_total"], unit="bytes")
            elif "files_done" in snapshot and "files_total" in snapshot:
                snapshot.update(completed=snapshot["files_done"], total=snapshot["files_total"], unit="files")
        if (self.backend / "cancelled").exists() and result is None:
            phase = "cancelling"
        released = bool(result and result.get("lease_released")) or legacy_released
        if result is not None:
            status = result.get("status", "cancelled" if (self.backend / "cancelled").exists() else "failed")
            phase = {"whole-title-ready": "done", "selection-ready": "done", "archive-sources-ready": "done",
                     "archive-preparation-ready": "done",
                     "coverage-incomplete": "incomplete"}.get(status, status)
            snapshot["status"] = status
            if result.get("error"):
                snapshot["last_error"] = result["error"]
        failure = self.backend / "failed.txt"
        if failure.exists():
            snapshot["last_error"] = failure.read_text()[:8192]
        detail = phase_meaning(phase)
        if phase == "preparing" and "live_nodes" in snapshot:
            detail = "; ".join(node.capitalize() + ": " + snapshot.get(node + "_phase", "starting")
                               for node in ("desktop", "server")
                               if node == "desktop" or snapshot["placement"] != "desktop-only")
            if snapshot.get("completed") == snapshot.get("total") and snapshot.get("total", 0) > 0:
                detail = "Verifying preparation results on desktop"
        snapshot.update(phase=phase, detail=detail, meaning=detail,
                        lease_released="true" if released else "false")
        if legacy_released:
            snapshot["lease_release_evidence"] = "legacy-controller-cleanup-returned; owned SSH processes exited"
        atomic_text(self.run / "ui-progress.tsv", "".join(
            f"{key}\t{str(value).replace(chr(9), ' ').replace(chr(10), ' ')}\n"
            for key, value in snapshot.items()))
        return result
