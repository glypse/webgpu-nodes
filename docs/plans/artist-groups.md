# Artist groups: blend modes, quadtree pixelisation, pixel sorting

Standard library groups for stylised images. Written in group text (`group-text.md` step 7's `.wgn` sources), after the CPU tier and the motion plan's compute zone, in this order: blend modes, quadtree pixelisation, pixel sorting. Each ships with evaluator tests on small images, GPU fixtures and a changeset.

## Blend modes (`std-blend`)

- Inputs: `base` and `blend` (vec4f, alpha straight), `mode`, `opacity` (f32, 0 to 1), `space`, and for the hue modes `model`.
- Modes, Photoshop's set: Normal, Dissolve, Darken, Multiply, Color Burn, Linear Burn, Darker Color, Lighten, Screen, Color Dodge, Linear Dodge (Add), Lighter Color, Overlay, Soft Light, Hard Light, Vivid Light, Linear Light, Pin Light, Hard Mix, Difference, Exclusion, Subtract, Divide, Hue, Saturation, Color, Luminosity. Formulas as Photoshop's, from the W3C Compositing and Blending spec where it defines them (Soft Light included) and the published Photoshop formulas for the rest; Dissolve with a seeded per-pixel random.
- `space`: Perceptual (default; blends sRGB-encoded values, as Photoshop does, so results match it) or Linear. Inputs and output stay linear; Perceptual encodes before blending and decodes after.
- `model`, for Hue, Saturation, Color and Luminosity: Photoshop (default; the spec's SetLum, SetSat, ClipColor) or OKLch (the same components swapped in OKLch, gamut mapped).
- Alpha: the result is composited over `base` with `blend`'s alpha times `opacity`, as a layer in Photoshop.
- Tests: each mode against values computed from the formulas, on a grid of base and blend values, in both spaces.

### Status: built (`std-blend`)

- Sources: `stdlib/groups/color/std-blend.wgn`, helpers `std-blend-clip-color`, `std-blend-set-lum`, `std-blend-set-sat` (`@helper("Blend")`), `std-srgb-encode`, `std-srgb-decode` (`@helper("Color")`, odd in each channel, so HDR values round-trip), `std-premultiply` (`@helper("Color")`).
- Model: the `model` enum is shown for every mode, not only Hue. The group language's `@show_if` takes one `enum == variant` (or a bool), so "Hue, Saturation, Color or Luminosity" can't be written; the least bad option is an input that is ignored for the other modes. The gap: `@show_if(mode == hue | mode == saturation | mode == color | mode == luminosity)` would be refused (`@show_if takes \`enum == variant\``).
- Inputs: Normal and Dissolve keep out-of-range colours; every other mode clamps `base.rgb` and `blend.rgb` to 0 to 1, since the formulas are defined there.
- Formulas and sources: the W3C Compositing and Blending Level 1 spec (https://www.w3.org/TR/compositing-1/) defines Normal, Multiply, Screen, Overlay, Darken, Lighten, Color Dodge, Color Burn, Hard Light, Soft Light, Difference, Exclusion, Hue, Saturation, Color, Luminosity (with Lum, Sat, SetLum, SetSat, ClipColor). Checked against the spec text: Soft Light's D(x) and both branches, ClipColor's order (the n < 0 step, then x > 1 using the input's maximum), SetSat's zero-range case, the Lum weights 0.3, 0.59, 0.11.
- Not in the W3C spec, written from Photoshop's published behaviour: Linear Dodge (Add), Linear Burn, Vivid Light, Linear Light, Pin Light, Hard Mix, Subtract, Divide, Darker Color, Lighter Color. Disputed: Divide where the blend is 0 (1 here); Hard Mix's threshold at exactly 1; Darker and Lighter Color compare whole-colour luminance. Not checked against a primary Adobe source.
- Photoshop's Soft Light: the group uses the W3C formula. Whether it matches Photoshop's current Soft Light is not verified.
- WGSL: a mode's program carries only that mode's code (`tests/blend_wgsl.rs`, UV-driven base): Normal and Multiply none of the hue helpers, Soft Light the square root, Saturation SetLum and SetSat, the OKLch model none of the Photoshop helpers. Sizes of the normalised program, base from the UV: Normal 12.1 KB, Multiply 12.2 KB, Soft Light 14.9 KB, Dissolve 20.7 KB, Saturation (Photoshop) 22.0 KB, Saturation (OKLch) 31.2 KB. The library goldens use unlinked inputs, which fold to a frame value and show none of this.
- Tests: `tests/blend.rs` evaluates every mode except Dissolve on a grid of colours (corners, 0.25 steps, equal channels, out-of-range values) and alphas 0, 0.5, 1, in both spaces, against the reference there; OKLch where in gamut; Dissolve by seed; Normal's out-of-range pass-through. GPU fixtures `blend-*` cover Normal's out-of-range, Multiply, Difference, an alpha layer and a blend of constants.
- OKLch and greys: a grey has no hue, so Hue keeps the base's when the blend is grey, and Saturation leaves a grey base grey.

## Quadtree pixelisation (`std-quadtree-pixelate`)

- Inputs: `source` (texture), `density` (texture, required: 1 subdivides down to the minimum cell, 0 keeps the largest), `min cell` and `max cell` (pixels, powers of two), `threshold`, cell colour (`mean` or `centre`), outline width and colour.
- Per pixel, no compute: walk from the largest cell down, reading `density`'s mip at that level (the cell's mean density); stop at the first cell whose density is under the level's threshold, and take `source`'s mip mean (or its centre texel) for that cell. Both inputs are drawn into Render Textures with mips.
- Tests: a density of 0 gives one colour per largest cell, 1 gives the minimum cell everywhere, a half-and-half density splits at the boundary.

### Status: built (`std-quadtree-pixelate`)

- Source: `stdlib/groups/texture/std-quadtree-pixelate.wgn`, with `std-premultiply` (`@helper("Color")`).
- Levels: `min cell` and `max cell` round to the nearest power of two in log space; if the minimum is above the maximum they swap. The largest cell is capped at 2048 px, since both render textures are padded to a multiple of it.
- Textures: rgba16float, which every device can filter and mip. The source is first drawn at the canvas' size, then both maps are drawn at the padded size. A render's body is evaluated at its own resolution, so `resolution()` can't give the canvas there: the body reads the canvas' size from the first texture. Both maps are multiplied by visibility, so a mip's mean is over the visible part of a cell. Color is also premultiplied by alpha.
- Cells start at the canvas' bottom left corner, the UV's origin, so on a canvas that isn't a multiple of a cell the partial ones are at the top and right.
- Walk: a `repeat` over the levels between the finest and the coarsest (a runtime count, at most 12), from the coarsest down, stopping at the first cell whose density is under the threshold; the state holds a level, starting at the finest.
- Outline: drawn inside each cell's edges, over its color and alpha. Off by default: a 1 px outline covers most of a 4 px cell.
- Tests: CPU skipped (render textures and mips); GPU fixtures `quadtree-*` cover density 0 and 1, a split, a non-power-of-two canvas with a partial cell, alpha, the centre colour, the outline, and swapped and non-power-of-two sizes.

## Pixel sorting (`std-pixel-sort`)

Needs the motion plan's compute zone and workgroup memory (phase 10).

- **Lines**: every pixel gets a line id and a position along its line from a line field: `angle` (straight lines at an angle), `rings` (circles around a centre), `spiral` (arms around a centre, with a pitch), or a `field` input (a texture giving each pixel's line id and position). Pixels are sorted in that space and written back.
- **Spans**: the pixels of a line where the mask holds, in runs. The mask is the sort key between `lower` and `upper` thresholds, or a `mask` input; `smoothing` blurs the mask before spans are found, so spans don't break on noise. Options: invert, a maximum span length, a random span length (seeded).
- **Key**: R, G, B, min or max channel; HSV hue, saturation, value; HSL lightness; luma (Rec. 709); OKLab L, a, b; OKLch L, C, H; distance to a colour (in OKLab); or a `key` input texture. Ascending or descending.
- **Sorting**: a bitonic sort of each span in workgroup memory, as long as the device's workgroup memory allows (`maxComputeWorkgroupStorageSize`, passed to core with the device's limits), then merge passes across chunks for longer spans.
- Tests: a ramp reversed and sorted back; spans stop at the mask; a ring field sorts along circles; a span longer than one chunk sorts through the merge.

### Status: angle built (`std-pixel-sort`); rings, spiral and field wait for scatter

- **Built**: the `angle` shape with every key, mask, smoothing, maximum and random span length. Sources in `crates/stdlib/groups/texture/std-pixel-sort*.wgn`. Each line is padded to a power of two (at least 256) so a block of 256 elements is one workgroup and merges never leave a line. Tests: `stdlib/tests/pixel_sort.rs` (9 × 6, no merge level) and GPU fixtures `pixel-sort-0`, `-30`, `-90` and `pixel-sort-long-lines` (600 × 2, two merge levels; it fails if the merge is broken).
- **Merge**: each level is a compute pass. A render pass with one texel per block finds where the block's 256 outputs start in the two runs (`std-pixel-sort-block-split`); the block loads 256 elements of each run into workgroup memory and each invocation searches there. 1080p: 19.6 ms at 0 degrees, 20.7 ms at 35 (was 25.3 and 26.4).
- **Decided**: `rings`, `spiral` and `field` are built after the motion plan's phase 14 (buffers, atomics, scatter). With the merge above, sorting every pixel by (line, position) costs about 13 merge levels at 1080p, twice (the sequence, then the key sort across lines of any length), well over 100 ms. With scatter, lines come from a counting sort: a histogram of line ids (atomic add), a prefix sum, each pixel written to its slot; then the key sort pads lines as `angle` does.
- Interface names differ from the list above where a variant and an input would collide: `key_image` (the key texture input), `mask_out` (the mask output), variants `key_texture` and `mask_texture`.
