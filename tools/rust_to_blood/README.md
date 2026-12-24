# rust_to_blood

Translates the regular Rust used in the runtime crates to Blood.

    cargo run --release --manifest-path tools/rust_to_blood/Cargo.toml -- <out-dir> <file.rs>...

Each source file becomes one `.blood` file. Functions using a construct the tool
does not fully understand are left out and listed with their Rust source in
`<out-dir>/TODO.md`. It never guesses, so every omission is a hand port.

Generated code expects a few helpers in the target package: `required`, `impossible`,
`position_of`, `last_of`, `div_ceil`, `checked_add`/`checked_mul`, `operand_words`, and
`ImageOperands`/`MemoryAccess` with a `words()` encoder. A local helper closure becomes
a function named `<function>_<closure>` that takes its captures as parameters; their
types are guessed, so expect the type checker to correct some.

The output is a starting point, not evidence: check it against the Rust original on
real data (`tools/shader_parity.py` for shaders). Names declared by several Rust
modules are prefixed with their module, because a Blood package has one namespace.

Type names, SPIR-V helpers and the always-present `self.native` are currently
specific to `ampere-spirv/src/emit`. Extend the tables in `main.rs` for other crates.
