# Kokiri predicate publication

Window 180 matches the Talk trail and restored foliage in 010928 window 182.
Same Quality profile and guest 9c487c20, verified shader compiler b5ff6092.
Host 27f55fac, executable 2a7c175b6b8db168d65e929d7f08c688400f058688245669dabee20b268a6dab.
Exit zero; neither trace dropped records.

Predicate issue cuts fell from 910/14 displayed intervals to 108/12 (65
to 9 per interval). Direct raw page publications fell from 422 to 347 per
interval; staged readbacks from 14.8 to 13.5. This removed real work, but
displayed throughput fell from 1.231 to 1.021 FPS (12 intervals in 11.749 s).
The run does not isolate the cause or establish a speedup. It did not measure
how often qualified operands reread the same uncached GPU bytes. 215e9c69
retains only immutable GPU samples across independent predicates in one
locked queue prefix; it was not in this capture.
