"""Resume a frozen request by revalidating its ordinary durable products."""
from collections import Counter
import json
from pathlib import Path
import re

from server_preparation_transport import parse_request
from server_producer import equivalence


def fields(path):
    return dict(line.split("\t", 1) for line in path.read_text().splitlines())


class Resume:
    def __init__(self, run):
        self.run = Path(run).resolve()
        self.backend = self.run / "shader-server"
        self.request_path = self.run / "request.tsv"
        self.request, _ = parse_request(self.request_path, None)
        self.inventory = fields(self.backend / "inventory-ready")
        self.revision = (self.backend / "source-revision").read_text().strip()
        build = fields(self.backend / "build.tsv")
        if (not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", self.revision) or
                build.get("revision") != self.revision or build.get("status") != "verified" or
                build.get("compiler") != self.request["compiler"] or
                self.inventory.get("compiler") != self.request["compiler"]):
            raise ValueError("resume needs an exact verified producer revision and matching request/inventory")
        self.requested_revision = self.revision
        version = build.get("version", "1")
        if version == "2":
            binary = build.get("binary_revision", "")
            if (build.get("requested_revision") != self.requested_revision or
                    not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", binary)):
                raise ValueError("resume producer receipt lacks exact requested/binary revisions")
            if binary != self.requested_revision:
                if (build.get("mode") != "reused-equivalent" or
                        build.get("equivalence_policy") != "controller-docs-v1"):
                    raise ValueError("resume source-equivalent producer lacks a supported proof")
                proof = equivalence(Path(__file__).resolve().parents[1], binary, self.requested_revision)
                if proof is None or any(build.get(key) != value for key, value in proof.items()):
                    raise ValueError("resume producer equivalence differs from committed source proof")
            # Freeze the real cached binary, not a nonexistent requested-revision
            # alias. Explicit --producer-revision remains exact at configuration.
            self.revision = binary
        elif version != "1":
            raise ValueError("unsupported resume producer receipt version")
        for key in ("version", "sources", "recipes", "graphics", "optimize", "chunk_size"):
            self.inventory[key] = int(self.inventory[key])
        if "candidates" in self.inventory:
            self.inventory["candidates"] = int(self.inventory["candidates"])
        self.jobs = {}
        # A transport interruption may leave an incomplete final JSON line.
        with (self.backend / "producer.jsonl").open("rb") as stream:
            for line in stream:
                if not line.endswith(b"\n"):
                    break
                event = json.loads(line)
                if event.get("kind") == "job":
                    index = event["index"]
                    if index in self.jobs:
                        raise ValueError("duplicate prior preparation outcome")
                    self.jobs[index] = event
        published = set()
        with (self.backend / "ready.tsv").open("rb") as stream:
            for line in stream:
                if not line.endswith(b"\n"):
                    break
                columns = line.decode().rstrip("\n").split("\t")
                if len(columns) != 6 or int(columns[0]) != len(published):
                    raise ValueError("invalid prior publication ledger")
                index = int(columns[1])
                if index in published or index not in self.jobs:
                    raise ValueError("prior ledger has no unique producer outcome")
                published.add(index)
        self.jobs = {index: self.jobs[index] for index in published}
        self.revalidated = Counter()
        self.additional_eligibility = set()

    def check_inventory(self, event):
        if any(event.get(key) != value for key, value in self.inventory.items()):
            raise ValueError("resume inventory/work differs from the frozen interrupted run")

    def checked(self, event):
        prior = self.jobs.get(event["index"])
        if prior is None:
            return
        keys = ("source", "outcome", "fingerprint", "detail")
        if any(prior.get(key) != event.get(key) for key in keys):
            raise ValueError("revalidated outcome differs from its prior frozen work index")
        products = lambda record: {item["path"]: item["sha256"] for item in record["files"]}
        previous, current = products(prior), products(event)
        changed = [path for path, digest in previous.items() if current.get(path) != digest]
        additions = current.keys() - previous.keys()
        # Earlier graphics products can predate their source's later archive
        # classification. prepared_eligibility_files validates that receipt's
        # source/key/program; publish_files has checked its actual producer SHA.
        # Every prior file, including every artifact, must remain byte-identical.
        unexpected = [path for path in additions if not path.startswith("native-eligibility/")]
        if changed or unexpected:
            raise ValueError(f"revalidated prior files changed or unexpected products added: {changed + unexpected}")
        self.additional_eligibility.update(additions)
        self.revalidated[event["outcome"]] += 1

    def report(self):
        return dict(resumed_from=str(self.run), resumed_work=self.inventory["work"],
                    resumed_requested_revision=self.requested_revision,
                    resumed_binary_revision=self.revision,
                    prior_published_jobs=len(self.jobs),
                    revalidated_prior_jobs=sum(self.revalidated.values()),
                    revalidated_prior_outcomes=dict(self.revalidated),
                    additional_checked_eligibility_receipts=len(self.additional_eligibility),
                    resume_policy="ordinary checked artifact/eligibility reuse; fresh receipt ledger")


def configure(args):
    if args.resume_run is None:
        return None
    resume = Resume(args.resume_run)
    if args.graphics_subgroups is not None or args.sampled_capacity_limit is not None:
        raise ValueError("resume preserves the frozen request's exact device facts")
    if args.request_tsv is not None and args.request_tsv.resolve() != resume.request_path:
        raise ValueError("resume request must be the interrupted run's frozen request")
    if args.expected_compiler_id not in (None, resume.request["compiler"]):
        raise ValueError("resume compiler differs from its frozen request")
    if args.producer_revision not in (None, resume.revision):
        raise ValueError("resume producer revision differs from the verified original")
    args.request_tsv = resume.request_path
    args.expected_compiler_id = resume.request["compiler"]
    args.producer_revision = resume.revision
    return resume
