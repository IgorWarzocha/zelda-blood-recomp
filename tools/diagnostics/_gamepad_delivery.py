"""Compare gated host deadlines, real HID samples and published guest bytes."""

from bisect import bisect_right
from collections import Counter
import csv
from struct import Struct


# input/map/action.rs: the four raw HID bits used by the canonical take.
BUTTONS = {"A": 1, "B": 2, "UP": 1 << 13, "DOWN": 1 << 15}
NEUTRAL = (0, 0, 0, 0, 0)
PAYLOAD = Struct("<QQiiiiI4x")


def controls(line):
    value = [0, 0, 0, 0, 0]
    for token in line.split():
        if ":" in token:
            name, x, y = token.split(":")
            offset = {"LSTICK": 1, "RSTICK": 3}[name]
            value[offset:offset + 2] = int(x), int(y)
        else:
            value[0] |= BUTTONS[token]
    return tuple(value)


def tsv(path, *, stamp=False):
    with path.open() as lines:
        if stamp:
            yield next(lines).strip()
        yield from csv.DictReader((line for line in lines if line.endswith("\n")), delimiter="\t")


def trace_delivery(trial, replay_rows):
    hid = trial / "hid-replay.tsv"
    npad = trial / "npad-publication.tsv"
    if not hid.is_file() or not npad.is_file():
        return None
    armed = [row for row in replay_rows if row.get("event") == "control" and "state" in row]
    deadlines = [row["deadline_ns"] for row in armed]
    states = {row["state"]: (row["deadline_ns"], controls(row["line"])) for row in armed}
    if any(nxt <= prev for prev, nxt in zip(deadlines, deadlines[1:])) or len(states) != len(armed):
        raise ValueError("submitted HID deadlines or state IDs repeat or reverse")

    received, picked, first_mismatches = [], set(), []
    mismatch_count, last_sample = 0, 0
    for row in tsv(hid):
        ns, state = int(row["monotonic_ns"]), int(row["state"])
        until = bisect_right(deadlines, ns)
        expect = armed[until - 1]["state"] if until else 0
        expected = states[expect][1] if expect else NEUTRAL
        value = tuple(int(row[key]) for key in ("buttons", "lx", "ly", "rx", "ry"))
        if (ns <= last_sample or value != expected or (state and (
                state != expect or int(row["deadline_ns"]) != states.get(state, (None,))[0]))):
            mismatch_count += 1
            if len(first_mismatches) < 4:
                first_mismatches.append(dict(monotonic_ns=ns, expected=expect, actual=state,
                                             expected_controls=expected, actual_controls=value))
        last_sample = ns
        received.append(value)
        if state:
            picked.add(state)

    publication = tsv(npad, stamp=True)
    header = next(publication)
    if not header.startswith(("# zelda-npad-publication-v1 counter_hz=",
                              "# zelda-npad-publication-v2 counter_hz=")):
        raise ValueError("unsupported Npad publication receipt")
    counter_hz = int(header.split("=")[1])
    styles, statuses = Counter(), Counter()
    payloads, counters = [], []
    ordinal, sampling, active_style_ok = 0, 0, True
    publisher_order_ok = True
    for row in publication:
        seq, status = int(row["ordinal"]), row["status"]
        publisher_order_ok &= seq == ordinal + 1
        ordinal = seq
        statuses[status] += 1
        if row["guest_counter"] != "-":
            counters.append(int(row["guest_counter"]))
        if row["returned"] != "1" or status != "ok":
            continue
        number, bits, lx, ly, rx, ry, attr = PAYLOAD.unpack(bytes.fromhex(row["payload"]))
        publisher_order_ok &= number == sampling + 1
        sampling = number
        if attr & 1:
            style = row["operation"], row["selected_id"], row["requested"], row["returned"]
            styles["/".join(style)] += 1
            active_style_ok &= (style[:2] in (("FullKey", "0"), ("Handheld", "32"))
                                and int(style[2]) > 0)
            payloads.append((bits, lx, ly, rx, ry))
    compared = min(len(received), len(payloads))
    differences = sum(a != b for a, b in zip(received, payloads))
    reached = {state for state, (deadline, _) in states.items() if deadline <= last_sample}
    counter_ok = (len(counters) == ordinal and ordinal > 1 and counters[-1] > counters[0]
                  and all(a <= b for a, b in zip(counters, counters[1:])))
    return dict(
        sampler_polls=len(received), published_active=len(payloads),
        compared_prefix=compared, sampled_vs_published_differences=differences,
        published_unpaired_tail=len(payloads) - compared,
        published_style_id_requested_returned=dict(styles), publication_status=dict(statuses),
        publication_ordinals_and_sampling_ordered=publisher_order_ok,
        published_counter_advancing=counter_ok, published_counter_hz=counter_hz,
        active_style_ok=active_style_ok,
        submitted=len(states), sampled_states=len(picked),
        deadlines_before_last_poll=len(reached), expired_without_sample=len(reached - picked),
        after_last_poll=len(states.keys() - reached),
        deadline_mismatches=mismatch_count, first_mismatches=first_mismatches,
        verified_sampled_prefix=bool(compared and not differences and len(received) <= len(payloads)
                                    and publisher_order_ok and counter_ok and active_style_ok and not mismatch_count),
        meaning="Unobserved deadlines are not replayed late. Present frames and the publication counter "
                "describe this trial, not source guest input ticks.",
    )
