# Rules

Working notes for agents that have no better owner yet. Keep entries short, delete them once resolved, and move durable guidance into the owning skill or nested `AGENTS.md`.

## Pending changes

- **Pan length is time-based in practice.** `present.counter` updates at 1 Hz, so `--pan-360` holds about 2 s whatever the FPS. If the game rotates per frame, the final heading shifts with FPS. Check the `zelda look` sheet before trusting pan comparisons across large FPS changes.
