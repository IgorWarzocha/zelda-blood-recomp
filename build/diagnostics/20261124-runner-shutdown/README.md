# Retained-host shutdown qualification

The candidate runner stopped the exact original game before stopping its display
owners. The real child and compositor both returned zero in
`20261124T035624.207087Z-performance`. The only shutdown signal was TERM through
the retained host pidfd; cleanup finished 3.104 seconds later without escalation.
The owned run slice was inactive, dead and empty afterward.

## Original evidence and failure boundary

The unchanged `033736.057122` 80-second after-present run reported `ended/0`,
but had no `display-child-exit.txt`. The exact host eventually exited, while
its actual child wait status remained unknown. The observer recorded the host,
Python wait owner, reaper and compositor in the same process group and session.
The host caught TERM; the Python wait owner did not. During group shutdown, the
host outlived that owner and was reparented to the reaper.

This qualifies simultaneous teardown of the display/wait owners, rather than a
process-group mismatch. The earlier `032007.687842` run required SIGKILL and
remains failed shutdown evidence. Neither observation establishes a queue deadlock.

The earlier accepted `021716.569397` capture also has no child exit receipt.
Its visual, producer, binding and completion observations remain positive, but its
reported runner success does not independently establish a clean host exit.

## Candidate and scope

The original runner revision was `58c43453`; the reviewed candidate was
`d07e6c4f`. Both used the same frozen host, native library, observer, private
display, profile, ordinary guest RX, 80-second displayed budget and three input
pulses. Exact hashes and bounded observations are in [qualification.json](qualification.json).
Raw process identities, ancestry, masks, observer records and images remain private.

The candidate admits one host by exact argv, executable, incarnation and owned
ancestry, then retains its pidfd. First admission ends when the original launcher
is reaped; an admitted host is never replaced. TERM goes to that host while its
wait owner and compositor remain alive. Cleanup retains both real wait results.
Missing or malformed child receipts and any shutdown KILL remain failures,
including when debugger stacks were captured.

Root inspected the retained `window-96.png` and recognised Kokiri Forest with
Link, NPC/Talk, terrain, foliage and the active HUD. Existing white fairy shapes
remain. The private visual receipt keeps its image hash. This is positive
acceptance of the combined host, with no new visual-correctness or FPS claim.

Python syntax parsing and `git diff --check` passed; every changed Python module
is below 500 lines. The GDB helper extraction and failure precedence were reviewed,
without a separate GDB game run. One clean bounded shutdown does not establish
universal exit reliability.
