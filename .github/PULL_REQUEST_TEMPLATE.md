## Summary

<!-- What changed and why. -->

## Performance report

Runtime, renderer, shader, and guest-compiler PRs must include an updated [PERF-REPORT.md](PERF-REPORT.md) committed on the branch:

```sh
zelda bench --static && zelda report
```

- [ ] Updated `PERF-REPORT.md` committed from a clean unprobed `zelda bench --static` run
- [ ] Docs-only or non-runtime change (no `PERF-REPORT.md` update required)

## Verification

- [ ] Inspected `window-*.webp` screenshots for visual regressions (if runtime/renderer/shader/guest changed)
- [ ] `~/.blood/bin/blood check --all-errors` and relevant `~/.blood/bin/blood test <pkg>` pass
- [ ] No `private-game/`, `build/`, raw `perf.data`, or shader hashes included
