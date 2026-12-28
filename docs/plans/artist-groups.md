# Blend modes: checking against Photoshop

`std-blend` follows the W3C Compositing and Blending Level 1 spec for the modes it defines, and Photoshop's published behaviour for the rest (see the stdlib `AGENTS.md`). The spec side was checked against the spec text: Soft Light's D(x) and both branches, ClipColor's order, SetSat's zero-range case and the Lum weights 0.3, 0.59, 0.11. What is not checked against a primary Adobe source:

- Divide where the blend is 0: the group gives 1.
- Hard Mix's threshold at exactly 1: `base + blend >= 1` gives 1.
- Darker Color and Lighter Color compare the luminance of the whole colour.
- Soft Light uses the W3C formula; whether it matches Photoshop's current Soft Light is not verified.

Each is a few lines in `crates/stdlib/groups/color/std-blend.wgn` (frame "Separable") and in the reference formulas of `crates/stdlib/tests/it/blend.rs`; change both together.
