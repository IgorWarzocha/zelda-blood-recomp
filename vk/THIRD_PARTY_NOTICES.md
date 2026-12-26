# Scene motion preparation

`vk/src/gpu/game/scene/motion/` (`scene_prepare.comp` and `scene_motion.comp`,
plus Rust host orchestration) adapts the scene motion preparation in DKB
Recomp's Zelda bring-up checkout (`runtime/vk_scene_motion.cpp` and
`runtime/shaders/scene_{prepare,motion}.comp`, commit
`597b0f9e29ac18d91a707928076a9f0aa88eb06f`, introduced by `56d1ce6`). The
former `scene_pyramid.comp` pass has been removed, and `scene_prepare.comp` and
`scene_motion.comp` have been modified for direct visible-depth reprojection
and surface-compatibility checks. The adaptation is distributed under
GPL-3.0-or-later, consistent with the reference project's combined licence and
this crate.

Both GLSL sources are compiled locally by this crate's build recipe.
No reference runtime tools, generated SPIR-V, guest shaders or captured game
content are incorporated.
