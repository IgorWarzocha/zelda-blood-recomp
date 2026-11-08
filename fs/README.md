# fs

Host files, the read-only RomFS, and the journaled application save.

Mount save, temporary, and cache storage under a profile directory. Read a RomFS index and image supplied by the caller. Commit saves by copying the working tree to `save-tx/new`, then renaming that directory to `save-tx/ready-<n>`. That rename is the commit point. The previous `save/<uid>` is moved aside and the ready directory takes its place. The newest three committed saves stay in `save-backup`.

Commit runs on the calling thread and returns the guest result. Opening storage again finishes a ready commit, drops an unfinished `save-tx/new` when a committed save is still present, and deletes a working copy no commit took.

Resolution heap growth for the product HeapDef stays with the resolution crate.
