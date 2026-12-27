# Artist groups: blend modes, quadtree pixelisation, pixel sorting

Standard library groups for stylised images. Written in group text. Each ships with evaluator tests on small images, GPU fixtures and a changeset.

## Blend modes (`std-blend`)

### Status: built (`std-blend`)

- Sources: `stdlib/groups/color/std-blend.wgn`, helpers `std-blend-clip-color`, `std-blend-set-lum`, `std-blend-set-sat` (`@helper("Blend")`), `std-srgb-encode`, `std-srgb-decode` (`@helper("Color")`, odd in each channel, so HDR values round-trip), `std-premultiply` (`@helper("Color")`).
- `space`: Perceptual (the default) blends sRGB-encoded values, as Photoshop does, so results match it; Linear blends linear ones. Inputs and output stay linear.
- `model`, for Hue, Saturation, Color and Luminosity: Photoshop's (the spec's SetLum, SetSat, ClipColor) or the same components swapped in OKLch, gamut mapped.
- Alpha: the result is composited over `base` with `blend`'s alpha times `opacity`, as a layer in Photoshop.
- Inputs: Normal and Dissolve keep out-of-range colours; every other mode clamps `base.rgb` and `blend.rgb` to 0 to 1, since the formulas are defined there.
- Formulas and sources: the W3C Compositing and Blending Level 1 spec (https://www.w3.org/TR/compositing-1/) defines Normal, Multiply, Screen, Overlay, Darken, Lighten, Color Dodge, Color Burn, Hard Light, Soft Light, Difference, Exclusion, Hue, Saturation, Color, Luminosity (with Lum, Sat, SetLum, SetSat, ClipColor). Checked against the spec text: Soft Light's D(x) and both branches, ClipColor's order (the n < 0 step, then x > 1 using the input's maximum), SetSat's zero-range case, the Lum weights 0.3, 0.59, 0.11.
- Not in the W3C spec, written from Photoshop's published behaviour: Linear Dodge (Add), Linear Burn, Vivid Light, Linear Light, Pin Light, Hard Mix, Subtract, Divide, Darker Color, Lighter Color. Disputed: Divide where the blend is 0 (1 here); Hard Mix's threshold at exactly 1; Darker and Lighter Color compare whole-colour luminance. Not checked against a primary Adobe source.
- Photoshop's Soft Light: the group uses the W3C formula. Whether it matches Photoshop's current Soft Light is not verified.
- WGSL: a mode's program carries only that mode's code (`tests/it/blend_wgsl.rs`). Sizes of the normalised program, base from the UV: Normal 12.1 KB, Multiply 12.2 KB, Soft Light 14.9 KB, Dissolve 20.7 KB, Saturation (Photoshop) 22.0 KB, Saturation (OKLch) 31.2 KB. The library goldens use unlinked inputs, which fold to a frame value and show none of this.
- Tests: `tests/it/blend.rs` evaluates every mode except Dissolve on a grid of colours (corners, 0.25 steps, equal channels, out-of-range values) and alphas 0, 0.5, 1, in both spaces, against the reference there; OKLch where in gamut; Dissolve by seed; Normal's out-of-range pass-through. GPU fixtures `blend-*` cover Normal's out-of-range, Multiply, Difference, an alpha layer and a blend of constants.
- OKLch and greys: a grey has no hue, so Hue keeps the base's when the blend is grey, and Saturation leaves a grey base grey.

## Quadtree pixelisation (`std-quadtree-pixelate`)

- Inputs: `source` (texture), `density` (texture, required: 1 subdivides down to the minimum cell, 0 keeps the largest), `min cell` and `max cell` (pixels, powers of two), `threshold`, cell colour (`mean` or `centre`), outline width and colour.
- Per pixel, no compute: walk from the largest cell down, reading `density`'s mip at that level (the cell's mean density); stop at the first cell whose density is under the level's threshold, and take `source`'s mip mean (or its centre texel) for that cell. Both inputs are drawn into Render Textures with mips.

### Status: built (`std-quadtree-pixelate`)

- Source: `stdlib/groups/texture/std-quadtree-pixelate.wgn`, with `std-premultiply` (`@helper("Color")`).
- Levels: `min cell` and `max cell` round to the nearest power of two in log space; if the minimum is above the maximum they swap. The largest cell is capped at 2048 px, since both render textures are padded to a multiple of it.
- Textures: rgba16float, which every device can filter and mip. The source is first drawn at the canvas' size, then both maps are drawn at the padded size. A render's body is evaluated at its own resolution, so `resolution()` can't give the canvas there: the body reads the canvas' size from the first texture. Both maps are multiplied by visibility, so a mip's mean is over the visible part of a cell. Color is also premultiplied by alpha.
- Cells start at the canvas' bottom left corner, the UV's origin, so on a canvas that isn't a multiple of a cell the partial ones are at the top and right.
- Walk: a `repeat` over the levels between the finest and the coarsest (a runtime count, at most 12), from the coarsest down, stopping at the first cell whose density is under the threshold; the state holds a level, starting at the finest.
- Outline: drawn inside each cell's edges, over its color and alpha. Off by default: a 1 px outline covers most of a 4 px cell.
- Tests: CPU skipped (render textures and mips); GPU fixtures `quadtree-*` cover density 0 and 1, a split, a non-power-of-two canvas with a partial cell, alpha, the centre colour, the outline, and swapped and non-power-of-two sizes.

## Pixel sorting (`std-pixel-sort`)

- **Lines**: `shape` picks the sequence pixels are sorted along: `straight` (lines at `angle`), `rings` (circles around `centre`, `pitch` pixels apart, clockwise from `angle`), `spiral` (`arms` arms winding outwards clockwise, `pitch` pixels from one turn of an arm to its next) or `field_texture` (lines read from the `field` input).
- **Field**: read raw, at the pixel's place in the field. x picks one of `lines` lines, y the place along it, in 65536 steps; equal places keep pixel order. An image file as field is decoded from sRGB first, and a field of 16-bit floats has steps of 1/2048 above 0.5.

### Status: built (`std-pixel-sort`)

- Sources in `crates/stdlib/groups/texture/std-pixel-sort*.wgn`. Tests: `stdlib/tests/it/pixel_sort.rs` (straight, 9 x 6, no merge level) and the GPU fixtures `pixel-sort-*`: each shape, a mask texture, two merge levels (`long-lines`; it fails if the merge is broken) and the smoothed mask of an image larger than the canvas.
- **Straight**: each line is padded to a power of two (at least 256) so a block of 256 elements is one workgroup and merges never leave a line.
- **Merge**: each level is a compute pass. A render pass with one texel per block finds where the block's 256 outputs start in the two runs (`std-pixel-sort-block-split`); the block loads 256 elements of each run into workgroup memory and each invocation searches there. 1080p: 19.6 ms at 0 degrees, 20.7 ms at 35 (was 25.3 and 26.4).
- **Other shapes**: their lines have any length, so the sequence (by line and place) and then the keys (by span and key) are radix sorted in buffers, 4 bits a sort, two sorts to a Repeat Passes iteration. At 1080p, every pass drawn: about 55 ms, against 49 to 51 ms with the loops written out (101 passes generated instead of 41, and 1150 MB of process memory instead of 740 MB). The difference is each loop copying its buffer at the end of an iteration.
- Names that would collide between a variant and an input: `key_image` is the key texture input, `mask_out` the mask output, and the variants are `straight` and `field_texture` (`angle` and `field` are inputs), `key_texture` and `mask_texture`.
