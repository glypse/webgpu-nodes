---
"$core": minor
"$runtime": minor
"$editor": minor
"$web": minor
---

Link any value to a Texture input: it's rendered to a canvas-sized texture first, in a pass of its own (a "pass" tag on the link tells), so nodes can read its neighbouring pixels. Group outputs of type Texture fed by a value render it, so groups can pass textures on. Links that can't be rendered (a value computed inside a repeat zone) or switch textures by a case only known per pixel are drawn red, with why. Add Gaussian Blur and Box Blur groups (Texture › Blur), built from ordinary nodes you can open and change, with a radius per axis as a fraction of the canvas' height and an edge mode. A Direction checkbox shows an Angle (in degrees) to blur along in a single pass. A Separable checkbox, unticked, blurs both axes at once, which keeps a radius varying across the image free of streaks, at a far greater cost; past a radius of 64 pixels their taps spread out, so thin details can show as faint patterns. Box Blur repeats for as many Iterations as asked, for a smoother result, without recompiling when they change.
