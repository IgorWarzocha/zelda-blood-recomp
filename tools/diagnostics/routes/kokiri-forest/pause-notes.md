# Forest route: what the pauses mean

These are examples, not boundaries on the bugs or an exhaustive list of affected assets.

- **1–2: Options.** Horizontal and vertical camera setting captions show damaged text.
- **3–4: intermittent white surfaces.** The bright silhouette can turn back into the correctly textured object between frames. Igor also sees this on stationary grass and airborne bits around the scene; contact with Link is not required. Bushes and tufts can also disappear with the camera angle. Distinguish a surviving silhouette with bad shading from missing geometry.
- **4: intermittent dark or missing ground.** The ladder area is one example of a widespread ground-texture problem: changing the camera angle can make a surface look normal, disappear, or remain visible but very dark. This is not a report that the area is permanently unlit, or that every dark pixel is numerically zero.
- **5–6: doorway.** Compare plank coverage between these two views; the stills do not identify the failing stage.
- **7: dialogue box.** This is not a screenshot of an overhead bubble. Igor separately observes that some short-lived overhead bubbles have garbled glyphs while others are readable. A five-second pause can miss the entire bubble.

Movement-dependent invalidation is a hypothesis, not a diagnosis. Compare consecutive good/bad appearances of the same surface and the state actually consumed for each. No exclusions keyed to a location, NPC, material, or shader ID in a production fix.
