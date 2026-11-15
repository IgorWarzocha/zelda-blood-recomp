#!/usr/bin/env python3
"""Join existing frame-causal TSV and perf-script samples without running anything.

Expected perf export: perf script --ns --no-inline -F comm,tid,time,ip,sym,dso.
The older tid,time export also works. Pass --perf repeatedly to merge leaf and
call-chain exports by exact TID/timestamp. Inputs and outputs contain private
addresses. CPU samples are observations, not exclusive wall-time accounting.
"""
import argparse
import bisect
import collections
import json
import re
from pathlib import Path


HEADER = re.compile(r"^\s*(?:(?P<comm>\S+)\s+)?(?P<tid>\d+)\s+(?P<time>\d+\.\d+):\s*(?P<leaf>.*)$")
FRAME = re.compile(r"^\s*(?:0x)?([0-9a-fA-F]+)\s+(.*?)\s+\((.*)\)\s*$")


def number(text, key, default=None):
    match = re.search(r"\b" + re.escape(key) + r"=([0-9]+)\b", text)
    return int(match[1]) if match else default


def word(text, key):
    match = re.search(r"\b" + re.escape(key) + r"=(\S+)", text)
    return match[1] if match else None


def timestamp(text):
    sec, ns = text.split(".")
    return int(sec) * 1_000_000_000 + int((ns + "000000000")[:9])


def frame(text):
    match = FRAME.match(text)
    return dict(ip=match[1], symbol=match[2], dso=match[3]) if match else None


def perf_samples(paths):
    samples = {}
    for path in paths:
        active, chain = None, []

        def flush():
            if active is None:
                return
            key = (active["tid"], active["time_ns"])
            old = samples.get(key)
            candidate = dict(active, chain=chain.copy())
            if old is None or len(candidate["chain"]) > len(old["chain"]):
                if old and candidate["leaf"] is None:
                    candidate["leaf"] = old["leaf"]
                samples[key] = candidate
            elif old["leaf"] is None:
                old["leaf"] = candidate["leaf"]

        with path.open() as source:
            for line in source:
                match = HEADER.match(line)
                if match:
                    flush()
                    active = dict(tid=int(match["tid"]), time_ns=timestamp(match["time"]),
                                  comm=match["comm"], leaf=frame(match["leaf"]))
                    chain = []
                elif active is not None:
                    entry = frame(line)
                    if entry:
                        chain.append(entry)
            flush()
    result = sorted(samples.values(), key=lambda sample: sample["time_ns"])
    for sample in result:
        if sample["leaf"] is None and sample["chain"]:
            sample["leaf"] = sample["chain"][0]
    return result


def label(entry):
    if entry is None:
        return "[missing leaf]"
    symbol = entry["symbol"]
    if symbol in ("[unknown]", "unknown"):
        symbol += " @0x" + entry["ip"]
    return symbol[:420] + " (" + entry["dso"] + ")"


def ranked(counter, count=12):
    return [dict(symbol=name, samples=value) for name, value in counter.most_common(count)]


def summarize(samples, count=12):
    leaves, callers, tids = collections.Counter(), collections.Counter(), collections.Counter()
    for sample in samples:
        leaves[label(sample["leaf"])] += 1
        tids[sample["tid"]] += 1
        for name in {label(entry) for entry in sample["chain"]}:
            callers[name] += 1
    return dict(samples=len(samples), tids=dict(tids),
                samples_with_chain=sum(bool(sample["chain"]) for sample in samples),
                samples_with_multiple_chain_frames=sum(len(sample["chain"]) > 1 for sample in samples),
                leaves=ranked(leaves, count), inclusive_callers=ranked(callers, count))


def coverage(intervals, left, right):
    end, total = left, 0
    for lo, hi in sorted(intervals):
        lo, hi = max(left, lo), min(right, hi)
        if hi > max(end, lo):
            total += hi - max(end, lo)
            end = hi
    return total


def read_trace(path):
    events, header, footer = [], None, None
    with path.open() as source:
        for line in source:
            if line.startswith("# frame-causal-"):
                header = line.strip()
            elif line.startswith("# capture_end"):
                footer = line.strip()
            elif line.strip() and not line.startswith("#"):
                time, tid, kind, detail = line.rstrip("\n").split("\t", 3)
                events.append((int(time), int(tid), kind, detail))
    events.sort()
    spans, pending, frames, enqueues, commands, clocks, results, jobs, bindings = [], {}, [], {}, {}, {}, [], {}, {}
    outcomes = collections.Counter()
    missing = []
    for time, tid, kind, detail in events:
        if kind == "span_begin":
            pending[number(detail, "id")] = dict(start_ns=time, tid=tid, kind=word(detail, "kind"), detail=detail)
        elif kind == "span_end":
            entry = pending.pop(number(detail, "id"), None)
            if entry:
                entry.update(end_ns=time, duration_ns=time-entry["start_ns"])
                spans.append(entry)
                if entry["kind"] == "native_enqueue":
                    owner, last = number(entry["detail"], "owner"), number(entry["detail"], "token")
                    first = number(entry["detail"], "first_token", last)
                    if owner is not None and first is not None:
                        for token in range(first, last+1):
                            enqueues[owner, token] = entry
        elif kind in ("host_interval", "replay_phase"):
            begin, end = number(detail, "begin_ns"), number(detail, "end_ns")
            if begin is not None and end is not None:
                scope = word(detail, "kind") if kind == "host_interval" else "phase:" + str(word(detail, "scope")) + "/" + str(word(detail, "phase"))
                spans.append(dict(start_ns=begin, end_ns=end, duration_ns=end-begin, tid=tid, kind=scope, detail=detail))
        elif kind in ("capture_start", "guest_present_complete"):
            frames.append(dict(time_ns=number(detail, "completed_ns", time),
                               frame=number(detail, "boundary_frame" if kind == "capture_start" else "frame"),
                               displayed=word(detail, "displayed") == "true", host_frame=number(detail, "host_frame")))
        elif kind in ("job_enqueue", "present_enqueue"):
            jobs[number(detail, "ticket")] = dict(time_ns=time, tid=tid, detail=detail)
        elif kind == "job_native_binding":
            token = re.search(r"token=Some\(Submitted \{ owner: (\d+), value: (\d+) \}\)", detail)
            if token:
                bindings.setdefault((int(token[1]), int(token[2])), []).append(dict(ticket=number(detail, "ticket"), epoch=number(detail, "epoch"), detail=detail))
        elif kind == "native_accept":
            owner, generation, token = number(detail, "owner"), number(detail, "generation"), number(detail, "token")
            commands[owner, generation, number(detail, "body")] = token
            prologue = re.search(r"prologue=Some\((\d+)\)", detail)
            if prologue:
                commands[owner, generation, int(prologue[1])] = token
        elif kind == "gpu_clock":
            clocks[number(detail, "owner")] = detail
        elif kind == "gpu_result":
            results.append((time, detail))
        elif kind == "wsi_unavailable":
            outcomes[word(detail, "reason")] += 1
        elif kind == "wsi_acquired":
            outcomes["Acquired"] += 1
        elif kind == "missing_edge":
            missing.append(detail)
    gpu = []
    for observed, detail in results:
        owner = number(detail, "owner")
        clock = clocks.get(owner)
        if clock is None or "result=Ok" not in detail:
            continue
        bits, period = number(detail, "valid_bits"), float(word(detail, "period_ns"))
        reference, host = number(clock, "device_tick"), number(clock, "host_ns")
        if observed-host >= (1 << (bits-1))*period:
            missing.append("ambiguous GPU clock wrap")
            continue
        def convert(tick):
            delta = (tick-reference) & ((1 << bits)-1)
            if delta >= 1 << (bits-1):
                delta -= 1 << bits
            return host+round(delta*period)
        begin, end = convert(number(detail, "ticks_begin")), convert(number(detail, "ticks_end"))
        generation, command = number(detail, "generation"), number(detail, "command")
        token = commands.get((owner, generation, command))
        enqueue = enqueues.get((owner, token))
        gpu.append(dict(start_ns=begin, end_ns=end, owner=owner, token=token, generation=generation,
                        label=word(detail, "label"), enqueue=enqueue, bindings=bindings.get((owner, token), []),
                        max_deviation_ns=number(clock, "max_deviation_ns", 0)))
    return dict(header=header, footer=footer, spans=spans, frames=sorted(frames, key=lambda f:f["time_ns"]),
                gpu=sorted(gpu, key=lambda g:g["start_ns"]), jobs=jobs, wsi_outcomes=dict(outcomes),
                missing_edges=missing, unclosed_spans=len(pending), first_event_ns=events[0][0], last_event_ns=events[-1][0])


def analyze(trace, samples, top):
    left = max(trace["first_event_ns"], samples[0]["time_ns"])
    right = min(trace["last_event_ns"], samples[-1]["time_ns"]+1)
    samples = [sample for sample in samples if left <= sample["time_ns"] < right]
    if not samples:
        raise ValueError("No overlapping samples. Check CLOCK_MONOTONIC and exact run identity.")
    times = [sample["time_ns"] for sample in samples]
    def selected(lo, hi, tid=None):
        rows = samples[bisect.bisect_left(times,lo):bisect.bisect_left(times,hi)]
        return rows if tid is None else [sample for sample in rows if sample["tid"]==tid]
    def span_report(span):
        lo, hi = max(left,span["start_ns"]), min(right,span["end_ns"])
        owned = selected(lo,hi,span["tid"])
        result = dict(span, overlap_ns=max(0,hi-lo), cpu=summarize(owned))
        result["stack_examples"] = [dict(time_ns=sample["time_ns"], frames=sample["chain"][:24])
                                    for sample in owned if len(sample["chain"])>1][:3]
        return result
    spans = [span for span in trace["spans"] if span["start_ns"]<right and span["end_ns"]>left]
    replay_tids = {span["tid"] for span in spans if span["kind"]=="replay_job"}
    producer_tids = {job["tid"] for job in trace["jobs"].values() if left<=job["time_ns"]<right}
    by_kind = collections.defaultdict(list)
    for span in spans:
        by_kind[span["kind"]].append(span)
    kinds = []
    for kind, parts in by_kind.items():
        tids = {span["tid"] for span in parts}
        included = {(sample["tid"],sample["time_ns"]):sample for span in parts
                    for sample in selected(span["start_ns"],span["end_ns"],span["tid"])}
        kinds.append(dict(kind=kind, spans=len(parts), tids=sorted(tids),
                          wall_union_ns=coverage([(p["start_ns"],p["end_ns"]) for p in parts],left,right),
                          per_tid_union_ns={tid:coverage([(p["start_ns"],p["end_ns"]) for p in parts if p["tid"]==tid],left,right) for tid in tids},
                          cpu=summarize(list(included.values()),8)))
    frames = []
    for a,b in zip(trace["frames"],trace["frames"][1:]):
        lo,hi=a["time_ns"],b["time_ns"]
        if lo>=left and hi<=right:
            frames.append(dict(frame=b["frame"],displayed=b["displayed"],host_frame=b["host_frame"],
                               start_ns=lo,end_ns=hi,duration_ns=hi-lo))
    gaps, ends = [], {}
    for gpu in trace["gpu"]:
        owner, begin, end = gpu["owner"],gpu["start_ns"],gpu["end_ns"]
        previous=ends.get(owner)
        ends[owner]=max(ends.get(owner,end),end)
        if previous is None or begin<=previous or not left<=begin<right:
            continue
        enqueue=gpu["enqueue"]
        if enqueue is None:
            continue
        queue_time=enqueue["start_ns"]
        item=dict(gpu,previous_owner_gpu_end_ns=previous,gap_ns=begin-previous,
                  cpu_not_enqueued_lower_bound_ns=max(0,min(begin,queue_time)-previous-gpu["max_deviation_ns"]),
                  post_enqueue_gap_ns=max(0,begin-max(previous,queue_time)))
        item["jobs"]=[trace["jobs"].get(b["ticket"]) for b in gpu["bindings"]]
        gaps.append(item)
    def gap_report(gap):
        return dict(gap,cpu_across_gap=summarize(selected(gap["previous_owner_gpu_end_ns"],gap["start_ns"])))
    threads=[]
    for tid in sorted({sample["tid"] for sample in samples}):
        owned=[sample for sample in samples if sample["tid"]==tid]
        roles=(['replay'] if tid in replay_tids else [])+(['producer'] if tid in producer_tids else [])
        threads.append(dict(tid=tid,roles=roles,comm=sorted({sample["comm"] for sample in owned if sample["comm"]}),cpu=summarize(owned)))
    return dict(window_start_ns=left,window_end_ns=right,duration_ns=right-left,
                completeness={key:trace[key] for key in ("header","footer","missing_edges","unclosed_spans")},
                wsi_outcomes_whole_trace=trace["wsi_outcomes"],cpu=summarize(samples),
                threads=sorted(threads,key=lambda t:t["cpu"]["samples"],reverse=True),
                spans_by_kind=sorted(kinds,key=lambda k:k["cpu"]["samples"],reverse=True),
                longest_replay_spans=[span_report(s) for s in sorted([s for s in spans if s["kind"]=="replay_job"],key=lambda s:s["duration_ns"],reverse=True)[:top]],
                longest_other_spans=[span_report(s) for s in sorted([s for s in spans if s["kind"]!="replay_job"],key=lambda s:s["duration_ns"],reverse=True)[:top]],
                frame_counts=dict(complete_intervals=len(frames),displayed=sum(f["displayed"] for f in frames),not_displayed=sum(not f["displayed"] for f in frames),over_16_667ms=sum(f["duration_ns"]>16_666_667 for f in frames)),
                longest_frames=[dict(f,cpu=summarize(selected(f["start_ns"],f["end_ns"]))) for f in sorted(frames,key=lambda f:f["duration_ns"],reverse=True)[:top]],
                largest_native_queue_gaps=[gap_report(g) for g in sorted([g for g in gaps if g["owner"]==1],key=lambda g:g["gap_ns"],reverse=True)[:top]],
                native_gap_totals=dict(count=sum(g["owner"]==1 for g in gaps),gap_ns=sum(g["gap_ns"] for g in gaps if g["owner"]==1),cpu_not_enqueued_lower_bound_ns=sum(g["cpu_not_enqueued_lower_bound_ns"] for g in gaps if g["owner"]==1),post_enqueue_gap_ns=sum(g["post_enqueue_gap_ns"] for g in gaps if g["owner"]==1)),
                limitations=["Span wall time includes waits. Nested spans and GPU envelopes must not be added.",
                             "Perf samples describe running user CPU only and are not measured CPU nanoseconds.",
                             "Guest completion ordinal includes displayed=false. Successful host display is counted separately.",
                             "Whole mode deliberately omits fine replay phases and host_interval records.",
                             "Truncated or missing unwinds remain missing. Unknown addresses retain their DSO/IP."])


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--trace',type=Path,required=True)
    parser.add_argument('--perf',type=Path,action='append',required=True)
    parser.add_argument('--out',type=Path,required=True)
    parser.add_argument('--top',type=int,default=20)
    args=parser.parse_args()
    samples=perf_samples(args.perf)
    if not samples:
        parser.error('No perf sample headers parsed. Export tid,time,ip,sym,dso with --ns.')
    result=analyze(read_trace(args.trace),samples,args.top)
    result['inputs']=dict(trace=str(args.trace),perf=[str(path) for path in args.perf])
    args.out.write_text(json.dumps(result,indent=2)+'\n')
    print(json.dumps(dict(path=str(args.out),duration_ns=result['duration_ns'],cpu_samples=result['cpu']['samples'],
                          frame_counts=result['frame_counts'],native_gap_totals=result['native_gap_totals']),indent=2))


if __name__=='__main__':
    main()
