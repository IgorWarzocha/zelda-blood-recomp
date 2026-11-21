- Accumulate operation counts in their existing owners and publish bounded
  aggregates at established reporting points. Preserve the original event
  identity and counter endpoints; instrumentation must not add a global hot-path
  lock, per-command clock read or full resource scan.
- Bound whole-run capture by duration and record count. Select events for the
  dependency being measured; do not enable per-command tracing just to time
  displayed frames. Reject invalid trigger settings instead of silently
  switching to the default first fault-checked guest present.
- Manual whole capture starts only inside guest_presented after the marker is
  observed, never from a timer, arbitrary event, host redraw or trigger watcher.
  Its duration starts at that actual activation. Preserve the existing GPU-result
  draining interval and missing-preexisting-job warning; late capture cannot
  reconstruct earlier enqueue or producer edges.
- Armed, header and capture-start metadata record the selected start policy.
  These are private diagnostic records, not guest or displayed-frame completion
  counters, GPU busy time, correctness or gameplay acceptance.
