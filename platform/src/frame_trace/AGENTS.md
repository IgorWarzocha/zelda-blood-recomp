# Causal frame capture

- Whole overview keeps the existing duration, queue/frame event filter and
  two-million-record limit. Its default starts at the first fault-checked guest
  present. ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER is an explicit absent-or-1 opt-in
  requiring a valid 1..120-second whole duration and a nonempty trigger path.
  Invalid configuration logs failure and disables tracing.
- Manual whole capture starts only inside guest_presented after the marker is
  observed, never from a timer, arbitrary event, host redraw or trigger watcher.
  Its duration starts at that actual activation. Preserve the existing GPU-result
  draining interval and missing-preexisting-job warning; late capture cannot
  reconstruct earlier enqueue or producer edges.
- Armed, header and capture-start metadata record the selected start policy.
  These are private diagnostic records, not guest or displayed-frame completion
  counters, GPU busy time, correctness or gameplay acceptance.
