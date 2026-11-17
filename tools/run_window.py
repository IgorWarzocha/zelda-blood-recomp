"""Read-only identity and compositor state for the runner's exact game surface."""
import json
import subprocess
import time


def timestamp():
    before = time.monotonic_ns()
    wall = time.time_ns()
    after = time.monotonic_ns()
    # Strings retain nanosecond precision in JSON readers with IEEE754 numbers.
    return dict(wall_ns=str(wall),
                monotonic_ns_bounds=[str(before), str(after)])


def _query(name):
    evidence = dict(command=["hyprctl", "-j", name], started=timestamp(),
                    status="unknown")
    value = None
    try:
        result = subprocess.run(evidence["command"], capture_output=True,
                                text=True, timeout=0.5)
        evidence["exit_code"] = result.returncode
        if result.returncode:
            evidence["failure"] = "command-failed"
            evidence["stderr"] = result.stderr.strip()[:500]
        else:
            value = json.loads(result.stdout)
            evidence["status"] = "ok"
    except subprocess.TimeoutExpired:
        evidence["failure"] = "query-timeout"
    except (OSError, ValueError) as error:
        evidence["failure"] = type(error).__name__
    evidence["finished"] = timestamp()
    return value, evidence


def owned_window(pid):
    clients, source = _query("clients")
    if not isinstance(clients, list):
        source.update(status="unknown", selection="client-list-unavailable")
        return None, source
    matches = [w for w in clients if isinstance(w, dict)
               and w.get("class") == "zelda-rust-recomp"
               and w.get("pid") == pid and w.get("mapped")]
    source["matching_mapped_windows"] = len(matches)
    if len(matches) != 1:
        source.update(status="unknown", selection="owned-window-not-unique")
        return None, source
    return matches[0], source


def _boolean(value):
    return value if isinstance(value, bool) else None


def _workspace_id(value):
    if not isinstance(value, dict):
        return None
    identity = value.get("id")
    return identity if type(identity) is int else None


def observe(owned, owned_source):
    """Sequential owner queries, not an atomic visibility or scanout verdict."""
    monitors, monitor_source = _query("monitors")
    selected = [m for m in monitors if isinstance(m, dict)
                and m.get("id") == owned.get("monitor")] if isinstance(monitors, list) else []
    monitor = None
    workspace_active = None
    if len(selected) == 1:
        raw = selected[0]
        active = _workspace_id(raw.get("activeWorkspace"))
        special = _workspace_id(raw.get("specialWorkspace"))
        workspace = _workspace_id(owned.get("workspace"))
        monitor = dict(id=raw.get("id"), active_workspace_id=active,
                       special_workspace_id=special,
                       dpms_enabled=_boolean(raw.get("dpmsStatus")),
                       disabled=_boolean(raw.get("disabled")))
        if active is not None and workspace is not None:
            if workspace == active:
                workspace_active = True
            elif special is not None:
                workspace_active = special != 0 and workspace == special
    else:
        monitor_source.update(status="unknown", selection="owning-monitor-not-unique")

    active, active_source = _query("activewindow")
    matches_owned = None
    if active == {}:
        matches_owned = False
        active_source["selection"] = "no-active-window"
    elif (isinstance(active, dict) and isinstance(active.get("address"), str)
          and type(active.get("pid")) is int):
        matches_owned = (active["address"] == owned.get("address")
                         and active["pid"] == owned.get("pid"))
    else:
        active_source.update(status="unknown", selection="active-window-unavailable")

    return dict(schema="owned-wayland-window-state-v1",
                window_query=owned_source, owning_monitor_query=monitor_source,
                owning_monitor=monitor, owned_workspace_active=workspace_active,
                active_window_query=active_source,
                active_window_matches_owned_address_pid=matches_owned,
                boundary="Read-only non-atomic compositor observations. Missing or failed queries are unknown. Mapped/visible client flags, active workspace and foreground matching do not prove absence of occlusion, frame-callback progress or scanout. Unrelated app identities are not retained.")
