# Artist groups: blend modes, quadtree pixelisation, pixel sorting

Standard library groups for stylised images. Written in group text (`group-text.md` step 7's `.wgn` sources), after the CPU tier and the motion plan's compute zone, in this order: blend modes, quadtree pixelisation, pixel sorting. Each ships with evaluator tests on small images, GPU fixtures and a changeset.

## Blend modes (`std-blend`)

- Inputs: `base` and `blend` (vec4f, alpha straight), `mode`, `opacity` (f32, 0 to 1), `space`, and for the hue modes `model`.
- Modes, Photoshop's set: Normal, Dissolve, Darken, Multiply, Color Burn, Linear Burn, Darker Color, Lighten, Screen, Color Dodge, Linear Dodge (Add), Lighter Color, Overlay, Soft Light, Hard Light, Vivid Light, Linear Light, Pin Light, Hard Mix, Difference, Exclusion, Subtract, Divide, Hue, Saturation, Color, Luminosity. Formulas as Photoshop's, from the W3C Compositing and Blending spec where it defines them (Soft Light included) and the published Photoshop formulas for the rest; Dissolve with a seeded per-pixel random.
- `space`: Perceptual (default; blends sRGB-encoded values, as Photoshop does, so results match it) or Linear. Inputs and output stay linear; Perceptual encodes before blending and decodes after.
- `model`, for Hue, Saturation, Color and Luminosity: Photoshop (default; the spec's SetLum, SetSat, ClipColor) or OKLch (the same components swapped in OKLch, gamut mapped).
- Alpha: the result is composited over `base` with `blend`'s alpha times `opacity`, as a layer in Photoshop.
- Tests: each mode against values computed from the formulas, on a grid of base and blend values, in both spaces.

## Quadtree pixelisation (`std-quadtree-pixelate`)

- Inputs: `source` (texture), `density` (texture, required: 1 subdivides down to the minimum cell, 0 keeps the largest), `min cell` and `max cell` (pixels, powers of two), `threshold`, cell colour (`mean` or `centre`), outline width and colour.
- Per pixel, no compute: walk from the largest cell down, reading `density`'s mip at that level (the cell's mean density); stop at the first cell whose density is under the level's threshold, and take `source`'s mip mean (or its centre texel) for that cell. Both inputs are drawn into Render Textures with mips.
- Tests: a density of 0 gives one colour per largest cell, 1 gives the minimum cell everywhere, a half-and-half density splits at the boundary.

## Pixel sorting (`std-pixel-sort`)

Needs the motion plan's compute zone and workgroup memory (phase 10).

- **Lines**: every pixel gets a line id and a position along its line from a line field: `angle` (straight lines at an angle), `rings` (circles around a centre), `spiral` (arms around a centre, with a pitch), or a `field` input (a texture giving each pixel's line id and position). Pixels are sorted in that space and written back.
- **Spans**: the pixels of a line where the mask holds, in runs. The mask is the sort key between `lower` and `upper` thresholds, or a `mask` input; `smoothing` blurs the mask before spans are found, so spans don't break on noise. Options: invert, a maximum span length, a random span length (seeded).
- **Key**: R, G, B, min or max channel; HSV hue, saturation, value; HSL lightness; luma (Rec. 709); OKLab L, a, b; OKLch L, C, H; distance to a colour (in OKLab); or a `key` input texture. Ascending or descending.
- **Sorting**: a bitonic sort of each span in workgroup memory, as long as the device's workgroup memory allows (`maxComputeWorkgroupStorageSize`, passed to core with the device's limits), then merge passes across chunks for longer spans.
- Tests: a ramp reversed and sorted back; spans stop at the mask; a ring field sorts along circles; a span longer than one chunk sorts through the merge.
