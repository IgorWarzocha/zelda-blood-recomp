Read `SOURCE-MAP.md` before you change this port. Do not edit `/home/igorw/Work/zelda-pc`.

Do not use the shared checkout at `/home/igorw/Work/zelda-rust`. Use your own worktree under `/tmp`, branched from `main`.

Keep each pull request to one crate. Do not push `main` yourself.

No god files. One concern per file. Keep each Rust file well under a few hundred lines.

Do not run `cargo` on `igor-server`, and do not leave `target/` there. Checks run on Origin.
