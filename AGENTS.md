Keep crate-local pull requests to one crate. Workspace-wide migrations and test
removals land together. Do not push `main` yourself.

No god files. One concern per file. Keep each Rust file well under a few hundred lines.

Establish cross-crate contracts against the working reference before extending
startup from one failing address. Do not substitute successful service replies
or demo rendering for missing game behaviour.

Do not add tests, synthetic probes or test scaffolding unless Igor explicitly
asks. Use real-game execution for acceptance. Builds and retained checks do not
establish that the game works.

Do not launch sub-agents on a Fast model. Pass the parent model with Fast off, or inherit. Do not request grok-4.7-high-fast or any fast variant.
