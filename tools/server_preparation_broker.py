"""Single-threaded, exact-once ownership of fixed native preparation chunks."""
from server_preparation_transport import atomic_text, publish_header


CHUNK_SIZE = 5000


class Broker:
    def __init__(self, directory, inventory):
        self.directory = directory
        self.compiler = inventory["compiler"]
        self.work = inventory["work"]
        self.total = inventory["sources"] + inventory["recipes"] + inventory.get("graphics", 0) + inventory.get("candidates", 0)
        self.claims = []
        self.sequence = dict(desktop=0, server=0)
        self.active = dict(desktop=None, server=None)
        self.exhausted = dict(desktop=False, server=False)
        self.published = {}
        self.last_local = None
        atomic_text(directory / "claims.tsv", "")

    def claimed_jobs(self, owner):
        return sum(end - start for _, start, end, node in self.claims if node == owner)

    def _advance(self, owner, sequence, completed):
        if type(sequence) is not int or sequence != self.sequence[owner] or self.exhausted[owner]:
            raise ValueError(f"invalid {owner} chunk claim sequence")
        if completed is not None and (type(completed) is not int or completed < 0):
            raise ValueError(f"invalid {owner} completed chunk")
        previous = self.active[owner]
        if completed != previous:
            raise ValueError(f"{owner} did not complete its exact previous chunk")
        if previous is not None:
            _, start, end, _ = self.claims[previous]
            if self.published.get(previous, 0) != end - start:
                raise ValueError(f"{owner} requested another chunk before publishing every prior outcome")
        self.active[owner] = None
        self.sequence[owner] += 1
        chunk = len(self.claims)
        start = chunk * CHUNK_SIZE
        if start >= self.total:
            self.exhausted[owner] = True
            return None, 0, 0
        end = min(start + CHUNK_SIZE, self.total)
        self.claims.append((chunk, start, end, owner))
        # Publish the whole short ledger atomically before either node receives
        # its claim. Ownership is never reassigned while a chunk is in flight.
        atomic_text(self.directory / "claims.tsv", "".join(
            f"{index}\t{begin}\t{limit}\t{node}\n" for index, begin, limit, node in self.claims))
        self.active[owner] = chunk
        return chunk, start, end

    def server_next(self, event):
        if set(event) != {"kind", "sequence", "completed_chunk"} or event["kind"] != "claim-next":
            raise ValueError("invalid server chunk request")
        chunk, start, end = self._advance("server", event["sequence"], event["completed_chunk"])
        return f"{event['sequence']}\t{self.work}\t{chunk if chunk is not None else '-'}\t{start}\t{end}\n"

    def service_local(self):
        path = self.directory / "localclaim-request.tsv"
        if not path.exists():
            return False
        if path.stat().st_size > 4096:
            raise ValueError("oversize desktop chunk request")
        text = path.read_text()
        if text == self.last_local:
            return False
        fields = {}
        for line in text.splitlines():
            key, value = line.split("\t", 1)
            if key in fields or not value:
                raise ValueError("invalid desktop chunk request field")
            fields[key] = value
        expected = dict(version="1", compiler=self.compiler, work=self.work,
                        total=str(self.total), chunk_size=str(CHUNK_SIZE))
        if set(fields) != set(expected) | {"sequence", "completed_chunk"}:
            raise ValueError("invalid desktop chunk request schema")
        if any(fields[key] != value for key, value in expected.items()):
            raise ValueError("desktop chunk request identity differs from inventory")
        sequence = int(fields["sequence"])
        completed = None if fields["completed_chunk"] == "-" else int(fields["completed_chunk"])
        chunk, start, end = self._advance("desktop", sequence, completed)
        response = dict(expected, sequence=sequence, chunk=chunk if chunk is not None else "-", start=start, end=end)
        publish_header(self.directory / "localclaim-response.tsv", response, response.keys())
        self.last_local = text
        return True

    def check_server_job(self, index):
        self.check_job("server", index)

    def check_job(self, node, index):
        chunk = self.active[node]
        if chunk is None:
            raise ValueError("server outcome without a current chunk")
        _, start, end, owner = self.claims[chunk]
        if owner != node or not start <= index < end:
            raise ValueError(f"{node} outcome lies outside its current claimed chunk")

    def published_server_job(self, index):
        self.published_job("server", index)

    def published_job(self, node, index):
        self.check_job(node, index)
        chunk = self.active[node]
        self.published[chunk] = self.published.get(chunk, 0) + 1

    def finish_server(self, events):
        self.finish_node("server", events)

    def finish_node(self, node, events):
        if not self.exhausted[node] or self.active[node] is not None:
            raise ValueError(f"{node} completed without its final no-work claim")
        if events != self.claimed_jobs(node):
            raise ValueError(f"{node} completion does not cover its exact claimed jobs")
