"""Bounded readers for captured run evidence; no live GPU or process operations."""
import json


def read_json(path):
    return json.loads(path.read_text()) if path.exists() else {}


def captures(out):
    return sorted(out.glob("window-*.json"), key=lambda p: int(p.stem.split("-")[-1]))
