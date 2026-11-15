"""Versioned offline inventory and terminal accounting boundaries."""
from server_preparation_transport import HEX
from server_preparation_broker import CHUNK_SIZE


def header(event, request, inventory=None, resume=None):
    keys = ("version", "compiler", "work", "sources", "recipes", "graphics", "optimize", "policy", "chunk_size")
    version = event.get("version")
    if version not in (3, 4) or event.get("compiler") != request["compiler"]:
        raise ValueError("producer version/compiler mismatch")
    if version == 4:
        keys += ("candidates",)
    if type(event.get("optimize")) is not int or event["optimize"] != int(request["optimize"]):
        raise ValueError("producer optimization mode differs from execution request")
    if event.get("policy") != "chunks" or type(event.get("chunk_size")) is not int or event["chunk_size"] != CHUNK_SIZE:
        raise ValueError("producer chunk policy differs from execution request")
    if not isinstance(event.get("work"), str) or not HEX.fullmatch(event["work"]):
        raise ValueError("invalid producer work identity")
    for key in ("sources", "recipes", "graphics", *(("candidates",) if version == 4 else ())):
        if type(event.get(key)) is not int or event[key] < 0:
            raise ValueError("invalid producer inventory count")
    if inventory and any(event.get(key) != inventory.get(key) for key in keys):
        raise ValueError("producer terminal inventory changed")
    if resume is not None:
        resume.check_inventory(event)
    return keys


def terminal_counts(event):
    return ("candidate_artifacts", "candidate_cache_hits") if event["version"] == 4 else ()
