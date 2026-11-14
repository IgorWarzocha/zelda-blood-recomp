# Scene motion preparation

`src/gpu/game/scene/motion.rs` and `motion/` adapt the scene motion preparation
in DKB Recomp's Zelda bring-up checkout, `runtime/vk_scene_motion.cpp` and
`runtime/shaders/scene_{prepare,pyramid,motion}.comp`. The reference checkout
reports commit `597b0f9e29ac18d91a707928076a9f0aa88eb06f`; these tracked files
are unchanged from that commit (introduced by `56d1ce6`). Their original shader
headers are retained. The adaptation is distributed under GPL-3.0-or-later,
consistent with the reference project's combined licence and this crate.

The three GLSL sources are compiled locally by this crate's build recipe.
No reference runtime tools, generated SPIR-V, guest shaders or captured game
content are incorporated.
